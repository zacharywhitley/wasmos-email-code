//! ADR-0029 abstraction-side host wiring for the Inflect
//! component — migrated 2026-10-11 (Session 9 of the cognition
//! ADR-0029 arc) from the wasmtime-34 `wasmtime::component::
//! bindgen!` path onto `wasmos_runtime_api`'s `#[host_iface(
//! sync)]` seam.
//!
//! The migration eliminates the wasmtime-34 version drift
//! outlier called out in the arc plan: this crate was the
//! only cognition member pinned to wasmtime 34 — bumping to
//! the abstraction surface (which internally uses the
//! wasmtime-48 adapter via `SelectedSyncRuntime`) removes
//! that drift without a 14-major API migration.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeResult,
    WitRecord, WitVariant,
};

pub mod phonemizer;

use inflect_ort_kernel::{
    GenericInferenceError, GenericNamedTensor, GenericTensor, LoadedModel, TensorPayload,
};

pub const INFERENCE_IFACE: &str = "tegmentum:ai/inference@0.1.0";
pub const PHONEMIZER_IFACE: &str = "tegmentum:inflect/phonemizer@0.1.0";

// ── Mirror types for tegmentum:ai/inference ─────────────────────

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TensorData {
    Float32(Vec<f32>),
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
    Uint64(Vec<u64>),
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct NamedTensor {
    pub name: String,
    pub value: Tensor,
}

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum InferenceError {
    ModelNotFound(String),
    UnknownGraph(String),
    InvalidInput(String),
    ExecutionFailed(String),
    Unsupported(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, WitVariant)]
pub enum ExecutionProvider {
    Cpu,
    Gpu,
    Npu,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ExecutionProviderConfig {
    pub providers: Vec<ExecutionProvider>,
}

// Minimal graph-schema / model-manifest stand-ins — the stub
// returns `None` everywhere so the shapes just need `WitRecord`
// / `WitVariant` to satisfy the dispatcher.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct GraphSchema {
    pub inputs: Vec<NamedShape>,
    pub outputs: Vec<NamedShape>,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct NamedShape {
    pub name: String,
    pub shape: Vec<Option<u32>>,
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct ModelManifest {
    pub name: String,
    pub version: Option<String>,
}

/// `HostResourceType` marker for the WIT `model` resource. The
/// real `(name, LoadedModel)` pair lives in the handler's
/// side-table keyed by `rep`.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "tegmentum:ai/inference", name = "model")]
pub struct ModelHandle;

// ── Handler ────────────────────────────────────────────────────

struct Inner {
    next_rep: u32,
    /// `rep` → model-name mapping (name is a cache key — the
    /// `LoadedModel` lives in `model_cache` under the same key).
    handles: HashMap<u32, String>,
    model_cache: HashMap<String, LoadedModel>,
    model_dir: PathBuf,
}

/// Abstraction-side satisfier for `tegmentum:ai/inference`.
/// Preserves the pre-migration cache + reload semantics: load(name)
/// populates the cache; repeated loads of the same name reuse it.
pub struct InferenceHost {
    inner: Mutex<Inner>,
}

impl InferenceHost {
    pub fn new(model_dir: PathBuf) -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                handles: HashMap::new(),
                model_cache: HashMap::new(),
                model_dir,
            }),
        }
    }
}

