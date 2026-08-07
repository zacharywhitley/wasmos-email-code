//! Compile a parsed [`crate::ast::Policy`] to a
//! [`wasmos_auth::Authority`] list — the FortuneCookie grant shape per
//! [D-016](../../../docs/decisions.md#d-016).
//!
//! # What the compiler does
//!
//! - Each `allow` rule becomes one [`Authority`] whose:
//!   - `subject` = `"*"` (the concrete subject is bound by the
//!     authorization request at eval time — the runtime evaluator plugs
//!     in `request.principal.id` when computing the decision).
//!   - `resource` = the DSL's resource-variable name (e.g. `"id"`) as a
//!     placeholder; the runtime substitutes `request.resource` when
//!     matching. A future landing MAY compile in a concrete resource
//!     URI if the caller provided one.
//!   - `operation` = the DSL's action operation (e.g. `"read"` from
//!     `document.read`).
//!   - `scope` = the DSL's action namespace when present (e.g.
//!     `"document"`); `None` for wildcard-namespace rules.
//!   - `issuer` = `"vela:policy-dsl"`.
//!   - `revocation_id` = `"<policy-name>#rule-<idx>"` — stable across
//!     re-compiles of the same source.
//!   - `caveats` = a single caveat under the key `vela:policy` whose
//!     value is the compiled expression (see [`encode_expr`]) — the
//!     runtime evaluator reads it back and evaluates it against the
//!     request.
//! - Each `deny` rule becomes one [`Authority`] with the same
//!   `resource`/`operation`/`scope` shape plus a
//!   `vela:policy-effect = deny` caveat. The runtime's
//!   deny-overrides-allow precedence applies: a matching `deny` wins
//!   over a matching `allow` in the same policy.
//!
//! # Caveat expression encoding
//!
//! The compiled predicate is stored in the caveat value as a compact
//! prefix-form s-expression:
//!
//! ```text
//! (and (== (var principal role) (str "editor")) (== (var resource owner) (var principal id)))
//! ```
//!
//! Not a serialized `serde_json` blob — a bespoke encoding that stays
//! readable, is parse-able by a two-file program, and doesn't drag JSON
//! quoting rules into the caveat value. The runtime evaluator's decoder
//! lives in [`crate::runtime::decode_expr`].

use std::sync::Arc;

use wasmos_auth::{
    Authority, Caveat, DelegationConstraints,
};

use crate::ast::{CompareOp, Expr, Literal, LogicalOp, Policy, Rule};
use crate::parser::{parse, ParseError};

/// The caveat key used to carry the compiled predicate. The runtime
/// looks for this exact key when evaluating an authority.
pub const CAVEAT_KEY_EXPR: &str = "vela:policy";
/// The caveat key used to tag deny rules. Presence of a value of
/// `"deny"` means the runtime treats this authority as a deny-override
/// against a matching allow.
pub const CAVEAT_KEY_EFFECT: &str = "vela:policy-effect";

/// A compiled policy — the AST plus the emitted authorities.
///
/// The AST stays around because the runtime evaluator needs the
/// original predicate tree (it re-decodes the caveat string at eval
/// time, but keeping the tree avoids re-decoding on the hot path).
#[derive(Debug, Clone)]
pub struct Compiled {
    pub policy: Policy,
    /// One authority per rule, in source order. The runtime iterates
    /// this list to answer an [`AuthorizationRequest`].
    pub authorities: Vec<Authority>,
    /// Parallel to [`Self::authorities`]: the original AST predicate
    /// tree for each rule (or `None` when the rule had no `if`/`on`
    /// clause). Used by the runtime to skip decode on the hot path.
    pub predicates: Vec<Option<Expr>>,
}

