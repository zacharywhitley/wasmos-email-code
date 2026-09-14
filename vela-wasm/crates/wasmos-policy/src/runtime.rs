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
//!   equals the trailing dotted-token of `request.action` (or the rule
//!   uses the D-017 Phase-2 operation-slot wildcard `*`) AND the
//!   namespace slot either equals the leading dotted-token or is the
//!   `*` wildcard. The resource-slot wildcard (D-017 Phase-2,
//!   `document.read(*)`) is documentation-forward: the runtime already
//!   binds the resource variable to `request.resource` regardless of
//!   its name, so `*` reads as "this rule intentionally matches any
//!   resource".
//! - **Predicate evaluation.** The rule's `condition` AST is walked
//!   against the request. `principal.*` reads from the principal
//!   record (`id`, `kind`, `issuer`) with a fallback to matching
//!   claim URIs and to the `context` map under the same dotted key.
//!   `resource.id` returns `request.resource`. `action.name` returns
//!   `request.action`. `context.<k>` reads the `context` map under
//!   `<k>` verbatim. Predicate references (`<alias>.<name>(arg,
//!   ...)`) resolve against the provider's registered predicate
//!   libraries; missing predicates evaluate to `false` (fail-closed).
//!   D-017 Phase-3: predicate references may carry an argument list;
//!   args are evaluated in the caller's scope and the closure
//!   receives a slice of [`PredicateValue`]s.
//! - **Temporal caveats (D-017 Phase-2).** `until` deactivates a rule
//!   after a deadline; `while` requires an expression to be truthy for
//!   the rule to fire. Bind-time semantics for `until <duration>`:
//!   the deadline is `provider_construction_time + duration`, NOT
//!   `request_time + duration`. This is what "the clock starts when
//!   the policy is loaded" means; a duration authored as `until 24h`
//!   means the rule is active for the FIRST 24 hours after the process
//!   boots (or the policy hot-reloads), then it goes cold. An absolute
//!   RFC3339 form (`until "2027-01-01T00:00:00Z"`) does not depend on
//!   load time.
//! - **Deny-overrides-allow.** If any matching rule is a `deny` whose
//!   condition + temporal caveats evaluate to fire, the decision is
//!   `Deny` with the originating rule's revocation-id as the policy
//!   name. Only if no `deny` fires does an `allow` win.
//! - **Fail-closed default.** If no rule matches, the decision is
//!   `Deny` with policy `"<name>#no-match"`. This is deliberately
//!   different from [`wasmos_auth::DevProvider`]'s permissive
//!   default — a policy provider is opt-in and should reflect the
//!   author's declared intent, not silently allow the un-declared.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use wasmos_auth::{
    provider::{derive_impl_public, RuntimeAuth},
    Authority, AuthorizationDecision, AuthorizationError, AuthorizationRequest, ContextEntry,
    PrincipalRecord, Restriction,
};

use crate::ast::{CompareOp, Effect, Expr, Facet, IndexKey, Literal, LogicalOp, UntilClause};
use crate::compile::{compile, CompileError, Compiled};

// ---------------------------------------------------------------------
// Public types + provider
// ---------------------------------------------------------------------

/// The path identifier for the auto-registered `std/roles` library.
pub const STD_ROLES_PATH: &str = "std/roles";

/// Failure modes returned by [`PolicyProvider::require_version`]
/// (D-017 Phase-3). Structured on purpose — a caller can render each
/// variant differently (a missing header is a policy-authoring bug; a
/// mismatch is a version-negotiation failure; unparseable inputs are
/// programmer bugs on either side).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VersionError {
    /// The policy source did not declare a `version "..."` header at
    /// all. Runtimes that require versioning to load a policy should
    /// reject at this branch.
    #[error("policy has no `version` header — cannot check version range")]
    NotDeclared,
    /// The policy's `version` header is present but doesn't parse as
    /// semver.
    #[error("policy version `{version}` is not valid semver: {error}")]
    UnparseableVersion { version: String, error: String },
    /// The caller's version range argument doesn't parse as
    /// `semver::VersionReq`.
    #[error("version requirement `{requirement}` is not valid: {error}")]
    UnparseableRequirement { requirement: String, error: String },
    /// The policy declares a valid semver but it falls outside the
    /// caller's requested range. The `required` and `actual` strings
    /// are the source-form spellings from both sides for use in error
    /// messages / audit records.
    #[error("policy version `{actual}` does not satisfy requirement `{required}`")]
    Mismatch { required: String, actual: String },
}

