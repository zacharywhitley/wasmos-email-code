//! `wasmos-policy` — Vela's declarative policy DSL.
//!
//! Per [D-017](../../../docs/decisions.md#d-017), Vela ships a custom,
//! purpose-built policy DSL that compiles to FortuneCookie-shape
//! `Authority` records (the [D-016](../../../docs/decisions.md#d-016)
//! grant shape). This crate is the parser + compiler + runtime evaluator
//! for that DSL.
//!
//! # Central position
//!
//! - **Parser.** Hand-rolled recursive-descent. Turns source text into
//!   an [`ast::Policy`]. Errors carry line + column so an editor can
//!   render red-squiggles at the right span.
//! - **Compiler.** Walks the AST and emits one
//!   [`wasmos_auth::Authority`] per `allow` rule, encoding the rule's
//!   predicate as a Vela-DSL-native [`wasmos_auth::Caveat`] the runtime
//!   evaluates against the request. `deny` rules become
//!   deny-override caveats that veto the corresponding `allow`.
//! - **Runtime evaluator.** [`PolicyProvider`] implements
//!   [`wasmos_auth::provider::RuntimeAuth`], so a parsed+compiled
//!   policy IS a valid provider — consumers plug it in exactly where
//!   they'd wire `DevProvider`.
//!
//! # Grammar (7-line summary — D-017 Phase-2)
//!
//! ```text
//! policy    ::= 'policy' STRING ('version' STRING)? '{' import* rule* '}'
//! import    ::= 'import' STRING ('as' IDENT)?
//! rule      ::= effect action_spec ('if' expr)? ('on' expr)? ('until' temporal)? ('while' expr)?
//! action_spec ::= (IDENT | '*') '.' (IDENT | '*') '(' (IDENT | '*') ')'
//! expr      ::= facet_access | predicate_ref | comparison | 'and' | 'or' | 'not' | '(' expr ')'
//! temporal  ::= RFC3339_STRING | DURATION_LITERAL | facet_access
//! predicate_ref ::= IDENT '.' IDENT
//! ```
//!
//! Where `effect ::= 'allow' | 'deny'`,
//! `facet_access ::= ('principal' | 'resource' | 'action' | 'context') '.' IDENT`,
//! `comparison ::= expr ('==' | '!=') expr`,
//! and `DURATION_LITERAL ::= INT ('s' | 'm' | 'h' | 'd' | 'w')`.
//! Comments are `#` to end of line; string escapes: `\n`, `\t`, `\"`,
//! `\\`. `*` slots match anything.
//!
//! # Example
//!
//! ```
//! use wasmos_policy::compile;
//! let src = r#"
//!     policy "document-editor" version "2.1.0" {
//!         import "std/roles" as roles
//!
//!         allow document.read(id) if roles.is_editor or roles.is_admin
//!         allow document.write(id) if roles.is_admin
//!             or (roles.is_editor and roles.is_owner)
//!         deny document.write(id) if resource.locked == "true"
//!     }
//! "#;
//! let compiled = compile(src).expect("parse + compile");
//! assert_eq!(compiled.policy.name.as_ref(), "document-editor");
//! assert_eq!(compiled.policy.version.as_deref(), Some("2.1.0"));
//! assert_eq!(compiled.authorities.len(), 3); // one per rule
//! ```
//!
//! # What ships in D-017 Phase-2
//!
//! - Everything from Phase-1: parser, compiler, runtime evaluator,
//!   facet access, wildcard action namespace, `==` / `!=`, `and` /
//!   `or` / `not`, deny-overrides-allow, fail-closed default.
//! - **Per-policy versioning** — `policy "..." version "..."`; metadata
//!   only in Phase-2 (no semver range matching).
//! - **`import` of shared predicate libraries** — `import "std/roles"
//!   as roles`; the runtime auto-registers a built-in `std/roles`
//!   library (`is_editor`, `is_admin`, `is_owner`). Additional
//!   libraries register via
//!   [`PolicyProvider::with_predicate_library`].
//! - **Richer wildcards** — `*` in the operation slot
//!   (`document.*(id)`) and in the resource slot (`document.read(*)`).
//! - **Temporal caveats** — `until <RFC3339 | duration | facet>` and
//!   `while <expr>`. Duration forms bind at policy-load time
//!   (bind-time semantics documented on [`ast::UntilClause::Duration`]).
//!
//! # What ships in D-017 Phase-3 (rolling)
//!
//! - **Facet-key wildcards in comparisons** —
//!   `principal.claim["<uri>"]` and `principal.claim["*"]`, with
//!   existential semantics for the wildcard form (`!= ""` reads as
//!   "at least one non-empty claim present"). See [`ast::IndexKey`]
//!   and [`runtime::PredicateValue::Multi`].
//! - **Predicate references with arguments** — `<alias>.<name>(arg,
//!   ...)` calls carry args in source order; args are evaluated in
//!   the caller's scope and the closure receives a slice of
//!   [`runtime::PredicateValue`]s. The stdlib `roles.is_owner_of(<v>)`
//!   is the first arg-carrying built-in. Phase-2 zero-arg predicates
//!   are unaffected — the encoding stays byte-identical.
//! - **Version-range matching semantics** —
//!   [`PolicyProvider::require_version`] takes a semver range like
//!   `">=2.0.0, <3.0.0"` and returns `Result<(), VersionError>`. Use
//!   [`PolicyProvider::version_semver`] for the parsed
//!   [`semver::Version`]. Phase-2 shipped the header as metadata only;
//!   Phase-3 gives runtimes a first-class version-negotiation surface.
//!
//! # What remains deferred
//!
//! - Language Server Protocol shim.

#![deny(rust_2018_idioms)]

pub mod ast;
pub mod compile;
pub mod format;
pub mod parser;
pub mod runtime;

pub use ast::{Effect, Expr, Import, IndexKey, Literal, Policy, Rule, UntilClause};
pub use compile::{compile, CompileError, Compiled};
pub use format::{
    format_range, format_range_with, format_source, format_source_or_original,
    format_source_or_original_with, format_source_with, FormatAlignment, FormatError, FormatIndent,
    FormatOptions, FormatSpacing, RangeEdit,
};
pub use parser::{parse, ParseError, Position};
pub use runtime::{
    stdlib_roles, Clock, PolicyProvider, PredicateFn, PredicateValue, VersionError, STD_ROLES_PATH,
};
