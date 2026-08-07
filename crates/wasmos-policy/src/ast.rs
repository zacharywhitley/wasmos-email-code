//! Abstract syntax tree for the Vela policy DSL.
//!
//! Kept deliberately small — the language is small. All node types are
//! `serde`-derivable so a compiled policy can be dumped to JSON for
//! debugging or moved between processes.

use std::sync::Arc;

/// A complete policy document. Corresponds to
/// `policy "<name>" { <rule>* }` in the source.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Policy {
    /// The policy name as declared in `policy "..." { ... }`. Used as
    /// the identifier that flows into
    /// `wasmos_auth::AuthorizationDecision::policy` so audit records
    /// diff meaningfully.
    pub name: Arc<str>,
    pub rules: Vec<Rule>,
}

/// A single rule: `allow document.read(id) if principal.role == "editor"`
/// or `deny * on document.write(id) if resource.locked == "true"`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Rule {
    pub effect: Effect,
    /// The action, e.g. `document.read`. `None` when the source used
    /// `*.<op>(...)` in the action position — the rule matches any
    /// action namespace with the given operation.
    pub action_namespace: Option<Arc<str>>,
    /// The action operation, e.g. `read` in `document.read`. Never `*`
    /// on its own — wildcards are only accepted in the leading
    /// namespace slot per D-017 scope.
    pub action_operation: Arc<str>,
    /// The resource variable name — the identifier inside the action's
    /// parens, e.g. `id` in `document.read(id)`. The compiler surfaces
    /// this in the emitted authority's `resource` slot as the literal
    /// symbol so a downstream provider that binds resources by URI can
    /// substitute at authorization time.
    pub resource_var: Arc<str>,
    /// The `if <expr>` clause. `None` when absent — a rule with no
    /// condition unconditionally matches its action/resource pair. The
    /// evaluator merges `if` and `on` into one predicate at compile
    /// time; only one field is needed on the AST because the parser
    /// combines them.
    pub condition: Option<Expr>,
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