/// A predicate function registered on a [`PolicyProvider`] under a
/// namespace + name pair. Called during rule evaluation when the AST
/// contains a matching `<alias>.<name>(<arg>...)` reference.
///
/// Predicates are pure: they must not mutate observable state.
/// Arguments:
///
/// - `request` — the current [`AuthorizationRequest`].
/// - `args` — the evaluated arguments from the policy source, in
///   source order. Zero-arg predicates (D-017 Phase-2 shape, and
///   `stdlib_roles::is_editor` etc.) see an empty slice; arg-carrying
///   Phase-3 shapes see one [`PredicateValue`] per argument in the
///   source's parenthesized list.
///
/// # Signature evolution note (D-017 Phase-3)
///
/// Phase-2 shipped this alias as `Fn(&AuthorizationRequest) -> bool`.
/// Phase-3 adds the `args` slice; existing zero-arg predicates need
/// only add `_args: &[PredicateValue]` to their closures. Because
/// predicate references are validated at compile time
/// (`CompileError::UnknownPredicateAlias`), an arg-count mismatch is a
/// runtime detail — the predicate closure inspects `args.len()` and
/// returns `false` (fail-closed) if the shape doesn't match what it
/// expects.
pub type PredicateFn = Arc<dyn Fn(&AuthorizationRequest, &[PredicateValue]) -> bool + Send + Sync>;

/// Clock seam for temporal caveats — a closure that returns "now".
/// Tests inject a mocked clock via [`PolicyProvider::with_clock`] to
/// exercise `until` / `while` semantics deterministically. Production
/// callers use the default (system time).
pub type Clock = Arc<dyn Fn() -> SystemTime + Send + Sync>;

/// A [`RuntimeAuth`] whose decisions come from a compiled policy.
///
/// Cheap to `Clone` — the [`Compiled`] payload is `Arc`-wrapped and the
/// predicate library map is behind an `Arc`.
#[derive(Clone)]
pub struct PolicyProvider {
    inner: Arc<Compiled>,
    predicates: Arc<HashMap<String, HashMap<String, PredicateFn>>>,
    /// Pre-resolved temporal state, indexed parallel to
    /// [`Compiled::authorities`]. Filled at construction time.
    temporals: Arc<Vec<RuleTemporal>>,
    /// The clock seam. Defaults to `SystemTime::now`.
    clock: Clock,
    /// The moment the provider was constructed — the bind-time anchor
    /// used for `until <duration>` semantics. Recorded once so
    /// [`Self::load_time`] can surface it for diagnostics; deadlines
    /// were already resolved at construction, so re-clocking via
    /// [`Self::with_clock`] does not shift them.
    load_time: SystemTime,
}

/// Pre-resolved temporal state for a single rule.
#[derive(Debug, Clone)]
struct RuleTemporal {
    /// Absolute deadline for the `until` clause, if any. `Some(Ok(t))`:
    /// deactivate after `t`. `Some(Err(...))`: unparseable RFC3339 at
    /// load time — the rule is permanently cold (fail-closed).
    /// `None`: no `until` on the source rule OR the clause is a
    /// per-request facet lookup (handled dynamically).
    until_absolute: Option<Result<SystemTime, ()>>,
    /// Facet form of `until` — evaluated per-request. `None` when the
    /// clause was already resolved absolutely at load time (or absent).
    until_facet: Option<(Facet, Arc<str>)>,
}

impl std::fmt::Debug for PolicyProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // `clock` is a boxed `Fn` (no `Debug`); everything else is
        // surfaced. `temporals` is elided intentionally — the human-
        // useful summary is the rule count on `inner.policy.rules`.
        f.debug_struct("PolicyProvider")
            .field("policy_name", &self.inner.policy.name)
            .field("version", &self.inner.policy.version)
            .field("rules", &self.inner.policy.rules.len())
            .field(
                "predicate_libraries",
                &self.predicates.keys().collect::<Vec<_>>(),
            )
            .field("load_time", &self.load_time)
            .finish_non_exhaustive()
    }
}

