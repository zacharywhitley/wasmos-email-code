//! FC-0032 Phase 4b — Z3-wasm [`Solver`] adapter.
//!
//! # Layering
//!
//! ```text
//!  security-model-verifier::Solver trait
//!             │
//!             ▼
//!  Z3Solver (this crate)
//!             │
//!             ├──── encode ────▶ SMT-LIB2 script
//!             │                        │
//!             │                        ▼
//!             ├──── Z3Runner ────▶ z3-cli wasm (via wasmos-runtime-api)
//!             │                        │
//!             │                        ▼
//!             ├──── decode ────▶ SolverResult + Counterexample
//!             │
//!             ▼
//!         solver output
//! ```
//!
//! The [`Z3Runner`] trait is a narrow "give me an SMT script,
//! give me back the solver's stdout" seam so the crate is
//! testable without a live wasmtime + z3 build. Three impls:
//!
//! - [`WasmosZ3Runner`] (feature = `"wasmos-runtime"`, on by
//!   default) — loads `z3-cli.component.wasm` via
//!   `wasmos_runtime_api::Runtime`, feeds the script through a
//!   preopened temp dir, captures stdout. This is the FC-0032
//!   §60 canonical wiring.
//! - [`SubprocessZ3Runner`] — spawns a native `z3` binary if
//!   present on PATH. Useful for local dev + CI without pulling
//!   in the wasm runtime.
//! - [`MockZ3Runner`] — returns a caller-supplied fixed script;
//!   used by every test in this crate.

#![deny(missing_docs)]

pub mod decoder;
pub mod encoder;
pub mod runner;
pub mod solver;

pub use decoder::{decode_output, DecodeError};
pub use encoder::{encode_solver_input, encode_with_mode, EncodeError, EncodingMode};
pub use runner::{MockZ3Runner, RunnerError, SubprocessZ3Runner, Z3Runner};
pub use solver::Z3Solver;

#[cfg(feature = "wasmos-runtime")]
pub mod wasmos_runner;

#[cfg(feature = "wasmos-runtime")]
pub use wasmos_runner::{WasmosZ3Runner, WasmosZ3Config};

#[cfg(feature = "wasmos-runtime")]
pub mod composite;

#[cfg(feature = "wasmos-runtime")]
pub use composite::{check_via_z3, composite_check_with_z3, DEFAULT_Z3_TIMEOUT};
