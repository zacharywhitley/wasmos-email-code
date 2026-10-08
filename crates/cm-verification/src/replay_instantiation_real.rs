//! Phase 2.5 — real-runtime instantiation drive.
//!
//! Complements `replay_instantiation` (abstract state machine) with
//! an adapter that actually invokes
//! `wasmcm_runtime::Runtime::instantiate` against a compiled .wasm
//! component. Covers one shape today (a scalar-only, imports-free
//! component); the orchestrator interface is in place for broader
//! coverage as more fixtures land.
//!
//! The adapter is NOT a reimplementation of the abstract state
//! machine. It is a thin wrapper that:
//!
//! 1. Parses component bytes via `wasmcm_parser::parse`.
//! 2. Builds a `Runtime<WasmtimeCoreEngine>`.
//! 3. Invokes `Runtime::instantiate` and reports the outcome.
//!
//! If instantiation reports `UnsatisfiedImport` or a type mismatch,
//! the adapter translates that into the same `ReplayFailure`
//! vocabulary the abstract adapter uses, so a mixed-adapter run can
//! compare the two.

use std::sync::Arc;

use wasmcm_adapter_wasmtime_core::WasmtimeCoreEngine;
use wasmcm_parser::parse;
use wasmcm_runtime::{Runtime, RuntimeError};

/// Observable outcome of a real-runtime instantiate attempt. Mirrors
/// the abstract InstantiationWorld's step outcomes so the two can be
/// diffed by a future cross-adapter test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstantiateOutcome {
    /// The runtime returned Ok(_). Includes the ordered export
    /// names so the caller can assert on the published surface.
    Ready {
        /// Ordered export names from the resulting instance.
        export_names: Vec<String>,
    },
    /// The runtime rejected the component with a specific error kind.
    Rejected {
        /// Static label mapped onto one of `wasmcm_runtime::RuntimeError`
        /// variants (`UnsatisfiedImport`, `ImportedExportMissing`,
        /// `TypeMismatch`, `Unsupported`, `Engine`).
        trap: &'static str,
        /// Human-readable detail — e.g. the missing import name.
        detail: String,
    },
}

/// Errors from spawning the adapter.
#[derive(Debug, thiserror::Error)]
pub enum RealReplayError {
    /// The .wasm bytes did not parse.
    #[error("parse failed: {0}")]
    Parse(String),
    /// The wasmtime-core engine could not be constructed.
    #[error("engine construction failed: {0}")]
    EngineConstruction(String),
}

/// Instantiate a .wasm component and report the outcome.
///
/// # Errors
///
/// Returns [`RealReplayError::Parse`] when the bytes don't parse
/// and [`RealReplayError::EngineConstruction`] when the wasmtime
/// adapter can't be built. The `Rejected` InstantiateOutcome covers
/// runtime-level failures; those are not errors from this function's
/// perspective because they are the observation we are measuring.
pub fn instantiate_component(bytes: &[u8]) -> Result<InstantiateOutcome, RealReplayError> {
    let component = parse(bytes).map_err(|e| RealReplayError::Parse(format!("{e:?}")))?;
    let engine = WasmtimeCoreEngine::new()
        .map_err(|e| RealReplayError::EngineConstruction(format!("{e:?}")))?;
    let mut rt = Runtime::new(engine);
    match rt.instantiate(Arc::new(component)) {
        Ok(inst) => Ok(InstantiateOutcome::Ready {
            export_names: inst
                .export_names()
                .into_iter()
                .map(str::to_string)
                .collect(),
        }),
        Err(RuntimeError::UnsatisfiedImport { name, .. }) => Ok(InstantiateOutcome::Rejected {
            trap: "UnsatisfiedImport",
            detail: format!("missing import `{name}`"),
        }),
        Err(RuntimeError::ImportedExportMissing {
            import_name,
            export_name,
        }) => Ok(InstantiateOutcome::Rejected {
            trap: "ImportedExportMissing",
            detail: format!("import `{import_name}` missing export `{export_name}`"),
        }),
        Err(RuntimeError::TypeMismatch { .. }) => Ok(InstantiateOutcome::Rejected {
            trap: "TypeMismatch",
            detail: "declared type disagrees with supplied instance".to_string(),
        }),
        Err(RuntimeError::Unsupported(what)) => Ok(InstantiateOutcome::Rejected {
            trap: "Unsupported",
            detail: what,
        }),
        Err(other) => Ok(InstantiateOutcome::Rejected {
            trap: "Engine",
            detail: format!("{other:?}"),
        }),
    }
}
