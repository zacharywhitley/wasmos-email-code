//! Wasmos-native satisfier for `host:onnx-runtime/runtime@0.1.0`.
//!
//! Piper-on-Girder Phase 1 slice.  See `docs/spec/piper-on-girder.md`.
//! Sibling to `crates/wasmos-host-primitives-w48/src/onnx.rs` (the
//! wasmtime-bindgen-style satisfier the composed-lane host uses) —
//! same `ort::Session` backing, different dispatch abstraction so
//! this one plugs into Girder's `Runtime::add_host_imports(...)`
//! flow.
//!
//! Public surface: [`ort_host_imports`] returns a
//! [`wasmos_runtime_api::HostImports`] with
//! `host:onnx-runtime/runtime@0.1.0` registered.  Downstream:
//!
//! ```ignore
//! let rt = girder_runtime::Runtime::new()?;
//! rt.add_host_imports(cognition_ort_wasmos_satisfier::ort_host_imports());
//! // ... spawn actor that imports host:onnx-runtime/runtime@0.1.0 ...
//! ```
//!
//! Scope for the pilot: `session::load`, `session::input-names`,
//! `session::output-names`, `session::run`, and `[resource-drop]session`.
//! Element types match the composed-lane satisfier: `float32` and
//! `int64` supported both directions; the other four variants are
//! declared in the WIT but return `runtime-error::unsupported` (same
//! semantics as the composed satisfier).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use wasmos_runtime_api::{
    host_iface, HostCall, HostCallContext, HostImports, HostResourceType, Resource,
    RuntimeResult, WitRecord, WitVariant,
};

use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, DynValueTypeMarker, Tensor as OrtTensor, Value as OrtValue};

// ── WIT type mirrors ────────────────────────────────────────────────────
//
// Kept structurally identical to the WIT in
// `wit-packages/host-onnx-runtime/wit/onnx-runtime.wit`.
// `#[wit_case(...)]` overrides the auto-kebab so the enum variants
// serialise as `float32`, not `float-32`.

/// Mirror of `host:onnx-runtime/runtime.tensor-data`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TensorData {
    #[wit_case("float32")]
    Float32(Vec<f32>),
    #[wit_case("float16")]
    Float16(Vec<u16>),
    #[wit_case("int32")]
    Int32(Vec<i32>),
    #[wit_case("int64")]
    Int64(Vec<i64>),
    #[wit_case("uint8")]
    Uint8(Vec<u8>),
    #[wit_case("int8")]
    Int8(Vec<i8>),
}

/// Mirror of `host:onnx-runtime/runtime.tensor`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

/// Mirror of `host:onnx-runtime/runtime.named-tensor`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct NamedTensor {
    pub name: String,
    pub value: Tensor,
}

/// Mirror of `host:onnx-runtime/runtime.runtime-error`.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum RuntimeError {
    #[wit_case("invalid-model")]
    InvalidModel(String),
    #[wit_case("invalid-input")]
    InvalidInput(String),
    #[wit_case("execution-failed")]
    ExecutionFailed(String),
    #[wit_case("unsupported")]
    Unsupported(String),
    #[wit_case("internal-error")]
    InternalError(String),
}

/// Marker type for the `session` resource.  Rep is the raw handle
/// into the backend's `sessions` map.
#[derive(HostResourceType)]
#[wit_resource(interface = "host:onnx-runtime/runtime@0.1.0", name = "session")]
pub struct SessionResource;

/// Marker type for the `tensor-handle` resource — host-cached input
/// the guest holds a handle to.  See the WIT for the framework
/// §46/§66 zero-copy pattern.  Rep is the key into
/// `OrtBackend.tensors`.
#[derive(HostResourceType)]
#[wit_resource(interface = "host:onnx-runtime/runtime@0.1.0", name = "tensor-handle")]
pub struct TensorResource;

// ── backend ─────────────────────────────────────────────────────────────