#[host_iface(sync)]
impl InferenceHost {
    fn load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        name: String,
    ) -> RuntimeResult<Result<Resource<ModelHandle>, InferenceError>> {
        match name.as_str() {
            "inflect-nano" | "inflect-micro" => {}
            _ => {
                return Ok(Err(InferenceError::ModelNotFound(format!(
                    "unknown model '{name}'; Milestone 5 host recognizes \
                     'inflect-nano' and 'inflect-micro'"
                ))));
            }
        }

        let mut g = self.inner.lock().unwrap();
        if !g.model_cache.contains_key(&name) {
            let model = match LoadedModel::load_from_dir(&g.model_dir) {
                Ok(m) => m,
                Err(e) => {
                    return Ok(Err(InferenceError::ModelNotFound(format!(
                        "loading model '{name}' from {}: {e:#}",
                        g.model_dir.display()
                    ))));
                }
            };
            g.model_cache.insert(name.clone(), model);
        }
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.handles.insert(rep, name);
        Ok(Ok(Resource::<ModelHandle>::from_raw(rep, true)))
    }

    #[method("load-with-options")]
    fn load_with_options(
        &self,
        ctx: &mut HostCallContext<'_>,
        name: String,
        config: Option<ExecutionProviderConfig>,
    ) -> RuntimeResult<Result<Resource<ModelHandle>, InferenceError>> {
        if let Some(cfg) = config {
            if cfg
                .providers
                .iter()
                .any(|p| !matches!(p, ExecutionProvider::Cpu))
            {
                return Ok(Err(InferenceError::Unsupported(
                    "inflect-component-host: load-with-options honours cpu-only preference; \
                     non-cpu execution providers not supported"
                        .into(),
                )));
            }
        }
        self.load(ctx, name)
    }

    fn invoke(
        &self,
        _ctx: &mut HostCallContext<'_>,
        model: Resource<ModelHandle>,
        graph: String,
        inputs: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, InferenceError>> {
        let rep = model.handle();
        let mut g = self.inner.lock().unwrap();
        let name = match g.handles.get(&rep) {
            Some(n) => n.clone(),
            None => {
                return Ok(Err(InferenceError::ModelNotFound(format!(
                    "handle {rep} not registered"
                ))));
            }
        };
        let loaded = match g.model_cache.get_mut(&name) {
            Some(m) => m,
            None => {
                return Ok(Err(InferenceError::ModelNotFound(format!(
                    "handle for '{name}' has no cached session (invariant broken)"
                ))));
            }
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
        let wit_out: Vec<NamedTensor> = result
            .into_iter()
            .map(|nt| NamedTensor {
                name: nt.name,
                value: tensor_to_wit(nt.value),
            })
            .collect();
        Ok(Ok(wit_out))
    }

    #[method("[method]model.graphs")]
    fn model_graphs(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ModelHandle>,
    ) -> RuntimeResult<Vec<String>> {
        let g = self.inner.lock().unwrap();
        let name = match g.handles.get(&self_.handle()) {
            Some(n) => n,
            None => return Ok(Vec::new()),
        };
        Ok(g.model_cache.get(name).map(|m| m.graphs()).unwrap_or_default())
    }

    #[method("[method]model.input-names")]
    fn model_input_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ModelHandle>,
        graph: String,
    ) -> RuntimeResult<Vec<String>> {
        let g = self.inner.lock().unwrap();
        let name = match g.handles.get(&self_.handle()) {
            Some(n) => n,
            None => return Ok(Vec::new()),
        };
        Ok(g.model_cache
            .get(name)
            .and_then(|m| m.input_names(&graph).ok())
            .unwrap_or_default())
    }

    #[method("[method]model.metadata")]
    fn model_metadata(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ModelHandle>,
        key: String,
    ) -> RuntimeResult<Option<Vec<u8>>> {
        let g = self.inner.lock().unwrap();
        let name = match g.handles.get(&self_.handle()) {
            Some(n) => n,
            None => return Ok(None),
        };
        Ok(g.model_cache.get(name).and_then(|m| m.metadata(&key)))
    }

    #[method("[method]model.schema")]
    fn model_schema(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<ModelHandle>,
        _graph: String,
    ) -> RuntimeResult<Option<GraphSchema>> {
        Ok(None)
    }

    #[method("[method]model.manifest")]
    fn model_manifest(
        &self,
        _ctx: &mut HostCallContext<'_>,
        _self_: Resource<ModelHandle>,
    ) -> RuntimeResult<Option<ModelManifest>> {
        Ok(None)
    }

    #[method("[resource-drop]model")]
    fn model_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<ModelHandle>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().unwrap();
        g.handles.remove(&rep.handle());
        Ok(())
    }
}

// ── Phonemizer host ────────────────────────────────────────────

pub struct PhonemizerHost;

#[host_iface(sync)]
impl PhonemizerHost {
    fn phonemize(
        &self,
        _ctx: &mut HostCallContext<'_>,
        text: String,
    ) -> RuntimeResult<Result<String, String>> {
        Ok(phonemizer::phonemize(&text))
    }
}

// ── Build HostImports composition ─────────────────────────────

pub fn build_host_imports(model_dir: PathBuf) -> HostImports {
    HostImports::new()
        .register_sync(INFERENCE_IFACE, InferenceHost::new(model_dir))
        .register_sync(PHONEMIZER_IFACE, PhonemizerHost)
}

// ── Tensor conversion helpers ─────────────────────────────────

fn tensor_from_wit(t: Tensor) -> GenericTensor {
    let payload = match t.data {
        TensorData::Float32(v) => TensorPayload::Float32(v),
        TensorData::Float16(v) => TensorPayload::Float16(v),
        TensorData::Int32(v) => TensorPayload::Int32(v),
        TensorData::Int64(v) => TensorPayload::Int64(v),
        TensorData::Uint8(v) => TensorPayload::Uint8(v),
        TensorData::Int8(v) => TensorPayload::Int8(v),
        TensorData::Uint64(_) => panic!(
            "inflect-component-host: uint64 tensor input not supported by native inflect path"
        ),
    };
    GenericTensor {
        shape: t.shape,
        data: payload,
    }
}

fn tensor_to_wit(t: GenericTensor) -> Tensor {
    let data = match t.data {
        TensorPayload::Float32(v) => TensorData::Float32(v),
        TensorPayload::Float16(v) => TensorData::Float16(v),
        TensorPayload::Int32(v) => TensorData::Int32(v),
        TensorPayload::Int64(v) => TensorData::Int64(v),
        TensorPayload::Uint8(v) => TensorData::Uint8(v),
        TensorPayload::Int8(v) => TensorData::Int8(v),
    };
    Tensor { shape: t.shape, data }
}

fn generic_err_to_wit(e: GenericInferenceError) -> InferenceError {
    match e {
        GenericInferenceError::ModelNotFound(s) => InferenceError::ModelNotFound(s),
        GenericInferenceError::UnknownGraph(s) => InferenceError::UnknownGraph(s),
        GenericInferenceError::InvalidInput(s) => InferenceError::InvalidInput(s),
        GenericInferenceError::ExecutionFailed(s) => InferenceError::ExecutionFailed(s),
        GenericInferenceError::Unsupported(s) => InferenceError::Unsupported(s),
    }
}

// Suppress unused-import warnings when the test target is not compiled.
#[allow(dead_code)]
fn _retain_arc_import() -> Arc<()> {
    Arc::new(())
}
