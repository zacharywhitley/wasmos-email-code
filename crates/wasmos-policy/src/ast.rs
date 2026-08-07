//! Abstract syntax tree for the Vela policy DSL.
//!
//! Kept deliberately small — the language is small. All node types are
//! `serde`-derivable so a compiled policy can be dumped to JSON for
//! debugging or moved between processes.

use std::sync::Arc;

/// A complete policy document. Corresponds to
/// `policy "<name>" ('version' STRING)? '{' <import>* <rule>* '}'` in
/// the source.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Policy {
    /// The policy name as declared in `policy "..." { ... }`. Used as
    /// the identifier that flows into
    /// `wasmos_auth::AuthorizationDecision::policy` so audit records
    /// diff meaningfully.
    pub name: Arc<str>,
    /// Optional per-policy version string, as declared in
    /// `policy "..." version "2.1.0" { ... }` (D-017 Phase-2). Metadata
    /// only in Phase-2 — the runtime surfaces it via
    /// [`crate::PolicyProvider::version`] for audit trails + authoring
    /// tools but does NOT do version-range matching. Future landings
    /// MAY add semver enforcement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<Arc<str>>,
    /// Predicate-library imports, in source order (D-017 Phase-2). Each
    /// import binds an alias that later `<alias>.<name>` expressions
    /// resolve against. Missing imports for referenced aliases are a
    /// compile-time error.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<Import>,
    pub rules: Vec<Rule>,
}

/// A shared predicate-library import: `import "std/roles" as roles`.
/// The alias defaults to the last path segment when the `as <IDENT>`
/// clause is absent (so `import "std/roles"` binds the `roles` alias).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Import {
    /// The library path — the string literal after `import`. Free-form:
    /// interpreted by the [`crate::runtime::PolicyProvider`] as a key
    /// into its registered predicate-library map. The built-in
    /// `std/roles` library is auto-registered.
    pub path: Arc<str>,
    /// The alias bound in the source. Absent-`as` defaults to the
    /// last `/`-separated segment of [`Self::path`].
    pub alias: Arc<str>,
}

/// A single rule: `allow document.read(id) if principal.role == "editor"`
/// or `deny * on document.write(id) if resource.locked == "true"`.
/// Phase-2 adds optional `until` + `while` temporal caveats.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Rule {
    pub effect: Effect,
    /// The action namespace, e.g. `document` in `document.read`.
    /// `None` when the source used `*.<op>(...)` — the rule matches
    /// any action namespace with the given operation.
    pub action_namespace: Option<Arc<str>>,
    /// The action operation, e.g. `read` in `document.read`. The literal
    /// `"*"` value indicates the operation-slot wildcard from
    /// `document.*(id)` (D-017 Phase-2). Concrete operations are
    /// identifiers.
    pub action_operation: Arc<str>,
    /// The resource variable name — the identifier inside the action's
    /// parens, e.g. `id` in `document.read(id)`. The literal `"*"` value
    /// indicates the resource-slot wildcard from `document.read(*)`
    /// (D-017 Phase-2). Concrete names are identifiers the compiler
    /// surfaces in the emitted authority's `resource` slot as a
    /// placeholder for a downstream provider that binds resources by URI.
    pub resource_var: Arc<str>,
    /// The `if <expr>` clause (and `on <expr>`, ANDed in when both are
    /// present). `None` when absent — a rule with no condition
    /// unconditionally matches its action/resource pair.
    pub condition: Option<Expr>,
    /// The `until <temporal>` clause. Rule is inactive after this
    /// deadline. Duration forms bind at policy-load time (see
    /// [`UntilClause::Duration`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<UntilClause>,
    /// The `while <expr>` clause. Rule is only active when this
    /// expression evaluates truthy against the request. Evaluated
    /// per-request (does NOT bind at load time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub while_condition: Option<Expr>,
}

impl Rule {
    /// Whether this rule uses the operation-slot wildcard (`document.*(id)`).
    #[must_use]
    pub fn is_operation_wildcard(&self) -> bool {
        self.action_operation.as_ref() == "*"
    }

    /// Whether this rule uses the resource-slot wildcard (`document.read(*)`).
    #[must_use]
    pub fn is_resource_wildcard(&self) -> bool {
        self.resource_var.as_ref() == "*"
    }
}

/// The two possible effects a rule may declare. Mirrors
/// `wasmos_auth::Effect` — same allow/deny discriminator, extended with
/// its DSL-side textual span in error messages via
/// [`crate::parser::Position`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effect {
    Allow,
    Deny,
}

/// The `until` temporal clause on a rule (D-017 Phase-2). Three forms;
/// see the crate README for the full authoring notes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum UntilClause {
    /// `until "2026-12-31T00:00:00Z"` — RFC3339 UTC deadline (strict
    /// `YYYY-MM-DDTHH:MM:SSZ` form). Parsed at construction time; the
    /// AST carries the source string so error messages can point at the
    /// original literal.
    Rfc3339(Arc<str>),
    /// `until 24h` — a bind-time-relative duration in seconds. Bound
    /// when the policy is LOADED (not when the request arrives): the
    /// deadline is `provider_construction_time + duration`. Supported
    /// suffixes: `s`, `m`, `h`, `d`, `w`. This lets a security engineer
    /// say "rule expires 30 minutes after boot" without needing to
    /// synthesize an RFC3339 string at policy-authoring time.
    Duration(u64),
    /// `until <facet>.<field>` — the deadline is read from the request
    /// at eval time and parsed as RFC3339. Absent / unparseable values
    /// deactivate the rule (fail-closed).
    Facet { facet: Facet, field: Arc<str> },
}

