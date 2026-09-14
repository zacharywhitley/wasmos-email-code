// Vela Styling IR — parser, AST, compiler, validation.
//
// This crate implements the grammar in `docs/styling-ir/grammar.md`
// against the design proposal in `docs/vela-styling-ir.md` and the
// paper compile in `docs/styling-ir/paper-compile.md`. Adopted by
// [D-011]. Phase 1 target: parse + compile the vela-button style
// bundle + a light theme, produce a backend-neutral `ResolvedBundle`
// the CSS backend consumes.
//
// Module layout:
//   - `ast`    — plain data the parser produces (`StyleBlock`,
//                `ThemeBlock`, `StateBlock`, etc.), each node span-
//                tagged for error reporting.
//   - `parser` — hand-written recursive-descent parser over the
//                grammar spec's terminals. Newline-terminated
//                declarations per TBD-4 resolution.
//   - `roles`  — loader for the role catalog JSON emitted from
//                `docs/styling-ir/roles.md`.
//   - `compile`— validation + resolution against a theme, produces a
//                `ResolvedBundle`.
//   - `contrast` — WCAG contrast-ratio computation (relative luminance).

pub mod ast;
pub mod compile;
pub mod contrast;
pub mod parser;
pub mod roles;

pub use ast::{
    AxisName, ExtensionBlock, ExtensionDecl, MapBlock, MapDecl, Span, StateBlock, StateDecl,
    StateName, StyleBlock, ThemeBlock, TokenDecl, TopItem, VariantClause,
};
pub use compile::{
    CompileError, CompileResult, ResolvedBundle, ResolvedProperty, ResolvedState, ResolvedStyle,
};
pub use contrast::{contrast_ratio, relative_luminance};
pub use parser::{parse, parse_theme, ParseError};
pub use roles::{Role, RoleCatalog, RoleFamily};
