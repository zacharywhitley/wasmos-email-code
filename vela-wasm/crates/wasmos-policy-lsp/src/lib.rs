//! `wasmos-policy-lsp` — Language Server Protocol shim for the Vela
//! `wasmos-policy` DSL.
//!
//! Per [D-017 Phase-3](../../../docs/decisions.md#d-017), an editor-side
//! LSP process wraps the [`wasmos_policy`] parser + compiler so
//! Neovim / Zed / Helix / Emacs / VSCode all get the same four
//! integrated features:
//!
//! - **Diagnostics.** On `didOpen` / `didChange`, parse + compile the
//!   buffer and publish parser + compiler errors as LSP `Diagnostic`s
//!   with the offending line + column highlighted. Suspicious-but-legal
//!   shapes (unused imports, orphan `deny` with no matching `allow`)
//!   ride the same channel as warnings.
//! - **Autocomplete.** Statement-position keyword completion (`allow`,
//!   `deny`, `if`, `and`, …) plus facet-field completion after a
//!   `principal.` / `resource.` / `action.` / `context.` prefix.
//! - **Hover.** Hovering over any token inside a rule renders the
//!   compiled [`wasmos_auth::Authority`] as a fenced JSON block — the
//!   same shape the runtime evaluator consumes.
//! - **Go-to-definition.** Jumping from a `<alias>.<predicate>`
//!   reference resolves to the `import "…" as <alias>` line for
//!   in-file predicate libraries or a companion `.policy` file for
//!   cross-file imports (see [`analysis::goto_definition`]).
//!
//! # Wire shape
//!
//! Speaks stdio LSP by default via the `wasmos-policy-lsp` binary
//! (`--stdio`). Extensions that spawn the server rely on the standard
//! LSP framing; there is no HTTP / socket transport. See
//! [`Backend::serve_stdio`] for the entry point the binary calls.
//!
//! # Testing
//!
//! The [`Backend`] type exposes the LSP methods directly (via the
//! [`tower_lsp::LanguageServer`] trait). Unit tests exercise the
//! analyses at the pure-function boundary (see the `analysis`
//! sub-module) and the LSP methods through an in-process
//! [`test_harness::TestHarness`] that constructs a `Backend` with a
//! sink client — no stdio wiring, no real tokio-io.

#![deny(rust_2018_idioms)]

pub mod analysis;
pub mod backend;
pub mod documents;
pub mod test_harness;
pub mod workspace;

pub use backend::Backend;
pub use workspace::WorkspaceIndex;
