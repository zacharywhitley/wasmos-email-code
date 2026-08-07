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
//! # Grammar (7-line summary)
//!
//! ```text
//! policy    ::= 'policy' STRING '{' rule* '}'
//! rule      ::= effect action_spec ('if' expr)? ('on' expr)?
//! effect    ::= 'allow' | 'deny'
//! action_spec ::= (IDENT | '*') '.' IDENT '(' IDENT ')'
//! expr      ::= or_expr
//! or_expr   ::= and_expr ('or' and_expr)*
//! and_expr  ::= not_expr ('and' not_expr)*
//! not_expr  ::= 'not' not_expr | primary
//! primary   ::= '(' expr ')' | comparison | literal | facet_access
//! comparison ::= facet_access ('==' | '!=') (STRING | NUMBER | BOOL | facet_access)
//! facet_access ::= ('principal' | 'resource' | 'action' | 'context') '.' IDENT
//! ```
//!
//! Comments are `#` to end of line. String literals accept
//! `\n`, `\t`, `\"`, `\\` escapes. `*` in the action-name slot is a
//! wildcard that matches any action.
//!
//! # Example
//!
//! ```
//! use wasmos_policy::compile;
//! let src = r#"
//!     policy "document-editor" {
//!         allow document.read(id)
//!             if principal.role == "editor" or principal.role == "admin"
//!         allow document.write(id)
//!             if principal.role == "admin"
//!         deny document.write(id) if resource.locked == "true"
//!     }
//! "#;
//! let compiled = compile(src).expect("parse + compile");
//! assert_eq!(compiled.policy.name.as_ref(), "document-editor");
//! assert_eq!(compiled.authorities.len(), 3); // one per rule
//! ```
//!
//! # What ships in D-017
//!
//! - Parser (all grammar constructs above), compiler, runtime evaluator,
//!   `RuntimeAuth` impl.
//! - String / boolean / numeric literals, `==` / `!=` / `and` / `or` /
//!   `not` / parentheses.
//! - Facet access on `principal`, `resource`, `action`, `context`.
//! - Action-slot wildcards (`*`).
//! - Comments, standard string escapes.
//! - Deny-overrides-allow precedence (see [`compile`]).
//!
//! # What is deferred to Phase-2
//!
//! - Per-policy versioning (`[[policy]] version = "..."` metadata).
//! - `import` of shared predicate libraries.
//! - Richer wildcards (in resource / facet-key slots).
//! - Temporal caveats (`until`, `while`).
//! - Language Server Protocol shim for editor tooling.

#![deny(rust_2018_idioms)]

pub mod ast;
pub mod compile;
pub mod parser;
pub mod runtime;

pub use ast::{Effect, Expr, Literal, Policy, Rule};
pub use compile::{compile, CompileError, Compiled};
pub use parser::{parse, ParseError, Position};
pub use runtime::PolicyProvider;