impl PolicyProvider {
    /// Construct from an already-compiled policy. Auto-registers the
    /// built-in `std/roles` library (see [`stdlib_roles`]); callers
    /// can layer additional libraries via
    /// [`Self::with_predicate_library`].
    #[must_use]
    pub fn from_compiled(compiled: Compiled) -> Self {
        Self::from_compiled_with_clock(compiled, default_clock())
    }

    /// Construct from a compiled policy with an explicit clock. Useful
    /// for tests that need to control the bind-time anchor for
    /// `until <duration>` semantics.
    #[must_use]
    pub fn from_compiled_with_clock(compiled: Compiled, clock: Clock) -> Self {
        let load_time = clock();
        let temporals = resolve_temporals(&compiled, load_time);
        let mut predicates: HashMap<String, HashMap<String, PredicateFn>> = HashMap::new();
        predicates.insert(STD_ROLES_PATH.to_string(), stdlib_roles());
        // The auto-registered alias for the stdlib is its trailing
        // segment ("roles"); if a policy re-imports under a different
        // alias, the runtime looks up via alias→path from the AST.
        Self {
            inner: Arc::new(compiled),
            predicates: Arc::new(predicates),
            temporals: Arc::new(temporals),
            clock,
            load_time,
        }
    }

    /// Parse + compile in one step, returning a ready-to-plug provider.
    pub fn from_source(src: &str) -> Result<Self, CompileError> {
        Ok(Self::from_compiled(compile(src)?))
    }

    /// Attach a predicate library under `path`. The `path` matches the
    /// string a policy uses in `import "<path>" as <alias>`. Returns a
    /// modified clone; safe to chain.
    ///
    /// Overwrites any existing library at the same path.
    #[must_use]
    pub fn with_predicate_library(
        mut self,
        path: &str,
        predicates: HashMap<String, PredicateFn>,
    ) -> Self {
        let mut new_map = HashMap::clone(&self.predicates);
        new_map.insert(path.to_string(), predicates);
        self.predicates = Arc::new(new_map);
        self
    }

    /// Swap the clock. Returns a modified clone — bind-time-resolved
    /// deadlines are UNCHANGED (they were locked in at construction);
    /// only future per-request temporal evaluations use the new clock.
    /// This asymmetry is deliberate: "load time" means "when the
    /// provider was built".
    #[must_use]
    pub fn with_clock(mut self, clock: Clock) -> Self {
        self.clock = clock;
        self
    }

    /// The policy's version metadata (from the `policy "..." version
    /// "..."` header). `None` if the source didn't declare one.
    ///
    /// The raw string is surfaced as-is — even if it isn't parseable
    /// as semver (that decision falls to the caller). Use
    /// [`Self::version_semver`] for the parsed form or
    /// [`Self::require_version`] to check it against a caller-supplied
    /// semver range.
    #[must_use]
    pub fn version(&self) -> Option<&str> {
        self.inner.policy.version.as_deref()
    }

    /// The policy's version parsed as a [`semver::Version`]. Returns
    /// `None` if the header is absent or fails to parse.
    ///
    /// The parse follows semver.org grammar strictly — a shape like
    /// `2.0` (missing patch) does NOT parse; `2.0.0` does. Version
    /// declarations SHOULD carry `<major>.<minor>.<patch>` and MAY
    /// carry pre-release / build metadata segments.
    #[must_use]
    pub fn version_semver(&self) -> Option<semver::Version> {
        self.inner
            .policy
            .version
            .as_deref()
            .and_then(|s| semver::Version::parse(s).ok())
    }

