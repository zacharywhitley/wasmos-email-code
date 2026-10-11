//! `inflect-ort-kernel` — the native ORT session-cache + tensor-conversion
//! kernel shared by every consumer that wraps ONNX Runtime for Inflect.
//!
//! Extracted in the Milestone 7 follow-up from
//! `crates/inference-provider-ort/src/kernel/` (M7.2), which itself
//! preserved verbatim the logic first written in
//! `crates/inflect-component-host/src/host/onnx.rs` (M5). The three
//! copies converged here; consumers today are:
//!
//!   - `crates/inflect-component-host/`         — M5 wasmtime host.
//!   - `crates/inference-provider-ort/`         — native rlib tests
//!     (the wasm cdylib body is a stub; see that crate's `src/lib.rs`).
//!
//! The M7.5 `crates/inflect-component-wasmos-host/` was a third
//! consumer historically; it was retired in the Q3 dep-discipline
//! revisit.
//!
//! Native-only, no wasm gate: `ort` links against the C++ ONNX Runtime
//! and has no `wasm32-wasip1` build. A wasm build of this crate fails
//! at link time, which is intentional.
//!
//! ## Surface
//!
//! - [`LoadedModel`] — one bundle: `{ encoder.onnx, decoder.onnx,
//!   config.json }`. `load_from_dir` reads the three; `metadata`,
//!   `graphs`, `input_names` serve the resource-side WIT methods.
//! - [`SessionCache`] — name-keyed cache of `LoadedModel`s. Loading a
//!   name twice reuses the entry; dropping a `ModelHandle` does not
//!   evict.
//! - [`ModelHandle`] — lightweight cache key stored in the wasmtime
//!   resource table on each embedder.
//! - [`GenericTensor`] / [`GenericNamedTensor`] / [`TensorPayload`] —
//!   plain-Rust mirror of the WIT `tensor-data` variant, kept generic
//!   so the ORT-facing code doesn't reference generated bindings.
//! - [`GenericInferenceError`] — plain-Rust mirror of WIT
//!   `inference-error`; each embedder maps it to its own generated type.
//! - [`invoke`] — run one graph on a loaded model.

pub mod cache;
pub mod onnx;

pub use cache::{ModelHandle, SessionCache};
pub use onnx::{
    invoke, GenericInferenceError, GenericNamedTensor, GenericTensor, LoadedModel, TensorPayload,
};