/// Shared session table + counter.  Cloned handles share the same
/// underlying map, so downstream can hold one `OrtBackend` and hand
/// clones to each `HostImports` registration if needed.
///
/// The value type is `Arc<Mutex<Session>>` (not `Session`) so
/// per-session locking works across concurrent turns from different
/// actors — `session::run` only takes the ENTRY's lock, not the
/// whole map's.  Two actors under one runtime with distinct
/// `graph::load` calls get distinct `Arc<Mutex<Session>>` entries
/// and their `run()` calls execute in parallel (ORT's C API is
/// itself thread-safe across Session instances).  Without this
/// split, the map-level lock would serialise every `run()` across
/// every actor — the wasi-nn warmup pool pilot measured this and
/// saw sequential wall-clock in the multi-model bench.
#[derive(Clone, Default)]
pub struct OrtBackend {
    sessions: Arc<Mutex<HashMap<u32, Arc<Mutex<Session>>>>>,
    /// Host-side cache of tensors uploaded via `session::upload`.
    /// Key is the tensor's rep; the entry pins the owning session's
    /// rep so `run-borrowed` can reject cross-session handles.
    /// The stored `DynValue` is reused across every `run-borrowed`
    /// call via `SessionInputValue::from(&stored)` — no wasm-boundary
    /// copy after the initial upload.
    tensors: Arc<Mutex<HashMap<u32, TensorEntry>>>,
    next_id: Arc<Mutex<u32>>,
}

/// One entry in the host tensor cache.
struct TensorEntry {
    /// The session that produced this handle.  `run-borrowed` rejects
    /// a handle presented to a different session with
    /// `runtime-error::invalid-input`.
    session_rep: u32,
    /// The ORT Value backing the input.  Referenced by
    /// `SessionInputValue::View(&value.view().into_dyn())` on each
    /// `run-borrowed` call — no clone.
    value: DynValue,
}

impl OrtBackend {
    pub fn new() -> Self {
        Self::default()
    }

    fn alloc_rep(&self) -> u32 {
        let mut id = self.next_id.lock().unwrap();
        // Start at 1 so 0 stays reserved for "invalid".
        *id = id.checked_add(1).unwrap_or(1);
        *id
    }
}

// ── tensor conversion (verbatim shape from wasmos-host-primitives-w48) ─

fn wit_to_ort_value(
    name: &str,
    tensor: Tensor,
) -> Result<SessionInputValue<'static>, RuntimeError> {
    let value = wit_to_ort_dyn_value(name, tensor)?;
    Ok(SessionInputValue::from(value))
}

/// Owned-Value variant of [`wit_to_ort_value`] — returns the
/// underlying `DynValue` so callers that want to STASH the value
/// (`session::upload`) can hold it and later feed the same session
/// via `SessionInputValue::from(&value)` on every `run-borrowed`
/// call.  Same element-type coverage as the sibling.
fn wit_to_ort_dyn_value(
    name: &str,
    tensor: Tensor,
) -> Result<DynValue, RuntimeError> {
    let shape_i64: Vec<i64> = tensor.shape.iter().map(|&d| d as i64).collect();
    match tensor.data {
        TensorData::Float32(v) => {
            let t = OrtTensor::from_array((shape_i64, v)).map_err(|e| {
                RuntimeError::InvalidInput(format!(
                    "input '{name}': float32 tensor construction failed: {e}"
                ))
            })?;
            Ok(DynValue::from(t))
        }
        TensorData::Int64(v) => {
            let t = OrtTensor::from_array((shape_i64, v)).map_err(|e| {
                RuntimeError::InvalidInput(format!(
                    "input '{name}': int64 tensor construction failed: {e}"
                ))
            })?;
            Ok(DynValue::from(t))
        }
        TensorData::Float16(_)
        | TensorData::Int32(_)
        | TensorData::Uint8(_)
        | TensorData::Int8(_) => Err(RuntimeError::Unsupported(format!(
            "input '{name}': element type not implemented in cognition-ort-wasmos-satisfier"
        ))),
    }
}

