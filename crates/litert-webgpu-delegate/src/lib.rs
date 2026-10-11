//! Path B — LiteRT WebGPU delegate.
//!
//! Composes the Path E codegen (`litert-wgsl-codegen`) into a
//! per-subgraph compiled-kernel set + a `TfLiteDelegate`
//! wrapper that LiteRT registers at inference time.
//!
//! # Layout
//!
//! Two artifacts:
//! - **Rust side** (this crate) — takes a subgraph's op
//!   descriptions + tensor layouts, calls
//!   `litert_wgsl_codegen::compile_kernel` per op, packages
//!   the resulting WGSL modules into a [`CompiledSubgraph`].
//! - **C++ side** (`csrc/webgpu_delegate.{h,cc}`) — the actual
//!   `TfLiteDelegate` implementation that Google's LiteRT
//!   tree consumes.  Written as a self-contained pair ready
//!   to drop into `tflite/delegates/gpu/webgpu/`.
//!
//! # Ownership boundary
//!
//! The `TfLiteDelegate` shape is Google's; we can't ship it
//! upstream directly.  What this crate provides is:
//!
//! 1. A reference C++ implementation of the delegate that
//!    compiles against LiteRT's public delegate ABI.
//! 2. Rust helpers callable from that C++ (via `extern "C"`
//!    entry points) that drive `litert-wgsl-codegen`.
//!
//! Downstream: a LiteRT fork drops `csrc/*` into
//! `tflite/delegates/gpu/webgpu/`, adds `linked =
//! "litert_webgpu_delegate_rs"` to the BUILD file, and gets a
//! working WebGPU delegate.  Upstream: same three files
//! become the upstream contribution once Google reviews.
//!
//! # Scope of this slice
//!
//! Landed:
//! - [`OpKernel`] descriptor — one op's DSL source + args +
//!   dispatch shape.
//! - [`CompiledSubgraph`] — a compiled set of WGSL modules
//!   with binding layouts + dispatch dimensions.
//! - [`compile_subgraph`] — the entry point the C++ side
//!   calls per subgraph.
//! - `extern "C"` FFI shims for the compile + free calls.
//! - **E.5 first landing (C++ side):** op-support filter + a
//!   per-op DSL bank + `ReplaceNodeSubsetsWithDelegateKernels`
//!   wiring in the delegate's Prepare hook + a
//!   `TfLiteRegistration` for the delegate kernel + a
//!   node-level Prepare that drives the Rust FFI to compile
//!   WGSL per claimed op. Elementwise family only
//!   (ADD/MUL/SUB/RELU/RELU6/LOGISTIC); conv/pool grows in
//!   E.6 once dispatch is wired.
//!
//! Deferred (E.6 sweep):
//! - Actual WebGPU compute-pass dispatch. The kernel Prepare
//!   returns the compiled WGSL strings on the kernel state;
//!   kernel Invoke still returns kTfLiteError because there
//!   is no wgpu device wired yet. The dispatch layer needs
//!   the LiteRT tree AND a WebGPU implementation (dawn +
//!   emscripten or native wgpu) to actually run.
//! - Real subgraph-lowering from LiteRT's `GPUOperation`
//!   type into `OpKernel`.  Today the caller constructs
//!   `OpKernel` directly; the C++ side ships a translation
//!   layer once we have the LiteRT tree to build against.

pub mod compiled;
pub mod ffi;
#[cfg(all(target_os = "macos", feature = "mps-probe"))]
pub mod mps;
pub mod trace;
/// Roadmap §3 Phase B.1 — WebGPU device / pipeline / buffer /
/// dispatch bridge for the E.6 kernel Invoke path.  Currently
/// stubbed (every call returns null / no-op); Phase B.2 wires
/// the real `wgpu` crate.  See
/// `crates/litert-webgpu-delegate/csrc/DISPATCH-DESIGN.md`
/// §10a for the design.
pub mod wgpu_bridge;

pub use compiled::{compile_subgraph, CompiledSubgraph, CompiledOp, DelegateError, OpKernel};
