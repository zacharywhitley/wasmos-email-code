// ADR-0029 abstraction-side host wiring for
// `dist/decision-llama.wasm` — migrated 2026-10-11 as Session 10
// of the cognition ADR-0029 §9 minimum-viable close.
//
// Pre-migration this crate owned a `wasmtime::component::Linker<
// HostState>` + `WasiCtxBuilder` + the `cognition_llama_runtime_host::
// LlamaRuntimeHost` bridge-installed on the raw wasmtime linker (per
// Slice 2A). The migration swaps that stack for a
// `SelectedSyncRuntime` + `ExecutionContext::new().with_wasi(
// WasiEnvironment).with_host_imports(HostImports)` composition; the
// llama-runtime handler installs on the HostImports via
// `install_on` (its ADR-0029 abstraction-side wire) rather than the
// `sync_bridge_resource::install_host_call` bridge.

use std::path::PathBuf;

use wasmos_runtime_api::wasi::{Preopen, WasiEnvironment};
use wasmos_runtime_api::HostImports;

/// Build the `HostImports` the decision guest needs:
///   * `host:llama-runtime/runtime@0.1.0` via the Slice-2A
///     `LlamaRuntimeHost` abstraction handler.
pub fn build_host_imports() -> HostImports {
    let handler = cognition_llama_runtime_host::LlamaRuntimeHost::new();
    handler.install_on(HostImports::new())
}

/// Build the `WasiEnvironment` the decision guest needs:
///   * Preopen `model_dir` at `/models` (read-only); the guest reads
///     its GGUF from `${MODEL_PATH:-/models/llm/model.gguf}`.
///   * Inherit stdio + env for diagnostics.
pub fn build_wasi(model_dir: PathBuf) -> WasiEnvironment {
    WasiEnvironment::default()
        .with_preopen(Preopen::read_only(model_dir, "/models"))
        .inherit_stdin()
        .inherit_stdout()
        .inherit_stderr()
        .inherit_env()
}