    /// Check that the policy's declared version satisfies a caller-
    /// supplied semver range (D-017 Phase-3). Failure modes are
    /// enumerated on [`VersionError`]:
    ///
    /// - [`VersionError::NotDeclared`] — the policy source has no
    ///   `version "..."` header. Runtimes that require versioning
    ///   should reject the policy at load time via this branch.
    /// - [`VersionError::UnparseableVersion`] — the header is present
    ///   but not a valid semver.
    /// - [`VersionError::UnparseableRequirement`] — the caller's
    ///   `req` argument is not a valid `semver::VersionReq`.
    /// - [`VersionError::Mismatch`] — the version parses fine but
    ///   falls outside the requested range.
    ///
    /// Ranges use `semver::VersionReq` syntax:
    /// `">=2.0.0, <3.0.0"`, `"^2.1"`, `"~1.2.3"`, etc. A `Ok(())`
    /// return means the policy is compatible with the caller's
    /// requirement; the intent is that a service loading a policy
    /// pipeline can gate the load on this check.
    pub fn require_version(&self, req: &str) -> Result<(), VersionError> {
        let requirement =
            semver::VersionReq::parse(req).map_err(|e| VersionError::UnparseableRequirement {
                requirement: req.to_string(),
                error: e.to_string(),
            })?;
        let raw = self
            .inner
            .policy
            .version
            .as_deref()
            .ok_or(VersionError::NotDeclared)?;
        let version =
            semver::Version::parse(raw).map_err(|e| VersionError::UnparseableVersion {
                version: raw.to_string(),
                error: e.to_string(),
            })?;
        if requirement.matches(&version) {
            Ok(())
        } else {
            Err(VersionError::Mismatch {
                required: req.to_string(),
                actual: raw.to_string(),
            })
        }
    }

    /// Access the underlying compiled policy — for debugging, JSON
    /// dumps, or a UI that wants to render the loaded rules.
    #[must_use]
    pub fn compiled(&self) -> &Compiled {
        &self.inner
    }

    /// The wall-clock time recorded when the provider was constructed
    /// — the bind-time anchor for `until <duration>` semantics.
    #[must_use]
    pub fn load_time(&self) -> SystemTime {
        self.load_time
    }

