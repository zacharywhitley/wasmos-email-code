//! `inflect-tvm-kernel` — the native TVM session-cache + tensor-conversion
//! kernel paralleling [`inflect-ort-kernel`], per Milestone 9's alternative
//! inference-provider gate.
//!
//! ## Purpose
//!
//! Same shape as `inflect-ort-kernel`: one bundle per model
//! (`{ encoder.so, decoder.so, config.json }`), a name-keyed
//! `SessionCache`, and an `invoke` entry point. The API surface
//! ([`LoadedModel`], [`SessionCache`], [`GenericTensor`],
//! [`GenericInferenceError`], [`invoke`]) matches
//! `inflect-ort-kernel` type-for-type so the wasmos embedder can flip
//! providers via Cargo feature and see the same seam.
//!
//! ## Status
//!
//! - **Compilation pipeline**: `scripts/tvm_compile.py` compiles ONNX
//!   through TVM's Relax ONNX frontend + LLVM backend, exporting one
//!   `.so` per graph. The encoder is unblocked via an ONNX-side rewrite
//!   (`scripts/patch_encoder.py`) applied before Relax sees the graph
//!   — see the 2026-07-28 update in `docs/milestone-9-completion.md`.
//! - **Runtime**: [`invoke`] calls the Relax VM's `main` directly through
//!   `libtvm_ffi`'s C ABI (bindgen against `tvm/ffi/c_api.h`, symbols
//!   resolved at runtime via `libloading`). No subprocess. The
//!   `INFLECT_TVM_FORCE_SUBPROCESS=1` env var still routes through the
//!   Python bridge — kept as a diagnostic escape hatch while the FFI
//!   path stabilizes.
//!
//! ## Structural invariant
//!
//! `inflect-ort-kernel` and `inflect-tvm-kernel` MUST expose identical
//! public types and functions along the [`LoadedModel`] / [`invoke`]
//! seam. That's what makes the embedder-side Cargo feature toggle a
//! one-line edit rather than a code fork. Every item in the ORT
//! kernel's `pub use` line has a matching item here.
//!
//! ## `host:tvm-runtime` addition
//!
//! Additive alongside the parallel-shape [`LoadedModel`] surface:
//! [`HostSession`] (in [`session`]) is the low-level bytes-in /
//! positional-run substrate the `host:tvm-runtime` embedder impl links
//! against. Narrower than `LoadedModel` — no bundle assembly, no sidecar
//! reads, no shape reconciliation — and there is no ORT equivalent
//! (that surface goes through `wasmtime::component::bindgen!` against
//! the `ort` crate directly in the composed-plug host, not through the
//! kernel). See `docs/host-tvm-runtime-plan.md` §3.

pub mod cache;
pub mod session;
pub mod tvm;
mod tvm_ffi_sys;

pub use cache::{ModelHandle, SessionCache};
pub use session::HostSession;
pub use tvm::{
    invoke, GenericInferenceError, GenericNamedTensor, GenericTensor, LoadedModel, TensorPayload,
};
