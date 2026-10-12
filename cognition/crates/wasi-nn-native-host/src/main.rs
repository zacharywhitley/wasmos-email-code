//! `executorch-native-host` — wasmtime binary that runs the composed
//! `wasi-nn-executorch-mobilenet-smoke` artifact against a native
//! ExecuTorch install.
//!
//! ## What it does
//!
//! 1. Parses CLI args: composed wasm path, `.pte` model path, input
//!    fixture path, optional `--dir HOST[:GUEST]` preopens, optional
//!    `--delegate=cpu|gpu` hint (mapped to `WASI_NN_EXECUTORCH_SMOKE_TARGET`).
//!
//! 2. Sets up a wasmtime 47 Engine + Linker parametrised over a small
//!    [`HostState`] struct that owns:
//!
//!    * a [`wasmtime_wasi::WasiCtx`] (populated with the model /
//!      input paths as argv, inheriting stdio/env, plus any explicit
//!      `--dir` preopens),
//!    * a [`wasmtime::component::ResourceTable`] shared between the
//!      WASI resources and the [`ExecutorchSession`] resources the
//!      executorch primitive lives in.
//!
//! 3. Wires WASI via `wasmtime_wasi::p2::add_to_linker_sync` and the
//!    [`host:executorch-runtime@0.1.0`] primitive via
//!    `ExecutorchRuntimeHost` bridged onto the raw-wasmtime linker
//!    through `wasmos_runtime_select::sync_bridge_resource::
//!    install_host_call` — both onto the same linker. The composed
//!    artifact's remaining imports (see
//!    `wac plug` output of `compose-wasi-nn-executorch-cpu.sh`) are
//!    then all satisfied.
//!
//! 4. Instantiates the artifact as a `wasi:cli/command` and calls
//!    `wasi:cli/run.run()`, which drives the smoke consumer's
//!    inference path end-to-end.
//!
//! 5. Emits a single `RUN:` line summarising wall-clock + inference
//!    numbers pulled from the smoke's stdout (`INFERENCE_MS=`,
//!    `SAMPLES=`, `ARGMAX=`, `ARGMAX_VALUE=`, `NOTE=`). The bench
//!    harness at `scripts/bench-wasi-nn-executorch-adopt.sh` runs
//!    this binary N times and aggregates `RUN:` lines into the shared
//!    `BENCH:` shape (byte-comparable to the ORT / TVM lanes).
//!
//! ## Positioning
//!
//! Third sibling to browser-wit's `browser-webgpu-host` (the wasi:nn
//! ORT adopt lane's wasmtime host) and to cognition's future
//! `wasi-nn-tvm-native-host`. Structurally simpler than
//! browser-webgpu-host because ExecuTorch's WebGPU touchpoint is
//! deferred (v0.2 uses ExecuTorch's native XNNPACK / CoreML backends
//! rather than routing through wgpu / browser:webgpu).
//!
//! [`host:executorch-runtime@0.1.0`]: https://github.com/tegmentum/cognition/blob/main/wit/deps/host-executorch-runtime/executorch-runtime.wit
//! [`ExecutorchSession`]: executorch_runtime_native_w48::ExecutorchSession

// Native-only binary. The whole implementation is gated so a
// workspace-wide `cargo build --target wasm32-wasip1 --workspace`
// still succeeds (this crate becomes an empty binary target on wasm,
// same shape as executorch-runtime-native / executorch-bench-native).

#[cfg(not(target_family = "wasm"))]
mod native;

// Same module the lib crate exposes at `wasi_nn_native_host::
// model_store_stub`. Re-declared here so `native.rs` — which is
// included by BOTH the lib crate and this bin — can reach
// `crate::model_store_stub` in either compilation context. See
// `model_store_stub.rs` docstring for the interface satisfier
// design.
#[cfg(not(target_family = "wasm"))]
mod model_store_stub;

#[cfg(not(target_family = "wasm"))]
fn main() -> anyhow::Result<()> {
    native::main()
}

#[cfg(target_family = "wasm")]
fn main() {
    // Empty entry point for the wasm target — this binary is
    // native-only. See crate-level docs.
}
