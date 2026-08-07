//! Runtime evaluator for compiled policies.
//!
//! [`PolicyProvider`] implements
//! [`wasmos_auth::provider::RuntimeAuth`], so a parsed+compiled policy
//! IS a valid provider that plugs into the same routes / handlers /
//! `require!` macro sites as [`wasmos_auth::DevProvider`].
//!
//! # Decision model
//!
//! - **Matching.** A rule matches an
//!   [`wasmos_auth::AuthorizationRequest`] when the operation slot
//!   equals the trailing dotted-token of `request.action` AND the
//!   namespace slot either equals the leading dotted-token or is the
//!   `*` wildcard.
//! - **Predicate evaluation.** The rule's `condition` AST is walked
//!   against the request. `principal.*` reads from the principal
//!   record (`id`, `kind`, `issuer`) with a fallback to matching
//!   claim URIs and to the `context` map under the same dotted key.
//!   `resource.id` returns `request.resource`. `action.name` returns
//!   `request.action`. `context.<k>` reads the `context` map under
//!   `<k>` verbatim.
//! - **Deny-overrides-allow.** If any matching rule is a `deny` whose
//!   condition evaluates true, the decision is `Deny` with the
//!   originating rule's revocation-id as the policy name. Only if no
//!   `deny` fires does an `allow` win.
//! - **Fail-closed default.** If no rule matches, the decision is
//!   `Deny` with policy `"<name>#no-match"`. This is deliberately
//!   different from [`wasmos_auth::DevProvider`]'s permissive
//!   default — a policy provider is opt-in and should reflect the
//!   author's declared intent, not silently allow the un-declared.

use std::sync::Arc;

use async_trait::async_trait;
use wasmos_auth::{
    provider::{derive_impl_public, RuntimeAuth},
    AuthorizationDecision, AuthorizationError, AuthorizationRequest, Authority,
    PrincipalRecord, Restriction,
};

use crate::ast::{CompareOp, Effect, Expr, Facet, Literal, LogicalOp};
use crate::compile::{compile, Compiled};

// ---------------------------------------------------------------------
// Public provider
// ---------------------------------------------------------------------

/// A [`RuntimeAuth`] whose decisions come from a compiled policy.
///
/// Cheap to `Clone` — the [`Compiled`] payload is `Arc`-wrapped.
#[derive(Debug, Clone)]
pub struct PolicyProvider {
    inner: Arc<Compiled>,
}

impl PolicyProvider {
    /// Construct from an already-compiled policy.
    #[must_use]
    pub fn from_compiled(compiled: Compiled) -> Self {
        Self {
            inner: Arc::new(compiled),
        }
    }

    /// Parse + compile in one step, returning a ready-to-plug provider.
    pub fn from_source(src: &str) -> Result<Self, crate::compile::CompileError> {
        Ok(Self::from_compiled(compile(src)?))
    }

    /// Access the underlying compiled policy — for debugging, JSON
    /// dumps, or a UI that wants to render the loaded rules.
    #[must_use]
    pub fn compiled(&self) -> &Compiled {
        &self.inner
    }

