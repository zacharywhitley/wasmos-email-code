// Wasmtime host state for `dist/decision-llama.wasm`, wired
// through wasmos-runtime rather than raw wasmtime.
//
// Structural sibling of
// `crates/trocr-composed-host/src/host/mod.rs`; the only
// diffs are:
//   * target world (`decision-composed-llama` vs
//     `trocr-composed`)
//   * Layer-1 satisfier (host:llama-runtime vs
//     host:onnx-runtime)
//   * no cancel import (the decision guest is one-shot per
//     invocation; there's no decoder loop to interrupt)

use std::path::PathBuf;

use wasmtime::component::{Linker, ResourceTable};
use wasmtime_wasi::{FsPerms, WasiCtxBuilder, WasiCtxView, WasiView};

mod bindings {
    wasmtime::component::bindgen!({
        path: "../../wit",
        world: "decision-composed-llama",
        imports: { default: trappable },
        exports: { default: async },
    });
}

pub use bindings::DecisionComposedLlama;
pub use bindings::DecisionComposedLlamaPre;
pub use bindings::exports;

/// Store-attached state.  Owns:
///
///   * `wasmos` — WasiCtx + wasmos resource tables + linker
///     backing for `add_all_to_linker`.
///   * `llama_table` — [`ResourceTable`] holding the imported
///     `host:llama-runtime/runtime.session` handles the guest
///     opens.
///   * `model_dir` — preopened at `/models` in the wasi ctx.
///     The guest reads its GGUF from
///     `${MODEL_PATH:-/models/llm/model.gguf}`.
pub struct HostState {
    pub wasmos: wasmos_runtime::HostState,
    pub llama_table: ResourceTable,
    pub model_dir: PathBuf,
}

impl HostState {
    pub fn new_composed(model_dir: PathBuf) -> Self {
        let mut builder = WasiCtxBuilder::new();
        builder.inherit_stdio().inherit_env();
        builder
            .preopened_dir(&model_dir, "/models", FsPerms::ReadOnly)
            .expect("preopen decision-guest model dir");
        let wasi_ctx = builder.build();

        let wasmos = wasmos_runtime::HostState::with_wasi(wasi_ctx);

        Self {
            wasmos,
            llama_table: ResourceTable::new(),
            model_dir,
        }
    }
}

impl WasiView for HostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        self.wasmos.ctx()
    }
}

/// Wire wasmos's full linker surface + wasi:preview2 async +
/// `host:llama-runtime` into `linker`.  Same one-primitive
/// shape the trocr / whisper composed hosts use for ORT.
pub fn add_to_linker_composed(
    linker: &mut Linker<HostState>,
) -> anyhow::Result<()> {
    wasmos_runtime::add_all_to_linker(linker, |s: &mut HostState| &mut s.wasmos)
        .map_err(anyhow::Error::from)?;
    wasmtime_wasi::p2::add_to_linker_async::<HostState>(linker)
        .map_err(anyhow::Error::from)?;
    cognition_llama_runtime_host::add_llama_runtime_to_linker(linker, |s| &mut s.llama_table)
        .map_err(anyhow::Error::from)?;
    Ok(())
}