/// Failure modes distinct from [`ParseError`]. Reserved for downstream
/// invariant checks — currently the compiler is total (any well-formed
/// AST compiles), but the shape leaves room for future validation
/// (e.g. "action namespace `document` is not registered").
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompileError {
    #[error("parse error: {0}")]
    Parse(#[from] ParseError),
}

/// Parse + compile a source string in one step.
pub fn compile(src: &str) -> Result<Compiled, CompileError> {
    let policy = parse(src)?;
    Ok(compile_ast(&policy))
}

/// Compile an already-parsed AST.
#[must_use]
pub fn compile_ast(policy: &Policy) -> Compiled {
    let mut authorities = Vec::with_capacity(policy.rules.len());
    let mut predicates = Vec::with_capacity(policy.rules.len());
    for (idx, rule) in policy.rules.iter().enumerate() {
        authorities.push(compile_rule(&policy.name, idx, rule));
        predicates.push(rule.condition.clone());
    }
    Compiled {
        policy: policy.clone(),
        authorities,
        predicates,
    }
}

fn compile_rule(policy_name: &str, idx: usize, rule: &Rule) -> Authority {
    let scope: Option<Arc<str>> = rule.action_namespace.clone();

    let mut caveats: Vec<Caveat> = Vec::new();
    if let Some(cond) = &rule.condition {
        caveats.push(Caveat {
            key: Arc::from(CAVEAT_KEY_EXPR),
            value: Arc::from(encode_expr(cond)),
        });
    }
    if matches!(rule.effect, crate::ast::Effect::Deny) {
        caveats.push(Caveat {
            key: Arc::from(CAVEAT_KEY_EFFECT),
            value: Arc::from("deny"),
        });
    }

    Authority {
        subject: Arc::from("*"),
        resource: rule.resource_var.clone(),
        operation: rule.action_operation.clone(),
        scope,
        expires_at: None,
        delegation_constraints: DelegationConstraints::permissive(),
        issuer: Arc::from("vela:policy-dsl"),
        audience: None,
        revocation_id: Arc::from(format!("{policy_name}#rule-{idx}")),
        provenance: Some(Arc::from(format!("wasmos-policy compile of {policy_name}"))),
        caveats,
    }
}

// ---------------------------------------------------------------------
// Expression encode
// ---------------------------------------------------------------------

/// Encode an [`Expr`] into the caveat-value expression string described
/// in the module doc. The output is a prefix-form s-expression using
/// only `(`, `)`, whitespace, keywords, and quoted strings for string
/// literals — no JSON, no BOM, no length-prefix framing.
#[must_use]
pub fn encode_expr(expr: &Expr) -> String {
    let mut out = String::new();
    write_expr(&mut out, expr);
    out
}

fn write_expr(out: &mut String, expr: &Expr) {
    match expr {
        Expr::Var { facet, field } => {
            out.push('(');
            out.push_str("var ");
            out.push_str(facet.as_str());
            out.push(' ');
            out.push_str(field);
            out.push(')');
        }
        Expr::Literal(lit) => match lit {
            Literal::Str(s) => {
                out.push('(');
                out.push_str("str ");
                write_string_literal(out, s);
                out.push(')');
            }
            Literal::Num(n) => {
                out.push('(');
                out.push_str("num ");
                // Emit numbers in a canonical Rust `f64` debug form so
                // integers round-trip as integers (`42` not `42.0`
                // when the value IS integer).
                if n.fract() == 0.0 && n.is_finite() {
                    let as_int = *n as i64;
                    if (as_int as f64) == *n {
                        out.push_str(&as_int.to_string());
                    } else {
                        out.push_str(&n.to_string());
                    }
                } else {
                    out.push_str(&n.to_string());
                }
                out.push(')');
            }
            Literal::Bool(b) => {
                out.push('(');
                out.push_str("bool ");
                out.push_str(if *b { "true" } else { "false" });
                out.push(')');
            }
        },
        Expr::Compare { op, lhs, rhs } => {
            out.push('(');
            out.push_str(match op {
                CompareOp::Eq => "==",
                CompareOp::Ne => "!=",
            });
            out.push(' ');
            write_expr(out, lhs);
            out.push(' ');
            write_expr(out, rhs);
            out.push(')');
        }
        Expr::Logical { op, lhs, rhs } => {
            out.push('(');
            out.push_str(match op {
                LogicalOp::And => "and",
                LogicalOp::Or => "or",
            });
            out.push(' ');
            write_expr(out, lhs);
            out.push(' ');
            write_expr(out, rhs);
            out.push(')');
        }
        Expr::Not { inner } => {
            out.push('(');
            out.push_str("not ");
            write_expr(out, inner);
            out.push(')');
        }
    }
}

fn write_string_literal(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
}