    /// Decide a request synchronously — same semantics as
    /// [`RuntimeAuth::authorize`] but without the async wrapper. Kept
    /// public so tests + callers on non-`tokio` runtimes can drive the
    /// evaluator directly.
    #[must_use]
    pub fn decide(&self, request: &AuthorizationRequest) -> AuthorizationDecision {
        let (namespace, operation) = split_action(&request.action);

        let now = (self.clock)();
        let mut first_allow: Option<usize> = None;
        for (idx, rule) in self.inner.policy.rules.iter().enumerate() {
            let matches_operation =
                rule.is_operation_wildcard() || rule.action_operation.as_ref() == operation;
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
            // Resource wildcard is documentation-forward: the runtime
            // already accepts any resource — the check is a no-op here.
            let condition_true = match &self.inner.predicates[idx] {
                None => true,
                Some(expr) => self.eval(expr, request),
            };
            if !condition_true {
                continue;
            }
            if !self.temporal_active(idx, request, now) {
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

    /// Check whether the temporal caveats on rule `idx` are all
    /// satisfied for the current request. Returns `false` (rule
    /// inactive) if `until` has passed or if `while` evaluates false.
    fn temporal_active(&self, idx: usize, request: &AuthorizationRequest, now: SystemTime) -> bool {
        let t = &self.temporals[idx];
        // `until` — absolute deadline.
        if let Some(res) = &t.until_absolute {
            match res {
                Ok(deadline) => {
                    if now >= *deadline {
                        return false;
                    }
                }
                Err(()) => {
                    // Unparseable RFC3339 at load time → the rule is
                    // permanently cold (fail-closed).
                    return false;
                }
            }
        }
        // `until` — per-request facet lookup.
        if let Some((facet, field)) = &t.until_facet {
            let v = lookup(request, *facet, field);
            match v {
                Value::Str(s) => match parse_rfc3339_utc(&s) {
                    Some(deadline) => {
                        if now >= deadline {
                            return false;
                        }
                    }
                    None => return false, // unparseable → fail-closed
                },
                _ => return false, // absent / non-string → fail-closed
            }
        }
        // `while` — per-request predicate. Read the AST directly from
        // the compiled policy (parallel index).
        if let Some(while_expr) = &self.inner.policy.rules[idx].while_condition {
            if !self.eval(while_expr, request) {
                return false;
            }
        }
        true
    }

    /// Evaluate an expression against a request. Instance method
    /// because predicate references need the provider's registered
    /// libraries; otherwise identical to the free `eval` helper.
    fn eval(&self, expr: &Expr, request: &AuthorizationRequest) -> bool {
        match expr {
            Expr::Logical { op, lhs, rhs } => match op {
                LogicalOp::And => self.eval(lhs, request) && self.eval(rhs, request),
                LogicalOp::Or => self.eval(lhs, request) || self.eval(rhs, request),
            },
            Expr::Not { inner } => !self.eval(inner, request),
            Expr::Compare { op, lhs, rhs } => {
                let l = self.eval_value(lhs, request);
                let r = self.eval_value(rhs, request);
                compare_values(*op, &l, &r)
            }
            Expr::Literal(lit) => match lit {
                Literal::Bool(b) => *b,
                Literal::Str(s) => !s.is_empty(),
                Literal::Num(n) => *n != 0.0 && !n.is_nan(),
            },
            Expr::Var { .. } | Expr::Index { .. } => match self.eval_value(expr, request) {
                Value::Str(s) => !s.is_empty(),
                Value::Missing => false,
                Value::Bool(b) => b,
                Value::Num(n) => n != 0.0 && !n.is_nan(),
                // Bare wildcard in a truthy position (D-017 Phase-3) —
                // true iff any matching entry is non-empty. Mirrors
                // "any value present" existential.
                Value::Multi(vs) => vs.iter().any(|v| !v.is_empty()),
            },
            Expr::Predicate { alias, name, args } => {
                self.eval_predicate(alias, name, args, request)
            }
        }
    }

    fn eval_value(&self, expr: &Expr, request: &AuthorizationRequest) -> Value {
        match expr {
            Expr::Literal(Literal::Str(s)) => Value::Str(s.as_ref().to_string()),
            Expr::Literal(Literal::Num(n)) => Value::Num(*n),
            Expr::Literal(Literal::Bool(b)) => Value::Bool(*b),
            Expr::Var { facet, field } => lookup(request, *facet, field),
            Expr::Index { facet, field, key } => lookup_indexed(request, *facet, field, key),
            Expr::Predicate { alias, name, args } => {
                Value::Bool(self.eval_predicate(alias, name, args, request))
            }
            // Nested boolean expressions in a value slot become bools.
            Expr::Logical { .. } | Expr::Not { .. } | Expr::Compare { .. } => {
                Value::Bool(self.eval(expr, request))
            }
        }
    }

    /// Resolve a predicate reference. Alias lookup order:
    ///   1. Match against a declared `import "<path>" as <alias>` line
    ///      in the policy — if found, look up `<path>` in the library
    ///      map and dispatch to `<name>`.
    ///   2. If the alias equals the trailing segment of a registered
    ///      library path (`roles` for `std/roles`), dispatch there.
    /// Missing predicate → `false` (fail-closed). The compile stage
    /// already validated that the alias is declared, so a runtime miss
    /// only fires when a policy references a library that hasn't been
    /// registered on the provider yet.
    ///
    /// D-017 Phase-3: `args` carries the source-form argument
    /// expressions; each is evaluated against the request before the
    /// predicate closure sees it.
    fn eval_predicate(
        &self,
        alias: &str,
        name: &str,
        args: &[Expr],
        request: &AuthorizationRequest,
    ) -> bool {
        // Evaluate args once, in source order, into PredicateValues.
        let evaluated: Vec<PredicateValue> =
            args.iter().map(|a| self.eval_value(a, request)).collect();
        // Try import table first.
        for imp in &self.inner.policy.imports {
            if imp.alias.as_ref() == alias {
                if let Some(lib) = self.predicates.get(imp.path.as_ref()) {
                    if let Some(func) = lib.get(name) {
                        return func(request, &evaluated);
                    }
                }
                return false;
            }
        }
        // Fallback: auto-registered stdlib alias (`roles` for
        // `std/roles`) when the policy didn't declare the import
        // explicitly.
        if alias == "roles" {
            if let Some(lib) = self.predicates.get(STD_ROLES_PATH) {
                if let Some(func) = lib.get(name) {
                    return func(request, &evaluated);
                }
            }
        }
        false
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
// Temporal resolution
// ---------------------------------------------------------------------

/// Resolve `until` clauses to absolute deadlines using `load_time` as
/// the bind-time anchor for duration forms.
fn resolve_temporals(compiled: &Compiled, load_time: SystemTime) -> Vec<RuleTemporal> {
    let mut out = Vec::with_capacity(compiled.policy.rules.len());
    for rule in &compiled.policy.rules {
        let (until_absolute, until_facet) = match &rule.until {
            None => (None, None),
            Some(UntilClause::Rfc3339(s)) => {
                let resolved = parse_rfc3339_utc(s).ok_or(());
                (Some(resolved), None)
            }
            Some(UntilClause::Duration(secs)) => {
                let deadline = load_time.checked_add(Duration::from_secs(*secs)).ok_or(());
                (Some(deadline), None)
            }
            Some(UntilClause::Facet { facet, field }) => (None, Some((*facet, field.clone()))),
        };
        out.push(RuleTemporal {
            until_absolute,
            until_facet,
        });
    }
    out
}

fn default_clock() -> Clock {
    Arc::new(SystemTime::now)
}

// ---------------------------------------------------------------------
// Built-in `std/roles` predicate library
// ---------------------------------------------------------------------

/// The built-in `std/roles` predicate library. Auto-registered by
/// [`PolicyProvider::from_compiled`]; a policy can rely on
/// `roles.is_editor` / `roles.is_admin` / `roles.is_owner` without
/// explicitly importing `std/roles`.
///
/// The predicates read `principal.role` and `resource.owner` from the
/// request the same way an inline predicate would — the library
/// literally wraps `principal.role == "editor"` and friends. Extend
/// this map (or register a sibling library) when additional standard
/// roles emerge.
#[must_use]
pub fn stdlib_roles() -> HashMap<String, PredicateFn> {
    let mut m: HashMap<String, PredicateFn> = HashMap::new();
    m.insert(
        "is_editor".to_string(),
        Arc::new(|req: &AuthorizationRequest, _args: &[PredicateValue]| {
            principal_role(req) == "editor"
        }),
    );
    m.insert(
        "is_admin".to_string(),
        Arc::new(|req: &AuthorizationRequest, _args: &[PredicateValue]| {
            principal_role(req) == "admin"
        }),
    );
    // `roles.is_owner` — the zero-arg convenience shape that reads
    // `resource.owner` implicitly (Phase-2). Kept for backward compat
    // with existing policies; the arg-carrying sibling below is the
    // D-017 Phase-3 replacement authors should reach for.
    m.insert(
        "is_owner".to_string(),
        Arc::new(|req: &AuthorizationRequest, _args: &[PredicateValue]| {
            let owner = match lookup(req, Facet::Resource, "owner") {
                Value::Str(s) => s,
                _ => return false,
            };
            owner == req.principal.id.as_ref()
        }),
    );
    // `roles.is_owner_of(<owner-value>)` — D-017 Phase-3. Takes exactly
    // one argument; compares it against `req.principal.id`. Callers
    // pass `resource.owner` at authorship time
    // (`roles.is_owner_of(resource.owner)`) so the predicate isn't
    // locked into reading a specific facet slot — a future
    // multi-owner shape (e.g. `resource.owners` list, indexed
    // wildcard) plugs in without needing a new predicate name.
    m.insert(
        "is_owner_of".to_string(),
        Arc::new(|req: &AuthorizationRequest, args: &[PredicateValue]| {
            let Some(arg) = args.first() else {
                return false; // arg-count mismatch → fail-closed
            };
            match arg {
                PredicateValue::Str(s) => s.as_str() == req.principal.id.as_ref(),
                PredicateValue::Multi(vs) => vs.iter().any(|v| v == req.principal.id.as_ref()),
                _ => false,
            }
        }),
    );
    m
}

fn principal_role(request: &AuthorizationRequest) -> String {
    match lookup(request, Facet::Principal, "role") {
        Value::Str(s) => s,
        _ => String::new(),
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
// Expression evaluation helpers (facet lookup + value equality)
// ---------------------------------------------------------------------

/// A resolved runtime value — either a facet lookup result or a
/// literal. Kept as an enum so [`values_equal`] can be exact rather
/// than coercing everything to strings up-front.
///
/// # Multi (D-017 Phase-3)
///
/// The [`PredicateValue::Multi`] variant carries the set of matching
/// values for a wildcard-indexed access like `principal.claim["*"]`.
/// In a comparison, `Multi` reads as an existential — the comparison
/// is true iff SOME element satisfies it. Empty `Multi` → false. See
/// [`compare_values`] for the exact semantics.
#[derive(Debug, Clone)]
pub enum PredicateValue {
    Str(String),
    Num(f64),
    Bool(bool),
    /// A set of string values produced by a wildcard-indexed facet
    /// access. Empty `Multi` reads as "no matching entry" in
    /// comparisons — an existential over the empty set is false, so
    /// `<facet>.<field>["*"] != ""` on a request with no matching
    /// entries evaluates to false.
    Multi(Vec<String>),
    Missing,
}

pub(crate) type Value = PredicateValue;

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

fn lookup_principal(principal: &PrincipalRecord, field: &str, context: &[ContextEntry]) -> Value {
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

fn lookup_context(context: &[ContextEntry], prefix: &str, field: &str) -> Value {
    let key = format!("{prefix}.{field}");
    for entry in context {
        if entry.key.as_ref() == key {
            return Value::Str(entry.value.as_ref().to_string());
        }
    }
    Value::Missing
}

fn lookup_context_direct(context: &[ContextEntry], field: &str) -> Value {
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
        // Multi vs anything — handled by `compare_values` for wildcard
        // semantics; as a raw equality check, treat Multi as never-
        // equal (the caller should reach for compare_values).
        (Value::Multi(_), _) | (_, Value::Multi(_)) => false,
    }
}

/// Compare two [`PredicateValue`]s under an operator, honoring the
/// existential semantics of [`PredicateValue::Multi`] introduced in
/// D-017 Phase-3. Rules:
///
/// - Two scalars: standard [`values_equal`] against the operator.
/// - `Multi` vs scalar: existential — `==` is true iff SOME element
///   equals the scalar; `!=` is true iff SOME element differs from
///   the scalar. Empty `Multi` → false in both cases (the existential
///   over the empty set is false).
/// - `Multi` vs `Multi`: existential — `==` is true iff SOME pair
///   `(a, b)` in the product equals; `!=` mirrors.
pub(crate) fn compare_values(op: CompareOp, a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Multi(xs), Value::Multi(ys)) => {
            for x in xs {
                for y in ys {
                    let eq = x == y;
                    let matched = match op {
                        CompareOp::Eq => eq,
                        CompareOp::Ne => !eq,
                    };
                    if matched {
                        return true;
                    }
                }
            }
            false
        }
        (Value::Multi(xs), scalar) | (scalar, Value::Multi(xs)) => {
            for x in xs {
                let elem = Value::Str(x.clone());
                let eq = values_equal(&elem, scalar);
                let matched = match op {
                    CompareOp::Eq => eq,
                    CompareOp::Ne => !eq,
                };
                if matched {
                    return true;
                }
            }
            false
        }
        _ => {
            let eq = values_equal(a, b);
            match op {
                CompareOp::Eq => eq,
                CompareOp::Ne => !eq,
            }
        }
    }
}

/// Resolve a `<facet>.<field>[<key>]` indexed access (D-017 Phase-3).
///
/// - `principal.claim[<key>]` reads claims by URI. Exact key returns
///   [`Value::Str`] or [`Value::Missing`]; wildcard returns
///   [`Value::Multi`] with all claim values (empty when the principal
///   has no claims).
/// - Any other `<facet>.<field>[<key>]` reads from the context map
///   under the composite key `"<facet>.<field>.<key>"`. Wildcard
///   collects all context entries whose key starts with
///   `"<facet>.<field>."` and returns their values as a `Multi`.
fn lookup_indexed(
    request: &AuthorizationRequest,
    facet: Facet,
    field: &str,
    key: &IndexKey,
) -> Value {
    // principal.claim[...] reads the claim URIs.
    if matches!(facet, Facet::Principal) && field == "claim" {
        let claims = match request.principal.claims.as_ref() {
            Some(cs) => cs.as_slice(),
            None => &[],
        };
        return match key {
            IndexKey::Exact(k) => claims
                .iter()
                .find(|c| c.uri.as_ref() == k.as_ref())
                .map_or(Value::Missing, |c| Value::Str(c.value.as_ref().to_string())),
            IndexKey::Wildcard => Value::Multi(
                claims
                    .iter()
                    .map(|c| c.value.as_ref().to_string())
                    .collect(),
            ),
        };
    }
    // General case — composite-key lookup in the context map.
    let prefix = format!("{}.{field}.", facet.as_str());
    match key {
        IndexKey::Exact(k) => {
            let full = format!("{prefix}{k}");
            for entry in &request.context {
                if entry.key.as_ref() == full {
                    return Value::Str(entry.value.as_ref().to_string());
                }
            }
            Value::Missing
        }
        IndexKey::Wildcard => {
            let mut out = Vec::new();
            for entry in &request.context {
                if entry.key.as_ref().starts_with(prefix.as_str()) {
                    out.push(entry.value.as_ref().to_string());
                }
            }
            Value::Multi(out)
        }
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

// ---------------------------------------------------------------------
// RFC3339 (UTC) parsing — minimal, dep-free
// ---------------------------------------------------------------------

/// Parse a strict `YYYY-MM-DDTHH:MM:SSZ` RFC3339 UTC timestamp into a
/// [`SystemTime`]. Returns `None` for any non-UTC form or malformed
/// input. Optional fractional seconds (`.fff`) tolerated; timezone
/// offsets other than `Z` are rejected (Phase-2 scope).
///
/// Deliberately not pulled from `chrono` — the crate footprint stays
/// tiny and the parser is small enough that "add a dep" isn't
/// justified.
#[must_use]
pub fn parse_rfc3339_utc(s: &str) -> Option<SystemTime> {
    let bytes = s.as_bytes();
    // Minimum: `YYYY-MM-DDTHH:MM:SSZ` = 20 chars.
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i32 = ascii_digits(&bytes[0..4])?;
    let month: u32 = ascii_digits(&bytes[5..7])?;
    let day: u32 = ascii_digits(&bytes[8..10])?;
    let hour: u32 = ascii_digits(&bytes[11..13])?;
    let minute: u32 = ascii_digits(&bytes[14..16])?;
    let second: u32 = ascii_digits(&bytes[17..19])?;

    // Everything after the seconds must be either an immediate `Z`
    // or optional `.<digits>Z`.
    let mut rest = 19;
    if rest < bytes.len() && bytes[rest] == b'.' {
        rest += 1;
        let frac_start = rest;
        while rest < bytes.len() && bytes[rest].is_ascii_digit() {
            rest += 1;
        }
        if rest == frac_start {
            return None; // `.` with no digits
        }
        // Discard fractional seconds — SystemTime precision is
        // seconds-only for RFC3339 here.
    }
    if rest >= bytes.len() || bytes[rest] != b'Z' {
        return None;
    }
    if rest + 1 != bytes.len() {
        return None; // trailing junk after `Z`
    }

    if month == 0 || month > 12 || day == 0 || day > 31 || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let total_secs: i64 = i64::from(days) * 86_400
        + i64::from(hour) * 3_600
        + i64::from(minute) * 60
        + i64::from(second);
    if total_secs < 0 {
        // We only need to represent times ≥ 1970 for Phase-2's
        // realistic policy deadlines; pre-epoch RFC3339 is out of
        // scope.
        return None;
    }
    Some(UNIX_EPOCH + Duration::from_secs(total_secs as u64))
}

fn ascii_digits<T: std::str::FromStr>(b: &[u8]) -> Option<T> {
    if !b.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    std::str::from_utf8(b).ok()?.parse().ok()
}

/// Howard Hinnant's `days_from_civil` — converts a proleptic Gregorian
/// (Y, M, D) to days since the Unix epoch (1970-01-01). Public-domain;
/// see <https://howardhinnant.github.io/date_algorithms.html>.
fn days_from_civil(y: i32, m: u32, d: u32) -> i32 {
    let (y, m) = if m <= 2 { (y - 1, m + 9) } else { (y, m - 3) };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u32;
    let doy = (153 * m + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i32 - 719_468
}