fn ort_value_to_wit(
    name: &str,
    value: &OrtValue<DynValueTypeMarker>,
) -> Result<Tensor, RuntimeError> {
    if let Ok((shape, data)) = value.try_extract_tensor::<f32>() {
        let shape_u32: Vec<u32> = shape.iter().map(|&d| d as u32).collect();
        return Ok(Tensor {
            shape: shape_u32,
            data: TensorData::Float32(data.to_vec()),
        });
    }
    if let Ok((shape, data)) = value.try_extract_tensor::<i64>() {
        let shape_u32: Vec<u32> = shape.iter().map(|&d| d as u32).collect();
        return Ok(Tensor {
            shape: shape_u32,
            data: TensorData::Int64(data.to_vec()),
        });
    }
    Err(RuntimeError::Unsupported(format!(
        "output '{name}': element type not implemented in cognition-ort-wasmos-satisfier"
    )))
}

// ── #[host_iface] impl ─────────────────────────────────────────────────
//
// The macro auto-kebabs snake_case fn names; resource methods need
// explicit `#[method("[static]session.load")]` / `[method]session.xxx`
// mangling per WIT.
//
// Runs on `&self` — session table lives behind `Arc<Mutex<_>>` so
// concurrent turns from different actors serialize on lookup, then
// hold their own MutexGuard for the duration of `.run()`.  ORT's
// own C++ side is thread-safe; the outer mutex is protecting the
// Rust table, not the session itself.  A future refinement would
// use per-session RwLock so parallel `run` calls on different
// sessions never contend — deliberately deferred.

