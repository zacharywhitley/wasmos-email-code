//! `wasmos-viz-ir` — Vela's declarative visualization IR.
//!
//! Per [D-018 §Follows-from](../../../docs/decisions.md#d-018)'s
//! Phase-3 bullet ("declarative source/marks/interactions/style
//! shape per idea #10"), Vela ships a purpose-built visualization
//! IR that decouples authoring intent from renderer. The IR is
//! **intent** — no D3 idiom names, no CSS syntax, no literal hex
//! codes for colours; colour references travel through the shipped
//! chart-palette roles ([D-011 §Consequences](../../../docs/decisions.md#d-011))
//! so a theme swap re-skins every mark without touching the source.
//!
//! This crate is the parser + validator + compiler for that IR.
//! Runtime evaluation happens on the JS side (`@wasmos/visualization`
//! consumes the `CompiledVisualization` this crate emits and drives
//! the same `<vela-chart>` renderer the Phase-1 landing shipped).
//!
//! # Central position
//!
//! - **Parser.** Hand-rolled recursive-descent. Turns source text
//!   into an [`ast::Visualization`]. Errors carry line + column so
//!   an editor extension can render red squiggles.
//! - **Validator.** Runs after parse; checks undefined columns,
//!   unknown chart-palette roles, invalid mark channels, duplicate
//!   sources/columns, degenerate interactions. Emits all failures
//!   in one pass — the compiler expects to see the full harvest.
//! - **Compiler.** Lowers the AST to a serialisable
//!   [`compile::CompiledVisualization`] shape backends consume. The
//!   D3 `<vela-chart>` renderer is one such backend; canvas /
//!   WebGL / static PNG / terminal box-drawing are peer backends
//!   analogous to D-011's Styling IR pattern.
//!
//! # Grammar sketch (7-line summary — D-018 §Follows-from Phase-3)
//!
//! ```text
//! visualization "name" {
//!     source <name> { query: "<sql>" columns: [<name>: <type>, ...] }
//!     marks {
//!         <mark-type> { <channel>: <column>, ... }
//!         <mark-type> { <channel>: chart-<role>(<column>), ... }
//!     }
//!     interactions { <event>: <action>, ... }
//!     style { padding: <n>, axes { <role>, ... } }
//! }
//! ```
//!
//! The dashboard container (shipped 2026-08-08) composes multiple
//! visualizations under one shell with shared filter cells + selection
//! linking. Grammar sketch:
//!
//! ```text
//! dashboard "name" version "x.y.z" {
//!     require role in ("engineer", "manager", ...)
//!     import "path/to/panel.viz" as name
//!     filter <name> { default: "..." options: ["...", ...] }
//!     panel "Title" {
//!         require role in ("...")
//!         visualization <ref>
//!         link selection to "Other Panel"
//!     }
//! }
//! ```
//!
//! The full authoritative spec lives at
//! [`docs/viz-ir/grammar.md`](../../../docs/viz-ir/grammar.md); the
//! dashboard-specific semantics live at
//! [`docs/viz-ir/dashboards.md`](../../../docs/viz-ir/dashboards.md).
//!
//! # Example
//!
//! ```
//! use wasmos_viz_ir::{compile_source, ChartPaletteRoles};
//!
//! let src = r#"
//! visualization "requests" {
//!     source dataset {
//!         query: "SELECT bucket, latency FROM t"
//!         columns: [bucket: temporal, latency: number]
//!     }
//!     marks {
//!         line { x: bucket, y: latency, stroke: chart-categorical(bucket) }
//!     }
//! }
//! "#;
//! let compiled = compile_source(src, &ChartPaletteRoles::seed())
//!     .expect("compile");
//! assert_eq!(compiled.name, "requests");
//! assert_eq!(compiled.marks[0].mark_type, "line");
//! ```

pub mod ast;
pub mod compile;
pub mod parser;
pub mod validate;

pub use ast::{
    ColumnSpec, ColumnType, Dashboard, DashboardImport, Filter, InteractionAction, InteractionDecl,
    InteractionEvent, InteractionsBlock, MarkBinding, MarkDecl, MarkType, MarkValue, MarksBlock,
    Panel, RequireRole, SelectionLink, SourceBlock, Span, StyleAxes, StyleAxisRole, StyleBlock,
    StylePadding, TopLevel, Visualization,
};
pub use compile::{
    compile, compile_dashboard, compile_source, CompileError, CompileResult, CompileSourceError,
    CompiledAuthorization, CompiledDashboard, CompiledEncoding, CompiledEncodingValue,
    CompiledFilter, CompiledInteraction, CompiledMark, CompiledPanel, CompiledSelectionEdge,
    CompiledSource, CompiledStyle, CompiledVisualization, DashboardResolver, MapDashboardResolver,
};
pub use parser::{parse, parse_top_level, ParseError};
pub use validate::{
    validate, validate_dashboard, ChartPaletteRoles, ValidateError, ValidateErrorKind,
};
