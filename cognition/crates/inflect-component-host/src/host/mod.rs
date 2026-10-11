// Bridges the wasmtime component to the native ORT kernel + phonemizer
// host code. The wasmtime `bindgen!` macro is invoked here so all
// generated types stay in one place.
//
// ORT kernel comes from the standalone `inflect-ort-kernel` crate —
// one copy of the M5 session-cache + tensor-conversion logic shared
// with the M7.5 wasmos embedder. Extracted from
// inference-provider-ort's `src/kernel/` in the Milestone 7 follow-up.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::Context;
use wasmtime::component::{Linker, Resource, ResourceTable};
use wasmtime_wasi::p2::{IoView, WasiCtx, WasiCtxBuilder, WasiView};

pub mod phonemizer;

use inflect_ort_kernel::{
    GenericInferenceError, GenericNamedTensor, GenericTensor, LoadedModel, TensorPayload,
};

// bindgen! processes the on-disk WIT tree and generates:
//   - `Inflect` — the world type with `instantiate()` and export accessors
//   - `InflectPre` — pre-instantiated form
//   - `tegmentum::inflect::phonemizer::Host` — trait for the phonemizer
//     import (renamed from `internal::inflect::phonemizer` in M7 for
//     WasmOS compatibility; see docs/milestone-7-plan.md §3.2)
//   - `tegmentum::ai::inference::{Host, HostModel}` — traits for the
//     generic inference seam introduced in Milestone 5. The resource
//     handle is backed by `ModelHandle` (a cache key), not a `LoadedModel`
//     directly, so dropping a resource on the guest side doesn't force
//     the provider to unload its session.
wasmtime::component::bindgen!({
    path: "../../wit",
    world: "inflect",
    with: {
        "tegmentum:ai/inference/model": crate::host::ModelHandle,
    },
    trappable_imports: true,
});

/// Guest-facing model handle. The heavyweight `LoadedModel` (encoder +
/// decoder sessions + config bytes) lives in `HostState::model_cache`;
/// the handle only remembers which cache key it points at. Dropping the
/// resource (via `HostModel::drop`) removes the handle but leaves the
/// cached model in place so the next `load(name)` returns instantly.
pub struct ModelHandle {
    pub name: String,
}

/// Store-attached state. Holds:
///   - `wasi` — WASI context so any WASI imports the component pulls in
///     transitively resolve (only stdio/env at present).
///   - `table` — resource table backing `ModelHandle` handles.
///   - `model_dir` — directory the host loads ONNX files from. All
///     `load(name)` calls for Milestone 5 resolve to this directory;
///     the CLI decides which model is under it. Milestone 7's artifact
///     service replaces this with real name-to-bytes resolution.
///   - `model_cache` — session cache keyed by the name passed to
///     `load(name)`. Loading a new name populates it; loading the same
///     name again reuses the entry. This is the meaningful behavioral
///     change vs. Milestone 4, which reloaded per synthesize() call
///     (~0.05s per load — see docs/milestone-4-completion.md §5).
pub struct HostState {
    pub wasi: WasiCtx,
    pub table: ResourceTable,
    pub model_dir: PathBuf,
    pub model_cache: HashMap<String, LoadedModel>,
}

impl HostState {
    pub fn new(model_dir: PathBuf) -> Self {
        let wasi = WasiCtxBuilder::new().inherit_stdio().inherit_env().build();
        Self {
            wasi,
            table: ResourceTable::new(),
            model_dir,
            model_cache: HashMap::new(),
        }
    }
}

impl IoView for HostState {
    fn table(&mut self) -> &mut ResourceTable {
        &mut self.table
    }
}
impl WasiView for HostState {
    fn ctx(&mut self) -> &mut WasiCtx {
        &mut self.wasi
    }
}

// ── inference implementation (Milestone 5) ────────────────────────────

use tegmentum::ai::inference as inf;

/// Convert an owned wit-bindgen `Tensor` into the ORT-friendly
/// [`GenericTensor`] shape. Mirrors the WIT tensor-data variant one-to-one.
fn tensor_from_wit(t: inf::Tensor) -> GenericTensor {
    let payload = match t.data {
        inf::TensorData::Float32(v) => TensorPayload::Float32(v),
        inf::TensorData::Float16(v) => TensorPayload::Float16(v),
        inf::TensorData::Int32(v) => TensorPayload::Int32(v),
        inf::TensorData::Int64(v) => TensorPayload::Int64(v),
        inf::TensorData::Uint8(v) => TensorPayload::Uint8(v),
        inf::TensorData::Int8(v) => TensorPayload::Int8(v),
        inf::TensorData::Uint64(_) => panic!(
            "inflect-component-host: uint64 tensor input not supported by native inflect path"
        ),
    };
    GenericTensor {
        shape: t.shape,
        data: payload,
    }
}