#[host_iface]
impl OrtBackend {
    /// `session::load(model-bytes: list<u8>) -> result<session, runtime-error>`
    #[method("[static]session.load")]
    async fn session_load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        model_bytes: Vec<u8>,
    ) -> RuntimeResult<Result<Resource<SessionResource>, RuntimeError>> {
        let build = || -> ort::error::Result<Session> {
            let mut builder = Session::builder()?;
            // Per-session thread-pool caps.  Env-var driven so the
            // driver can set them once for the whole process without
            // extending the WIT surface.  Without these, ORT sizes
            // both pools to CPU count → two concurrent sessions
            // oversubscribe the same cores and lose the parallelism
            // the wasi-nn warmup pool actor-per-graph pattern is
            // supposed to release.  Measured effect in
            // `docs/spec/wasi-nn-warmup-pool.md §0`.
            //
            //   ORT_INTRA_THREADS — threads inside a single op
            //     (matmul, conv).  Multi-model deployments typically
            //     set this to `max(1, cpus / expected_concurrent_models)`.
            //   ORT_INTER_THREADS — threads across ops for parallel
            //     execution mode.  Usually 1 for sequential mode
            //     (ORT's default).
            if let Ok(n) = std::env::var("ORT_INTRA_THREADS") {
                if let Ok(n) = n.parse::<usize>() {
                    builder = builder.with_intra_threads(n)?;
                }
            }
            if let Ok(n) = std::env::var("ORT_INTER_THREADS") {
                if let Ok(n) = n.parse::<usize>() {
                    builder = builder.with_inter_threads(n)?;
                }
            }
            if let Ok(ep) = std::env::var("ORT_EP") {
                match ep.to_lowercase().as_str() {
                    "xnnpack" => {
                        use ort::execution_providers::xnnpack::XNNPACKExecutionProvider;
                        builder = builder.with_execution_providers([
                            XNNPACKExecutionProvider::default().build()
                        ])?;
                    }
                    "coreml" => {
                        use ort::execution_providers::coreml::CoreMLExecutionProvider;
                        builder = builder.with_execution_providers([
                            CoreMLExecutionProvider::default().build()
                        ])?;
                    }
                    _ => {}
                }
            }
            builder.commit_from_memory(&model_bytes)
        };
        let session = match build() {
            Ok(s) => s,
            Err(e) => {
                return Ok(Err(RuntimeError::InvalidModel(format!(
                    "ort session load: {e}"
                ))));
            }
        };

        // Ownership: alloc a rep, insert into the shared session table.
        // The Resource<T> return path routes through the classifier's
        // ctx.new_typed_resource lower — we return Resource::from_raw
        // with `owned = true` and the classifier calls
        // `ctx.new_typed_resource::<SessionResource>(rep)` itself
        // when lowering to Value::Resource.
        let rep = self.alloc_rep();
        self.sessions
            .lock()
            .unwrap()
            .insert(rep, Arc::new(Mutex::new(session)));
        Ok(Ok(Resource::<SessionResource>::from_raw(rep, true)))
    }

    /// `session::input-names() -> list<string>`
    #[method("[method]session.input-names")]
    async fn session_input_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
    ) -> RuntimeResult<Vec<String>> {
        let rep = self_.handle();
        // Clone the Arc under the outer lock, drop the outer lock,
        // then take the inner lock.  Concurrent input-names calls
        // on DIFFERENT sessions block only on the tiny map lookup.
        let session_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(a) => a.clone(),
                None => return Ok(Vec::new()),
            }
        };
        let s = session_arc.lock().unwrap();
        Ok(s.inputs.iter().map(|i| i.name.clone()).collect())
    }

    /// `session::output-names() -> list<string>`
    #[method("[method]session.output-names")]
    async fn session_output_names(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
    ) -> RuntimeResult<Vec<String>> {
        let rep = self_.handle();
        let session_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(a) => a.clone(),
                None => return Ok(Vec::new()),
            }
        };
        let s = session_arc.lock().unwrap();
        Ok(s.outputs.iter().map(|o| o.name.clone()).collect())
    }

    /// `session::run(inputs: list<named-tensor>) -> result<list<named-tensor>, runtime-error>`
    ///
    /// Only takes the per-session lock — the map-level lock is
    /// released before ORT runs — so concurrent runs on distinct
    /// sessions execute in parallel.  See the field docs on
    /// `OrtBackend.sessions` for the rationale + the pilot
    /// measurement that motivated the split.
    #[method("[method]session.run")]
    async fn session_run(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
        inputs: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, RuntimeError>> {
        let rep = self_.handle();
        let session_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(a) => a.clone(),
                None => {
                    return Ok(Err(RuntimeError::InternalError(format!(
                        "no session at rep {rep}"
                    ))));
                }
            }
        };
        let mut session = session_arc.lock().unwrap();
        let session = &mut *session;

        let declared: Vec<String> = session.inputs.iter().map(|i| i.name.clone()).collect();
        for named in &inputs {
            if !declared.iter().any(|d| d == &named.name) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "session has no input '{}' (declared: {:?})",
                    named.name, declared
                ))));
            }
        }

        let mut ort_inputs: Vec<(
            std::borrow::Cow<'static, str>,
            SessionInputValue<'static>,
        )> = Vec::with_capacity(inputs.len());
        for nt in inputs {
            let value = match wit_to_ort_value(&nt.name, nt.value) {
                Ok(v) => v,
                Err(e) => return Ok(Err(e)),
            };
            ort_inputs.push((std::borrow::Cow::Owned(nt.name), value));
        }

        let outputs = match session.run(ort_inputs) {
            Ok(o) => o,
            Err(e) => {
                return Ok(Err(RuntimeError::ExecutionFailed(format!(
                    "ort session run: {e}"
                ))));
            }
        };

        let mut result: Vec<NamedTensor> = Vec::with_capacity(outputs.len());
        for (name, value) in outputs.iter() {
            match ort_value_to_wit(name, &value) {
                Ok(t) => result.push(NamedTensor {
                    name: name.to_string(),
                    value: t,
                }),
                Err(e) => return Ok(Err(e)),
            }
        }
        Ok(Ok(result))
    }

    /// `[resource-drop]session` — release the underlying
    /// `ort::Session`.  Also culls any uploaded tensors bound to
    /// this session so a guest that drops the session without
    /// explicitly dropping every handle first doesn't leak.
    #[method("[resource-drop]session")]
    async fn session_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        session: Resource<SessionResource>,
    ) -> RuntimeResult<()> {
        let rep = session.handle();
        self.sessions.lock().unwrap().remove(&rep);
        self.tensors
            .lock()
            .unwrap()
            .retain(|_, entry| entry.session_rep != rep);
        Ok(())
    }

    /// `session::upload(named: named-tensor) -> result<tensor, runtime-error>`
    ///
    /// Convert the payload once and stash the owned `DynValue` in
    /// `OrtBackend.tensors`.  The returned handle references the
    /// stashed value; `run-borrowed` reads it back without another
    /// wasm-boundary copy.  Framework §46 / §66 zero-copy pattern.
    #[method("[method]session.upload")]
    async fn session_upload(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
        named: NamedTensor,
    ) -> RuntimeResult<Result<Resource<TensorResource>, RuntimeError>> {
        let sess_rep = self_.handle();
        // Reject upload against an unknown session — matches the shape
        // `run` uses.
        {
            let table = self.sessions.lock().unwrap();
            if !table.contains_key(&sess_rep) {
                return Ok(Err(RuntimeError::InternalError(format!(
                    "no session at rep {sess_rep}"
                ))));
            }
        }
        let value = match wit_to_ort_dyn_value(&named.name, named.value) {
            Ok(v) => v,
            Err(e) => return Ok(Err(e)),
        };
        let tensor_rep = self.alloc_rep();
        self.tensors.lock().unwrap().insert(
            tensor_rep,
            TensorEntry {
                session_rep: sess_rep,
                value,
            },
        );
        Ok(Ok(Resource::<TensorResource>::from_raw(tensor_rep, true)))
    }

    /// `session::run-borrowed(upload-names, upload-handles, fresh)
    /// -> result<list<named-tensor>, runtime-error>`
    ///
    /// Runs the session against a mix of cached (handle-based) and
    /// inline (value-based) inputs.  Uploaded tensors participate by
    /// reference — the stashed `DynValue` becomes a
    /// `SessionInputValue::View(&value)` at ORT dispatch time, so the
    /// growing per-decode-step marshal cost `session::run` incurs is
    /// eliminated for the uploaded portion.
    #[method("[method]session.run-borrowed")]
    async fn session_run_borrowed(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
        upload_names: Vec<String>,
        upload_handles: Vec<Resource<TensorResource>>,
        fresh: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, RuntimeError>> {
        let rep = self_.handle();

        // Parallel-list contract: names and handles must line up 1:1.
        if upload_names.len() != upload_handles.len() {
            return Ok(Err(RuntimeError::InvalidInput(format!(
                "run-borrowed: upload-names.len()={} != upload-handles.len()={}",
                upload_names.len(),
                upload_handles.len()
            ))));
        }

        let session_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(a) => a.clone(),
                None => {
                    return Ok(Err(RuntimeError::InternalError(format!(
                        "no session at rep {rep}"
                    ))));
                }
            }
        };

        // Snapshot declared input names once — reused by both the
        // uploaded + fresh validation passes.
        let declared: Vec<String> = {
            let s = session_arc.lock().unwrap();
            s.inputs.iter().map(|i| i.name.clone()).collect()
        };

        // Duplicate-name detection across the two buckets — the WIT
        // contract says duplicates are `invalid-input`.
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for name in &upload_names {
            if !seen.insert(name.as_str()) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "run-borrowed: duplicate uploaded input name '{name}'"
                ))));
            }
        }
        for nt in &fresh {
            if !seen.insert(nt.name.as_str()) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "run-borrowed: input '{}' appears in both uploaded and fresh",
                    nt.name
                ))));
            }
        }
        // Every input must be declared by the graph — same rule as
        // `session::run`.
        for name in &upload_names {
            if !declared.iter().any(|d| d == name) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "session has no input '{name}' (declared: {declared:?})"
                ))));
            }
        }
        for nt in &fresh {
            if !declared.iter().any(|d| d == &nt.name) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "session has no input '{}' (declared: {declared:?})",
                    nt.name
                ))));
            }
        }

        // Lock the tensor cache once — we borrow every uploaded
        // value out of it as an immutable ref for the duration of
        // this call.
        let tensors = self.tensors.lock().unwrap();
        let mut ort_inputs: Vec<(
            std::borrow::Cow<'static, str>,
            SessionInputValue<'_>,
        )> = Vec::with_capacity(upload_names.len() + fresh.len());
        for (name, handle) in upload_names.iter().zip(upload_handles.iter()) {
            let entry = match tensors.get(&handle.handle()) {
                Some(e) => e,
                None => {
                    return Ok(Err(RuntimeError::InvalidInput(format!(
                        "run-borrowed: unknown tensor handle {} for input '{name}'",
                        handle.handle()
                    ))));
                }
            };
            if entry.session_rep != rep {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "run-borrowed: tensor handle {} belongs to session {}, not {rep}",
                    handle.handle(),
                    entry.session_rep
                ))));
            }
            // `From<&Value<T>> for SessionInputValue` yields the
            // View variant — no data copy, no allocation.  The
            // borrow's lifetime is the current lock guard.
            ort_inputs.push((
                std::borrow::Cow::Owned(name.clone()),
                SessionInputValue::from(&entry.value),
            ));
        }
        for nt in fresh {
            let name = nt.name;
            let value = match wit_to_ort_value(&name, nt.value) {
                Ok(v) => v,
                Err(e) => return Ok(Err(e)),
            };
            ort_inputs.push((std::borrow::Cow::Owned(name), value));
        }

        // Do the ORT run + output extraction inside one block so
        // `SessionOutputs<'_>` (which borrows into `session`) gets
        // consumed before the guard drops — the resulting
        // `Vec<NamedTensor>` is owned, so it moves out cleanly.
        let mut session = session_arc.lock().unwrap();
        let result: Result<Vec<NamedTensor>, RuntimeError> = match session.run(ort_inputs) {
            Ok(outputs) => {
                let mut collected: Vec<NamedTensor> =
                    Vec::with_capacity(outputs.len());
                let mut err: Option<RuntimeError> = None;
                for (name, value) in outputs.iter() {
                    match ort_value_to_wit(name, &value) {
                        Ok(t) => collected.push(NamedTensor {
                            name: name.to_string(),
                            value: t,
                        }),
                        Err(e) => {
                            err = Some(e);
                            break;
                        }
                    }
                }
                match err {
                    Some(e) => Err(e),
                    None => Ok(collected),
                }
            }
            Err(e) => Err(RuntimeError::ExecutionFailed(format!(
                "ort session run-borrowed: {e}"
            ))),
        };
        Ok(result)
    }

    /// `session::run-borrowed-into-handles(upload-names,
    /// upload-handles, fresh, handle-outputs) -> result<run-outputs, ...>`
    ///
    /// Variant of `run-borrowed` that captures named outputs as
    /// tensor-handles rather than materialising them back through
    /// the wasm boundary.  Used for the autoregressive-decode
    /// loopback case: outputs the guest feeds back as inputs on
    /// the next call (self-KV state) stay host-side across the
    /// round-trip.
    #[method("[method]session.run-borrowed-into-handles")]
    async fn session_run_borrowed_into_handles(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<SessionResource>,
        upload_names: Vec<String>,
        upload_handles: Vec<Resource<TensorResource>>,
        fresh: Vec<NamedTensor>,
        handle_outputs: Vec<String>,
    ) -> RuntimeResult<Result<(Vec<NamedTensor>, Vec<Resource<TensorResource>>), RuntimeError>> {
        let rep = self_.handle();

        if upload_names.len() != upload_handles.len() {
            return Ok(Err(RuntimeError::InvalidInput(format!(
                "run-borrowed-into-handles: upload-names.len()={} != upload-handles.len()={}",
                upload_names.len(),
                upload_handles.len()
            ))));
        }

        let session_arc = {
            let table = self.sessions.lock().unwrap();
            match table.get(&rep) {
                Some(a) => a.clone(),
                None => {
                    return Ok(Err(RuntimeError::InternalError(format!(
                        "no session at rep {rep}"
                    ))));
                }
            }
        };

        // Snapshot declared input + output names once for validation.
        let (declared_inputs, declared_outputs): (Vec<String>, Vec<String>) = {
            let s = session_arc.lock().unwrap();
            (
                s.inputs.iter().map(|i| i.name.clone()).collect(),
                s.outputs.iter().map(|o| o.name.clone()).collect(),
            )
        };

        // Duplicate-name check across the two INPUT buckets.
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for name in &upload_names {
            if !seen.insert(name.as_str()) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "run-borrowed-into-handles: duplicate uploaded input name '{name}'"
                ))));
            }
        }
        for nt in &fresh {
            if !seen.insert(nt.name.as_str()) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "run-borrowed-into-handles: input '{}' appears in both uploaded and fresh",
                    nt.name
                ))));
            }
        }
        // Every input must be declared by the graph.
        for name in &upload_names {
            if !declared_inputs.iter().any(|d| d == name) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "session has no input '{name}' (declared: {declared_inputs:?})"
                ))));
            }
        }
        for nt in &fresh {
            if !declared_inputs.iter().any(|d| d == &nt.name) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "session has no input '{}' (declared: {declared_inputs:?})",
                    nt.name
                ))));
            }
        }
        // Every handle-output name must be an actual output.
        let mut seen_out: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for name in &handle_outputs {
            if !declared_outputs.iter().any(|d| d == name) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "session has no output '{name}' (declared: {declared_outputs:?})"
                ))));
            }
            if !seen_out.insert(name.as_str()) {
                return Ok(Err(RuntimeError::InvalidInput(format!(
                    "run-borrowed-into-handles: duplicate handle-output name '{name}'"
                ))));
            }
        }

        // Bump refcounts on the uploaded values (Arc-cheap) then
        // drop the tensors guard — we need to reacquire it later
        // to insert output handles, so holding it across
        // session.run would deadlock.
        //
        // NOTE: the Girder satisfier stores raw `DynValue` (not
        // `Arc<DynValue>`) so we can't cheaply Arc-clone here.
        // Fall back to holding the guard through the run — safe
        // because the tensor-cache insert only happens AFTER the
        // outputs are pulled from the SessionOutputs.  Split the
        // scope: (a) build inputs + run ORT + extract owned
        // output DynValues, releasing the outputs borrow, (b)
        // drop tensors + session guards, (c) re-acquire tensors
        // for the insert of captured handles.
        let (owned_captured, fresh_out): (
            Result<Vec<(String, DynValue)>, RuntimeError>,
            Result<Vec<NamedTensor>, RuntimeError>,
        ) = {
            let tensors = self.tensors.lock().unwrap();

            let mut ort_inputs: Vec<(
                std::borrow::Cow<'static, str>,
                SessionInputValue<'_>,
            )> = Vec::with_capacity(upload_names.len() + fresh.len());
            for (name, handle) in upload_names.iter().zip(upload_handles.iter()) {
                let entry = match tensors.get(&handle.handle()) {
                    Some(e) => e,
                    None => {
                        return Ok(Err(RuntimeError::InvalidInput(format!(
                            "run-borrowed-into-handles: unknown tensor handle {} for input '{name}'",
                            handle.handle()
                        ))));
                    }
                };
                if entry.session_rep != rep {
                    return Ok(Err(RuntimeError::InvalidInput(format!(
                        "run-borrowed-into-handles: tensor handle {} belongs to session {}, not {rep}",
                        handle.handle(),
                        entry.session_rep
                    ))));
                }
                ort_inputs.push((
                    std::borrow::Cow::Owned(name.clone()),
                    SessionInputValue::from(&entry.value),
                ));
            }
            for nt in fresh {
                let name = nt.name;
                let value = match wit_to_ort_value(&name, nt.value) {
                    Ok(v) => v,
                    Err(e) => return Ok(Err(e)),
                };
                ort_inputs.push((std::borrow::Cow::Owned(name), value));
            }

            let mut session = session_arc.lock().unwrap();
            // Keep the session guard live to the end of this
            // inner block — SessionOutputs borrows into it, so
            // the outputs must be fully consumed before the guard
            // drops.  Both captured DynValues and value-mode
            // conversions are severed by the time the block ends.
            let inner = match session.run(ort_inputs) {
                Ok(mut outputs) => {
                    let mut captured: Vec<(String, DynValue)> =
                        Vec::with_capacity(handle_outputs.len());
                    let mut extract_err: Option<RuntimeError> = None;
                    for name in &handle_outputs {
                        match outputs.remove(name) {
                            Some(value) => {
                                captured.push((name.clone(), value));
                            }
                            None => {
                                extract_err = Some(RuntimeError::InvalidInput(format!(
                                    "handle-output '{name}' not produced by session.run"
                                )));
                                break;
                            }
                        }
                    }
                    if let Some(e) = extract_err {
                        (Err(e.clone()), Err(e))
                    } else {
                        // Convert the un-captured outputs by value while
                        // the session guard is still held (they borrow into
                        // it).
                        let mut fresh_out_vec: Vec<NamedTensor> =
                            Vec::with_capacity(outputs.len());
                        let mut convert_err: Option<RuntimeError> = None;
                        for (name, value) in outputs.iter() {
                            match ort_value_to_wit(name, &value) {
                                Ok(t) => fresh_out_vec.push(NamedTensor {
                                    name: name.to_string(),
                                    value: t,
                                }),
                                Err(e) => {
                                    convert_err = Some(e);
                                    break;
                                }
                            }
                        }
                        match convert_err {
                            Some(e) => (Ok(captured), Err(e)),
                            None => (Ok(captured), Ok(fresh_out_vec)),
                        }
                    }
                }
                Err(e) => {
                    let msg = format!("ort session run-borrowed-into-handles: {e}");
                    let err = RuntimeError::ExecutionFailed(msg);
                    (Err(err.clone()), Err(err))
                }
            };
            // Guards drop naturally here now that `inner` is
            // captured — session (and its outputs borrow) go
            // first, then tensors.
            drop(session);
            drop(tensors);
            inner
        };

        let captured = match owned_captured {
            Err(e) => return Ok(Err(e)),
            Ok(v) => v,
        };
        let fresh_out = match fresh_out {
            Err(e) => return Ok(Err(e)),
            Ok(v) => v,
        };

        // Reacquire tensors to register each captured output as a
        // new tensor-handle for the caller.  Handles are returned
        // in the same order as `handle_outputs` (1:1) so callers
        // walk both lists in lockstep.
        let mut handles: Vec<Resource<TensorResource>> = Vec::with_capacity(captured.len());
        {
            let mut tensors = self.tensors.lock().unwrap();
            for (_name, value) in captured {
                let tensor_rep = self.alloc_rep();
                tensors.insert(
                    tensor_rep,
                    TensorEntry {
                        session_rep: rep,
                        value,
                    },
                );
                handles.push(Resource::<TensorResource>::from_raw(tensor_rep, true));
            }
        }

        Ok(Ok((fresh_out, handles)))
    }

    /// `[resource-drop]tensor-handle` — release the cached DynValue.
    #[method("[resource-drop]tensor-handle")]
    async fn tensor_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        tensor: Resource<TensorResource>,
    ) -> RuntimeResult<()> {
        self.tensors.lock().unwrap().remove(&tensor.handle());
        Ok(())
    }
}