/// A boolean expression over `principal.*`, `resource.*`, `action.*`,
/// `context.*` facet accesses and string / numeric / boolean literals.
///
/// The evaluator tree-walks this at authorization time. The compiler
/// also serializes it to a compact expression string that rides on the
/// emitted `Authority`'s caveats — see [`crate::compile`] for the
/// encoding format.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Expr {
    /// A `principal.role` / `resource.owner` / `action.name` /
    /// `context.time_of_day` style variable reference. Split into
    /// (facet, field) for cheap dispatch at eval time.
    Var { facet: Facet, field: Arc<str> },
    /// An indexed facet access like `principal.claim["role"]` or
    /// `principal.claim["*"]` (D-017 Phase-3). The `key` is either a
    /// literal string key (exact match) or the [`IndexKey::Wildcard`]
    /// marker (any key). Semantics:
    ///
    /// - `principal.claim["<uri>"]` reads the claim whose URI matches
    ///   `<uri>` verbatim; a missing claim yields
    ///   [`crate::runtime::PredicateValue::Missing`].
    /// - For any other facet, `<facet>.<field>["<key>"]` reads the
    ///   context entry under the composite key
    ///   `"<facet>.<field>.<key>"`.
    /// - `<facet>.<field>["*"]` resolves to the *set* of matching
    ///   values (all claim values for `principal.claim`; all context
    ///   entries prefixed with `"<facet>.<field>."` otherwise). In a
    ///   comparison, the wildcard is existential — the comparison is
    ///   true iff SOME element satisfies it. Empty set → false, so
    ///   `principal.claim["*"] != ""` reads as "at least one non-empty
    ///   claim exists".
    Index {
        facet: Facet,
        field: Arc<str>,
        key: IndexKey,
    },
    /// A predicate-library reference like `roles.is_editor` (D-017
    /// Phase-2, zero-arg) or `roles.is_owner_of(resource.owner)`
    /// (D-017 Phase-3, arg-carrying). `alias` matches an [`Import`]
    /// binding; `name` is the predicate function within that library.
    /// Resolved at eval time against the runtime's registered
    /// libraries. `args` is empty for zero-arg calls (Phase-2 shape)
    /// and non-empty for arg-carrying calls (Phase-3 shape); each
    /// argument is evaluated in the caller's scope at authorization
    /// time and the resulting [`crate::runtime::PredicateValue`]
    /// slice is what the closure sees.
    Predicate {
        alias: Arc<str>,
        name: Arc<str>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<Expr>,
    },
    /// A string / number / boolean literal.
    Literal(Literal),
    /// `<lhs> == <rhs>` or `<lhs> != <rhs>`.
    Compare {
        op: CompareOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// `<lhs> and <rhs>` / `<lhs> or <rhs>`.
    Logical {
        op: LogicalOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    /// `not <inner>`.
    Not { inner: Box<Expr> },
}

/// Index key on an [`Expr::Index`] node (D-017 Phase-3). An exact
/// string matches the key verbatim (`principal.claim["role"]`); the
/// wildcard marker matches any key (`principal.claim["*"]`).
///
/// The parser turns a bracketed string literal `["*"]` into
/// [`IndexKey::Wildcard`] and any other bracketed string into
/// [`IndexKey::Exact`]. This means the literal `"*"` claim URI cannot
/// be indexed exactly — it always parses as the wildcard. See the
/// crate README for the authoring note.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum IndexKey {
    Exact(Arc<str>),
    Wildcard,
}

/// The four facets a predicate may access. Matches the WIT
/// `authorization-request` shape (principal + action + resource +
/// context) exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Facet {
    Principal,
    Resource,
    Action,
    Context,
}

impl Facet {
    /// The textual token that names this facet in the source language.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Facet::Principal => "principal",
            Facet::Resource => "resource",
            Facet::Action => "action",
            Facet::Context => "context",
        }
    }
}

/// String / number / boolean literal values a predicate can reference.
///
/// Numbers are `f64` because JSON policy dumps and the wire encoding
/// of the compiled expression are text; a single numeric type keeps the
/// evaluator small. Integer comparisons still work — the operator is
/// bitwise-exact equality on the string form (see
/// [`crate::runtime::equal`]) so `principal.age == "42"` and
/// `context.count == 42` both compare against the request's stringified
/// value.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Literal {
    Str(Arc<str>),
    Num(f64),
    Bool(bool),
}

impl Eq for Literal {}

/// The two comparison operators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompareOp {
    Eq,
    Ne,
}

/// The two logical connectives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogicalOp {
    And,
    Or,
}