    /// Decide a request synchronously — same semantics as
    /// [`RuntimeAuth::authorize`] but without the async wrapper. Kept
    /// public so tests + callers on non-`tokio` runtimes can drive the
    /// evaluator directly.
    #[must_use]
    pub fn decide(&self, request: &AuthorizationRequest) -> AuthorizationDecision {
        let (namespace, operation) = split_action(&request.action);

        let mut first_allow: Option<usize> = None;
        for (idx, rule) in self.inner.policy.rules.iter().enumerate() {
            let matches_operation = rule.action_operation.as_ref() == operation;
            if !matches_operation {
                continue;
            }
            let matches_namespace = match rule.action_namespace.as_ref() {
                None => true, // wildcard namespace
                Some(ns) => ns.as_ref() == namespace,
            };
            if !matches_namespace {
                continue;
            }
            let condition_true = match &self.inner.predicates[idx] {
                None => true,
                Some(expr) => eval(expr, request),
            };
            if !condition_true {
                continue;
            }
            match rule.effect {
                Effect::Deny => {
                    return AuthorizationDecision::deny(
                        Arc::from(self.inner.authorities[idx].revocation_id.as_ref()),
                        Arc::from(format!(
                            "policy `{}` rule {idx} denied action `{}` on resource `{}`",
                            self.inner.policy.name, request.action, request.resource
                        )),
                    );
                }
                Effect::Allow => {
                    if first_allow.is_none() {
                        first_allow = Some(idx);
                    }
                    // continue scanning so a later `deny` still wins.
                }
            }
        }

        if let Some(idx) = first_allow {
            let mut decision = AuthorizationDecision::allow(
                Arc::from(self.inner.authorities[idx].revocation_id.as_ref()),
                Arc::from(format!(
                    "policy `{}` rule {idx} allowed action `{}` on resource `{}`",
                    self.inner.policy.name, request.action, request.resource
                )),
            );
            // Surface the compiled authority as the derived grant so
            // downstream boundaries can carry it forward per the
            // `authorization-decision.grant` slot's contract.
            decision.grant = Some(self.inner.authorities[idx].clone());
            return decision;
        }

        AuthorizationDecision::deny(
            Arc::from(format!("{}#no-match", self.inner.policy.name)),
            Arc::from(format!(
                "policy `{}` did not match action `{}` on resource `{}`; fail-closed default",
                self.inner.policy.name, request.action, request.resource
            )),
        )
    }
}

#[async_trait]
impl RuntimeAuth for PolicyProvider {
    async fn authorize(
        &self,
        request: AuthorizationRequest,
    ) -> Result<AuthorizationDecision, AuthorizationError> {
        Ok(self.decide(&request))
    }

    async fn derive(
        &self,
        authority: Authority,
        restriction: Restriction,
    ) -> Result<Authority, AuthorizationError> {
        // Delegate to the shared wasmos-auth derive implementation —
        // policy-DSL-issued authorities honor the same delegation
        // constraint contract as any other provider's.
        derive_impl_public(&authority, &restriction)
    }
}

// ---------------------------------------------------------------------
// Action splitting
// ---------------------------------------------------------------------

/// Split `"document.read"` into `("document", "read")`.
/// `"read"` (no `.`) becomes `("", "read")`.
///
/// Split is on the LAST `.` so nested namespaces like
/// `"project.tenant.read"` become `("project.tenant", "read")` — the
/// operation is always the trailing token.
pub(crate) fn split_action(action: &str) -> (&str, &str) {
    match action.rfind('.') {
        Some(dot) => (&action[..dot], &action[dot + 1..]),
        None => ("", action),
    }
}

// ---------------------------------------------------------------------
// Expression evaluation
// ---------------------------------------------------------------------

/// Evaluate `expr` as a boolean against `request`. Non-boolean top-level
/// expressions (e.g. a bare `principal.role`) are coerced: a non-empty
/// string / true bool / non-zero number is `true`; the sentinels
/// (`""`, `false`, `0.0`) are `false`. This keeps the language tolerant
/// of the "just check whether context.foo is present" idiom without
/// requiring an explicit `!= ""` comparison.
pub(crate) fn eval(expr: &Expr, request: &AuthorizationRequest) -> bool {
    match expr {
        Expr::Logical { op, lhs, rhs } => match op {
            LogicalOp::And => eval(lhs, request) && eval(rhs, request),
            LogicalOp::Or => eval(lhs, request) || eval(rhs, request),
        },
        Expr::Not { inner } => !eval(inner, request),
        Expr::Compare { op, lhs, rhs } => {
            let l = eval_value(lhs, request);
            let r = eval_value(rhs, request);
            let equal = values_equal(&l, &r);
            match op {
                CompareOp::Eq => equal,
                CompareOp::Ne => !equal,
            }
        }
        Expr::Literal(lit) => match lit {
            Literal::Bool(b) => *b,
            Literal::Str(s) => !s.is_empty(),
            Literal::Num(n) => *n != 0.0 && !n.is_nan(),
        },
        Expr::Var { .. } => {
            // Bare facet access as a boolean — truthy iff non-empty.
            match eval_value(expr, request) {
                Value::Str(s) => !s.is_empty(),
                Value::Missing => false,
                Value::Bool(b) => b,
                Value::Num(n) => n != 0.0 && !n.is_nan(),
            }
        }
    }
}