/// Reverse of [`tensor_from_wit`]: pack a [`GenericTensor`] back for
/// return across the WIT boundary.
fn tensor_to_wit(t: GenericTensor) -> inf::Tensor {
    let data = match t.data {
        TensorPayload::Float32(v) => inf::TensorData::Float32(v),
        TensorPayload::Float16(v) => inf::TensorData::Float16(v),
        TensorPayload::Int32(v) => inf::TensorData::Int32(v),
        TensorPayload::Int64(v) => inf::TensorData::Int64(v),
        TensorPayload::Uint8(v) => inf::TensorData::Uint8(v),
        TensorPayload::Int8(v) => inf::TensorData::Int8(v),
    };
    inf::Tensor {
        shape: t.shape,
        data,
    }
}

fn generic_err_to_wit(e: GenericInferenceError) -> inf::InferenceError {
    match e {
        GenericInferenceError::ModelNotFound(s) => inf::InferenceError::ModelNotFound(s),
        GenericInferenceError::UnknownGraph(s) => inf::InferenceError::UnknownGraph(s),
        GenericInferenceError::InvalidInput(s) => inf::InferenceError::InvalidInput(s),
        GenericInferenceError::ExecutionFailed(s) => inf::InferenceError::ExecutionFailed(s),
        GenericInferenceError::Unsupported(s) => inf::InferenceError::Unsupported(s),
    }
}

impl inf::Host for HostState {
    fn load(
        &mut self,
        name: String,
    ) -> wasmtime::Result<Result<Resource<ModelHandle>, inf::InferenceError>> {
        // Milestone 5 accepts either "inflect-nano" or "inflect-micro" as
        // a placeholder mapping; whichever the caller asks for, we serve
        // out of --model-dir. Milestone 7's artifact service replaces
        // this with real name-to-bytes resolution. Any other name errors
        // out so a misconfigured caller surfaces loudly rather than
        // silently synthesizing with the wrong model.
        match name.as_str() {
            "inflect-nano" | "inflect-micro" => {}
            _ => {
                return Ok(Err(inf::InferenceError::ModelNotFound(format!(
                    "unknown model '{name}'; Milestone 5 host recognizes \
                     'inflect-nano' and 'inflect-micro'"
                ))));
            }
        }

        if !self.model_cache.contains_key(&name) {
            let model = match LoadedModel::load_from_dir(&self.model_dir) {
                Ok(m) => m,
                Err(e) => {
                    return Ok(Err(inf::InferenceError::ModelNotFound(format!(
                        "loading model '{name}' from {}: {e:#}",
                        self.model_dir.display()
                    ))));
                }
            };
            self.model_cache.insert(name.clone(), model);
        }

        let handle = ModelHandle { name };
        let res = self
            .table
            .push(handle)
            .context("resource table push")?;
        Ok(Ok(res))
    }

    fn load_with_options(
        &mut self,
        name: String,
        config: Option<inf::ExecutionProviderConfig>,
    ) -> wasmtime::Result<Result<Resource<ModelHandle>, inf::InferenceError>> {
        // Slice C.2 addition to `tegmentum:ai/inference`.  The
        // Inflect host is a Milestone-5 stub that only knows how
        // to serve `inflect-nano` / `inflect-micro` from
        // `--model-dir`; it has no real EP selection.  Honour
        // `None` and the CPU-only config, refuse everything else
        // per the WIT contract's `unsupported` clause.
        if let Some(cfg) = config {
            let non_cpu_requested = cfg
                .providers
                .iter()
                .any(|p| !matches!(p, inf::ExecutionProvider::Cpu));
            if non_cpu_requested {
                return Ok(Err(inf::InferenceError::Unsupported(
                    "inflect-component-host: load-with-options honours cpu-only preference; \
                     non-cpu execution providers not supported"
                        .into(),
                )));
            }
        }
        self.load(name)
    }

