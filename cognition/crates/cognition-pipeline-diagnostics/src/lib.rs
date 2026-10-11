//! Structured pipeline diagnostics — §32 of the Component
//! Pipeline Framework.
//!
//! One [`Diagnostic`] carries every piece of information the
//! spec's example message includes: an E-code, severity, source
//! port descriptor + type, target port descriptor + type, a
//! prose message, structured cause list (individual
//! [`CompatibilityError`] entries the compat engine emitted), and
//! any adapter paths the registry offered.  Downstream renderers
//! (CLI plain-text, VelaFlow inline overlay, VS Code
//! `PublishDiagnosticsParams`, CI report) all consume the same
//! [`Diagnostic`] shape.
//!
//! Primary entry point: [`edge_diagnostic`] takes a producer
//! port + consumer port + adapter registry, runs the
//! compatibility engine, and returns:
//!
//! - [`None`] on [`Compatibility::Direct`] — no diagnostic.
//! - [`Some(Diagnostic { severity: Note })`] on
//!   [`Compatibility::Adaptable`] — adapter chain required, user
//!   must accept (§12 no-silent-scaffolding).
//! - [`Some(Diagnostic { severity: Error })`] on
//!   [`Compatibility::Incompatible`] — no way to bridge.
//!
//! [`CompatibilityError`]: cognition_pipeline_types::CompatibilityError
//! [`Compatibility::Direct`]: cognition_pipeline_types::Compatibility::Direct
//! [`Compatibility::Adaptable`]: cognition_pipeline_types::Compatibility::Adaptable
//! [`Compatibility::Incompatible`]: cognition_pipeline_types::Compatibility::Incompatible

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod codes;
pub mod diagnostic;
pub mod edge;
pub mod render;

pub use codes::{
    E_EDGE_ADAPTABLE, E_EDGE_INCOMPATIBLE,
};
pub use diagnostic::{Diagnostic, PortRef, Severity};
pub use edge::edge_diagnostic;
pub use render::render_plaintext;