/// A resolved runtime value — either a facet lookup result or a
/// literal. Kept as an enum so `values_equal` can be exact rather than
/// coercing everything to strings up-front.
#[derive(Debug, Clone)]
pub(crate) enum Value {
    Str(String),
    Num(f64),
    Bool(bool),
    Missing,
}

fn eval_value(expr: &Expr, request: &AuthorizationRequest) -> Value {
    match expr {
        Expr::Literal(Literal::Str(s)) => Value::Str(s.as_ref().to_string()),
        Expr::Literal(Literal::Num(n)) => Value::Num(*n),
        Expr::Literal(Literal::Bool(b)) => Value::Bool(*b),
        Expr::Var { facet, field } => lookup(request, *facet, field),
        // Nested boolean expressions in a value slot become bools.
        Expr::Logical { .. } | Expr::Not { .. } | Expr::Compare { .. } => {
            Value::Bool(eval(expr, request))
        }
    }
}

/// Look up `<facet>.<field>` against the request. Missing fields
/// return [`Value::Missing`] rather than a sentinel empty string so
/// `!= ""` doesn't accidentally succeed for absent fields.
fn lookup(request: &AuthorizationRequest, facet: Facet, field: &str) -> Value {
    match facet {
        Facet::Principal => lookup_principal(&request.principal, field, &request.context),
        Facet::Resource => match field {
            "id" => Value::Str(request.resource.as_ref().to_string()),
            other => lookup_context(&request.context, "resource", other),
        },
        Facet::Action => match field {
            "name" => Value::Str(request.action.as_ref().to_string()),
            other => lookup_context(&request.context, "action", other),
        },
        Facet::Context => lookup_context_direct(&request.context, field),
    }
}

fn lookup_principal(
    principal: &PrincipalRecord,
    field: &str,
    context: &[wasmos_auth::ContextEntry],
) -> Value {
    match field {
        "id" => Value::Str(principal.id.as_ref().to_string()),
        "issuer" => Value::Str(principal.issuer.as_ref().to_string()),
        "kind" => Value::Str(principal_kind_str(principal.kind).to_string()),
        other => {
            // First try claims by URI == field name.
            if let Some(claims) = principal.claims.as_ref() {
                for c in claims {
                    if c.uri.as_ref() == other {
                        return Value::Str(c.value.as_ref().to_string());
                    }
                }
            }
            // Fall back to context under `principal.<field>`.
            lookup_context(context, "principal", other)
        }
    }
}

fn principal_kind_str(kind: wasmos_auth::PrincipalKind) -> &'static str {
    use wasmos_auth::PrincipalKind::*;
    match kind {
        HumanUser => "human-user",
        Service => "service",
        Device => "device",
        Application => "application",
        Workload => "workload",
        DelegatedAgent => "delegated-agent",
    }
}

fn lookup_context(context: &[wasmos_auth::ContextEntry], prefix: &str, field: &str) -> Value {
    let key = format!("{prefix}.{field}");
    for entry in context {
        if entry.key.as_ref() == key {
            return Value::Str(entry.value.as_ref().to_string());
        }
    }
    Value::Missing
}

fn lookup_context_direct(context: &[wasmos_auth::ContextEntry], field: &str) -> Value {
    for entry in context {
        if entry.key.as_ref() == field {
            return Value::Str(entry.value.as_ref().to_string());
        }
    }
    Value::Missing
}

/// Compare two values. String-vs-number comparisons match if their
/// text form is equal (`"42" == 42` is true) — this keeps predicate
/// authors from having to remember which side is which for numeric
/// context values that arrive as strings on the WIT wire.
pub(crate) fn values_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Missing, _) | (_, Value::Missing) => false,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Str(x), Value::Num(y)) | (Value::Num(y), Value::Str(x)) => x == &num_to_string(*y),
        (Value::Str(x), Value::Bool(y)) | (Value::Bool(y), Value::Str(x)) => {
            (x == "true" && *y) || (x == "false" && !*y)
        }
        (Value::Num(_), Value::Bool(_)) | (Value::Bool(_), Value::Num(_)) => false,
    }
}

fn num_to_string(n: f64) -> String {
    if n.fract() == 0.0 && n.is_finite() {
        let as_int = n as i64;
        if (as_int as f64) == n {
            return as_int.to_string();
        }
    }
    n.to_string()
}