    fn invoke(
        &mut self,
        model: Resource<ModelHandle>,
        graph: String,
        inputs: Vec<inf::NamedTensor>,
    ) -> wasmtime::Result<Result<Vec<inf::NamedTensor>, inf::InferenceError>> {
        let name = self.table.get(&model)?.name.clone();
        let Some(loaded) = self.model_cache.get_mut(&name) else {
            return Ok(Err(inf::InferenceError::ModelNotFound(format!(
                "handle for '{name}' has no cached session (invariant broken)"
            ))));
        };

        let generic_inputs: Vec<GenericNamedTensor> = inputs
            .into_iter()
            .map(|nt| GenericNamedTensor {
                name: nt.name,
                value: tensor_from_wit(nt.value),
            })
            .collect();

        let result = match inflect_ort_kernel::invoke(loaded, &graph, generic_inputs) {
            Ok(v) => v,
            Err(e) => return Ok(Err(generic_err_to_wit(e))),
        };

        let wit_out: Vec<inf::NamedTensor> = result
            .into_iter()
            .map(|nt| inf::NamedTensor {
                name: nt.name,
                value: tensor_to_wit(nt.value),
            })
            .collect();
        Ok(Ok(wit_out))
    }
}

impl inf::HostModel for HostState {
    fn graphs(
        &mut self,
        self_: Resource<ModelHandle>,
    ) -> wasmtime::Result<Vec<String>> {
        let name = self.table.get(&self_)?.name.clone();
        let Some(m) = self.model_cache.get(&name) else {
            // Should be unreachable: the handle exists so we loaded it.
            return Ok(Vec::new());
        };
        Ok(m.graphs())
    }

    fn input_names(
        &mut self,
        self_: Resource<ModelHandle>,
        graph: String,
    ) -> wasmtime::Result<Vec<String>> {
        let name = self.table.get(&self_)?.name.clone();
        let Some(m) = self.model_cache.get(&name) else {
            return Ok(Vec::new());
        };
        // Errors in input_names collapse to an empty list at the WIT
        // level — the interface has no fallible signature for it. A
        // caller asking about an unknown graph gets back [], which
        // then fails the invariant check inside invoke() with a proper
        // error. Not worst-case ergonomic, but the interface trade-off
        // is called out in the plan doc.
        Ok(m.input_names(&graph).unwrap_or_default())
    }

    fn metadata(
        &mut self,
        self_: Resource<ModelHandle>,
        key: String,
    ) -> wasmtime::Result<Option<Vec<u8>>> {
        let name = self.table.get(&self_)?.name.clone();
        let Some(m) = self.model_cache.get(&name) else {
            return Ok(None);
        };
        Ok(m.metadata(&key))
    }

    /// Native test-harness host — no manifest reader. See
    /// docs/model-manifest-schema.md.
    fn schema(
        &mut self,
        _self_: Resource<ModelHandle>,
        _graph: String,
    ) -> wasmtime::Result<Option<inf::GraphSchema>> {
        Ok(None)
    }

    fn manifest(
        &mut self,
        _self_: Resource<ModelHandle>,
    ) -> wasmtime::Result<Option<inf::ModelManifest>> {
        Ok(None)
    }

    fn drop(&mut self, rep: Resource<ModelHandle>) -> wasmtime::Result<()> {
        // Guest-side drop only frees the handle. The `LoadedModel` in
        // `model_cache` stays warm for the next `load(name)` — see the
        // note on `HostState` for the caching rationale.
        self.table.delete(rep)?;
        Ok(())
    }
}

// ── phonemizer implementation ──────────────────────────────────────────

use tegmentum::inflect::phonemizer as ph;

impl ph::Host for HostState {
    fn phonemize(&mut self, text: String) -> wasmtime::Result<Result<String, String>> {
        Ok(phonemizer::phonemize(&text))
    }
}

/// Wires all import implementations into `linker`. Also plugs in WASI in
/// case the component pulls stdout / clock imports transitively (regex +
/// serde_json in the component crate do not, today, but it's cheap to
/// have the imports linked so a future dep can't surprise us).
pub fn add_to_linker(linker: &mut Linker<HostState>) -> wasmtime::Result<()> {
    wasmtime_wasi::p2::add_to_linker_sync(linker)?;
    Inflect::add_to_linker::<_, wasmtime::component::HasSelf<_>>(linker, |s| s)?;
    Ok(())
}