// ── public factory ─────────────────────────────────────────────────────

/// Fresh `HostImports` with `host:onnx-runtime/runtime@0.1.0`
/// registered against a new `OrtBackend`.  Downstream calls
/// `Runtime::add_host_imports(ort_host_imports())` before spawning
/// actors that import the interface.
pub fn ort_host_imports() -> HostImports {
    let backend: Arc<dyn HostCall> = Arc::new(OrtBackend::new());
    HostImports::new().register("host:onnx-runtime/runtime@0.1.0", backend)
}

/// Variant of [`ort_host_imports`] that lets the caller share one
/// backend across multiple runtimes / instantiations (so the
/// session table is unified).  Rare — most consumers want a fresh
/// backend per runtime.
pub fn ort_host_imports_from(backend: OrtBackend) -> HostImports {
    let boxed: Arc<dyn HostCall> = Arc::new(backend);
    HostImports::new().register("host:onnx-runtime/runtime@0.1.0", boxed)
}

// Live ORT tests are gated behind the pilot's driver (`piper-actor-driver`),
// which is where the ORT dylib actually needs to load.  Running unit
// tests here trips the `ort_brew_protobuf_dylib_mismatch` open thread
// on macOS (see /Users/zacharywhitley/.claude/... memory) — the test
// binary's dyld tries to resolve libprotobuf-lite.35.dylib on process
// load and SIGABRTs, even for tests that don't touch ORT.  The
// crate's `cargo check` already type-checks every derive + the
// #[host_iface] emission; that is the smoke for the wiring layer.
// End-to-end validation happens in the piper-actor-driver
// integration test, where the ORT dylib load is *the* thing under
// test.
