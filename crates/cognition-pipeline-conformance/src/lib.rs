//! §64 component conformance suites.
//!
//! Any interface (e.g. `cognition:vision/nms`) SHOULD have a
//! conformance suite: a shared set of test cases that every
//! implementation of the interface (Rust CPU, OpenCV, WebGPU,
//! vendor) passes.  Two implementations passing the same suite
//! are substitutable — that's §64's promise.
//!
//! Design:
//!
//! - [`ConformanceCase<Input, Output>`] — one case: `name` +
//!   `input` + `expected` + optional per-case `tolerance`.
//! - [`Suite<Input, Output>`] — a vec of cases + suite-level
//!   metadata (interface id, version).
//! - [`Oracle<Output>`] trait — how to compare actual vs
//!   expected.  Ships two builtin implementations:
//!   [`ExactMatch`] (structural equality) and
//!   [`FloatTolerance`] (per-element float epsilon).
//! - [`run_suite`] — takes the suite + a runner closure
//!   (`Fn(&Input) -> Output`) + an oracle, returns a
//!   [`SuiteReport`] with per-case pass/fail plus aggregate
//!   stats.
//!
//! The suite is decoupled from the runner so the same cases
//! can drive many implementations — including runtime-side
//! ones that call across wasm.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

pub mod case;
pub mod oracle;
pub mod runner;

pub use case::{ConformanceCase, Suite};
pub use oracle::{ExactMatch, FloatTolerance, Oracle};
pub use runner::{run_suite, CaseResult, SuiteReport};
