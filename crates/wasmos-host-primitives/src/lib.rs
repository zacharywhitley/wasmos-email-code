//! ADR-0029 abstraction-side satisfiers for the ADR-0004 Layer-1
//! primitives `host:onnx-runtime/runtime@0.1.0` and
//! `host:tvm-runtime/runtime@0.1.0`.
//!
//! ## Design
//!
//! Consumers on the wasmos-runtime abstraction pipeline (the four
//! `*-wasmos-linked` embedders: `detect-`, `embed-`, `embed-e5-`,
//! `inflect-`) install these handlers via
//! `wasmos_runtime_api::HostImports::register_sync` — no wasmtime
//! linker involved on the consumer side. Consumers that own their
//! own wasmtime pipeline (e.g. `wasi-nn-native-host`,
//! `tvm-tiered-native-host`) bridge the same handler onto their
//! linker via
//! `wasmos_runtime_wasmtime_v48::sync_bridge_resource::install_host_call`
//! — the ADR-0029 escape-hatch bridge documented in ADR-0029 Phase
//! 6.2.h. The handlers themselves are wasmtime-agnostic.
//!
//! ## History
//!
//! This crate previously shipped a wasmtime 47 bindgen path
//! alongside the abstraction handlers, plus an `abstraction::`
//! submodule layer around the two handler modules. Both were
//! retired in Arc B: the wasmtime path went away with its last
//! three consumers, and the `abstraction::` nesting was flattened
//! once the handler modules became the crate's only export surface.
//!
//! ## Sibling crates
//!
//! - [`wasmos-host-primitives-w48`] — wasmtime 48 bindgen path
//!   (kept). Same WIT surface, different plumbing.
//!
//! The wasmtime 34 sibling (`wasmos-host-primitives-w34`) and its
//! sole consumer (`inflect-component-wasmos-host` on the M5 pin) were
//! retired in the Q3 dep-discipline revisit alongside the three other
//! `-wasmos-host` embedders; the abstraction handlers above are now
//! the single non-w48 satisfier surface in this workspace.

pub mod onnx;
pub mod tvm;
