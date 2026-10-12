//! `native` — the `#[cfg(not(target_family = "wasm"))]` host binding
//! for `host:executorch-runtime/runtime@0.1.0`.
//!
//! Migrated 2026-10-11 off `wasmtime::component::bindgen!` onto
//! `wasmos-runtime-api`'s `#[host_iface(sync)]` abstraction (cognition
//! ADR-0029 arc, Session 3). The handler lives on
//! [`ExecutorchRuntimeHost`]; raw-wasmtime consumers install it via
//! `wasmos_runtime_select::sync_bridge_resource::install_host_call`.
//! A legacy [`runtime`] module alias (types only) stays alive so
//! downstream crates that referenced `runtime::Tensor` / `::NamedTensor`
//! / `::Delegate` / `::RuntimeError` continue to compile without
//! change.
//!
//! Sub-modules:
//!
//!   - [`errors`] — `map_et_error` (ExecuTorch → WIT error mapping).
//!   - [`backend_options`] — `build_backend_options` (delegate →
//!     `LoadBackendOptionsMap`).
//!   - [`names`] — `synth_input_names` / `synth_output_names` /
//!     `resolve_input_index`.
//!   - [`tensor`] — WIT ↔ EValue tensor conversion + the f16 bit-cast
//!     helpers.
//!   - [`session`] — the plain-Rust implementation of the `[static]`,
//!     `[method]` and `[resource-drop]` verbs; `ExecutorchRuntimeHost`
//!     dispatches into these.
//!   - [`tiered`] — Tiered-VM (tvm-wasm) file-loading helpers
//!     `stream_model_into_region` + `stream_model_into_regions`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tempfile::NamedTempFile;

use executorch::module::Module;

use tvm_wasmtime::SharedTvmHost;

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeResult,
    WitEnum, WitRecord, WitVariant,
};

use crate::session_cache::{CachedEntry, SessionCache};

mod backend_options;
mod errors;
mod names;
mod session;
mod tensor;
mod tiered;

// Re-export the surface that the crate-root `pub use native::{...}`
// line at `src/lib.rs` expects.
pub use backend_options::build_backend_options;
pub use names::{resolve_input_index, synth_input_names, synth_output_names};
pub use tensor::{f16_bits_from_wit, f16_bits_to_wit};
pub use tiered::{
    stream_model_into_region, stream_model_into_regions, LoadedRegion, StreamModelError,
    DEFAULT_REGION_CAPACITY,
};

/// Canonical interface name the guest imports and this handler
/// registers under.
pub const INTERFACE_NAME: &str = "host:executorch-runtime/runtime@0.1.0";

// ── WIT mirror types ────────────────────────────────────────────────

/// Mirror of the WIT `host:executorch-runtime/runtime.tensor-data`
/// variant. Six element-type arms matching the wire.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TensorData {
    Float32(Vec<f32>),
    /// WIT: `float16(list<u16>)` — bit-repr; no native f16.
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
}

/// Mirror of the WIT `host:executorch-runtime/runtime.tensor` record.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

/// Mirror of the WIT `host:executorch-runtime/runtime.named-tensor`
/// record.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct NamedTensor {
    pub name: String,
    pub value: Tensor,
}

/// Mirror of the WIT `host:executorch-runtime/runtime.dim` variant.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum Dim {
    Fixed(u32),
    Symbolic,
}

/// Mirror of the WIT `host:executorch-runtime/runtime.element-type`
/// enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum ElementType {
    Float32,
    Float16,
    Int32,
    Int64,
    Uint8,
    Int8,
}

/// Mirror of the WIT `host:executorch-runtime/runtime.tensor-schema`
/// record.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct TensorSchema {
    pub name: String,
    pub dtype: ElementType,
    pub shape: Vec<Dim>,
}

/// Mirror of the WIT `host:executorch-runtime/runtime.delegate` enum.
/// PyTorch-flavoured delegate selector; see the canonical WIT for
/// the semantics of each arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, WitEnum)]
pub enum Delegate {
    Xnnpack,
    Coreml,
    Metal,
    Mps,
    Vulkan,
    GpuAuto,
    Cpu,
}

/// Mirror of the WIT `host:executorch-runtime/runtime.runtime-error`
/// variant. Same five arms as the ORT / TVM siblings — joint
/// contract.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum ExecutorchRuntimeError {
    InvalidModel(String),
    InvalidInput(String),
    ExecutionFailed(String),
    Unsupported(String),
    InternalError(String),
}

// Legacy types-only module alias. Downstream code still writes
// `runtime::RuntimeError::InvalidInput(...)` or
// `runtime::Delegate::Xnnpack` through the pre-migration import
// surface. The alias exports every mirror type under its WIT name
// (so `runtime::RuntimeError` maps to `ExecutorchRuntimeError`).
pub mod runtime {
    pub use super::{
        Delegate, Dim, ElementType, NamedTensor, Tensor, TensorData, TensorSchema,
    };
    pub use super::ExecutorchRuntimeError as RuntimeError;
}

/// `HostResourceType` marker for the WIT `session` resource.
/// The real [`ExecutorchSession`] carrier lives in the handler's
/// side-table keyed by rep.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "host:executorch-runtime/runtime", name = "session")]
pub struct ExecutorchSessionResource;

// ── Plain-Rust session carrier (preserved from pre-migration) ─────

/// Backing store for one `host:executorch-runtime/runtime.session`
/// resource. Owns the [`executorch::module::Module`] plus the
/// `NamedTempFile` the .pte bytes were spooled to.
///
/// v0.3 graph-handle retention: if `cached_owner` is `Some`, the
/// module was borrowed from a [`SessionCache`] entry and will be
/// returned on drop instead of freed. `_backing_file` is `None` in
/// that case because the cache entry owns the backing file (it
/// outlives every session that borrowed the module).
pub struct ExecutorchSession {
    /// `Option` so `run` can take `&mut Module` without moving. Put
    /// back before returning.
    pub(super) module: Option<Module<'static>>,
    /// The tempfile backing `module` when this session OWNS its
    /// program (uncached path). `None` when the module was borrowed
    /// from `cached_owner`.
    pub(super) _backing_file: Option<NamedTempFile>,
    /// v0.3 cache back-pointer. `Some(entry)` iff `module` was
    /// taken from `entry` on load; on drop the module is returned
    /// to the entry's mutex slot.
    pub(super) cached_owner: Option<Arc<CachedEntry>>,
    /// The delegate the caller asked for on `load`, kept for
    /// diagnostics only.
    #[allow(dead_code)]
    pub(super) requested_delegate: Option<Delegate>,
}

/// Error type returned by the Rust-native constructors
/// [`ExecutorchSession::open`] and
/// [`ExecutorchSession::open_from_path`].
#[derive(Clone, Debug)]
pub struct SessionOpenError(pub String);

impl std::fmt::Display for SessionOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SessionOpenError {}

impl From<String> for SessionOpenError {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for SessionOpenError {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

/// Element type for a Rust-native input / output tensor passed to
/// [`ExecutorchSession::run`].
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RunElementType {
    F32,
    F16,
    I32,
    I64,
    U8,
    I8,
}

/// One input / output tensor for the Rust-native run path.
#[derive(Clone, Debug)]
pub struct RunTensor {
    pub element_type: RunElementType,
    pub shape: Vec<u64>,
    pub data: Vec<u8>,
}

impl RunTensor {
    fn element_size_bytes(&self) -> usize {
        match self.element_type {
            RunElementType::F32 | RunElementType::I32 => 4,
            RunElementType::F16 => 2,
            RunElementType::I64 => 8,
            RunElementType::U8 | RunElementType::I8 => 1,
        }
    }

    fn numel(&self) -> usize {
        self.shape.iter().product::<u64>() as usize
    }

    fn validate(&self) -> Result<(), SessionOpenError> {
        let expected = self
            .numel()
            .checked_mul(self.element_size_bytes())
            .ok_or_else(|| SessionOpenError("shape × element-size overflowed".into()))?;
        if expected != self.data.len() {
            return Err(SessionOpenError(format!(
                "RunTensor data length {} doesn't match expected {} (numel {} × element size {})",
                self.data.len(),
                expected,
                self.numel(),
                self.element_size_bytes()
            )));
        }
        Ok(())
    }
}

impl ExecutorchSession {
    /// Construct a session by writing `.pte` bytes to a
    /// temporary file and calling `Module::new` + `module.load`.
    pub fn open(
        program_bytes: &[u8],
        delegate: Option<Delegate>,
    ) -> Result<Self, SessionOpenError> {
        use executorch::program::ProgramVerification;
        use std::io::Write;
        let mut tmp = NamedTempFile::new().map_err(|e| {
            SessionOpenError(format!("tempfile creation for .pte spool: {e}"))
        })?;
        tmp.write_all(program_bytes).map_err(|e| {
            SessionOpenError(format!("writing .pte bytes to spool file: {e}"))
        })?;
        tmp.as_file_mut().sync_all().map_err(|e| {
            SessionOpenError(format!("syncing .pte spool file: {e}"))
        })?;
        let path = tmp.path().to_path_buf();
        let backend_opts = backend_options::build_backend_options(delegate)
            .map_err(|e| SessionOpenError(format!("build_backend_options: {e:?}")))?;
        let mut module = Module::new(&path);
        module
            .load(
                Some(ProgramVerification::InternalConsistency),
                backend_opts.as_ref(),
            )
            .map_err(|e| SessionOpenError(format!("Module::load: {e:?}")))?;
        Ok(Self {
            module: Some(module),
            _backing_file: Some(tmp),
            cached_owner: None,
            requested_delegate: delegate,
        })
    }

    /// Zero-copy path load — the caller supplies a `.pte` on disk.
    pub fn open_from_path(
        path: &std::path::Path,
        delegate: Option<Delegate>,
    ) -> Result<Self, SessionOpenError> {
        use executorch::program::ProgramVerification;
        let backend_opts = backend_options::build_backend_options(delegate)
            .map_err(|e| SessionOpenError(format!("build_backend_options: {e:?}")))?;
        let mut module = Module::new(path);
        module
            .load(
                Some(ProgramVerification::InternalConsistency),
                backend_opts.as_ref(),
            )
            .map_err(|e| {
                SessionOpenError(format!(
                    "Module::load {}: {e:?}",
                    path.display()
                ))
            })?;
        Ok(Self {
            module: Some(module),
            _backing_file: None,
            cached_owner: None,
            requested_delegate: delegate,
        })
    }

    /// Execute a method on the loaded program.  Rust-native
    /// counterpart to the WIT `[method]session.run` verb.
    pub fn run(
        &mut self,
        method: &str,
        inputs: &[RunTensor],
    ) -> Result<Vec<RunTensor>, SessionOpenError> {
        let module = self.module.as_mut().ok_or_else(|| {
            SessionOpenError("session module missing — invariant broken".into())
        })?;

        let meta = module
            .method_meta(method)
            .map_err(|e| SessionOpenError(format!("method_meta({method}): {e:?}")))?;
        let num_inputs = meta.num_inputs();
        if inputs.len() != num_inputs {
            return Err(SessionOpenError(format!(
                "run({method}): expected {num_inputs} inputs, got {}",
                inputs.len()
            )));
        }

        let mut tptrs: Vec<crate::native::tensor::TypedTensorPtrPlain> =
            Vec::with_capacity(inputs.len());
        for input in inputs {
            input.validate()?;
            tptrs.push(crate::native::tensor::plain_to_tensor_ptr(input)?);
        }
        let evalues: Vec<executorch::evalue::EValue<'_>> = tptrs
            .iter()
            .map(crate::native::tensor::plain_tensor_ptr_to_evalue)
            .collect();

        let outputs = module
            .execute(method, &evalues)
            .map_err(|e| SessionOpenError(format!("Module::execute({method}): {e:?}")))?;
        let mut result = Vec::with_capacity(outputs.len());
        for (i, ev) in outputs.iter().enumerate() {
            result.push(
                crate::native::tensor::evalue_to_plain(i, ev)
                    .map_err(SessionOpenError)?,
            );
        }
        Ok(result)
    }
}

// ── Side-table state ─────────────────────────────────────────────

pub(super) struct SessionEntry {
    pub(super) session: ExecutorchSession,
}

pub(super) struct Inner {
    pub(super) next_rep: u32,
    pub(super) sessions: HashMap<u32, SessionEntry>,
    /// Tiered-VM host handle when the handler was constructed via
    /// [`ExecutorchRuntimeHost::with_tvm_host`] or
    /// [`ExecutorchRuntimeHost::with_tvm_and_cache`]. `load-by-handle`
    /// / `load-by-handles` return a loud internal-error when this
    /// is `None` (same as pre-migration shape).
    pub(super) tvm_host: Option<SharedTvmHost>,
    /// v0.3 graph-handle retention cache — `Some(cache)` opts the
    /// `session::load` path into content-hash caching. `None`
    /// preserves the v0.1/v0.2 spool-to-tempfile-per-load behavior.
    pub(super) cache: Option<SessionCache>,
}

/// Abstraction-side satisfier for [`INTERFACE_NAME`]. Owns the
/// per-instance side table of loaded ExecuTorch sessions.
///
/// Construct one via [`Self::new`], [`Self::with_tvm_host`],
/// [`Self::with_cache`], or [`Self::with_tvm_and_cache`], then
/// register via [`Self::install_on`] or install directly on a
/// raw-wasmtime linker through
/// `wasmos_runtime_select::sync_bridge_resource::install_host_call`.
pub struct ExecutorchRuntimeHost {
    pub(super) inner: Mutex<Inner>,
}

impl Default for ExecutorchRuntimeHost {
    fn default() -> Self {
        Self::new()
    }
}

impl ExecutorchRuntimeHost {
    /// Canonical interface name this handler satisfies —
    /// associated-const form of [`crate::native::INTERFACE_NAME`]
    /// for ergonomic use at bridge call-sites
    /// (`ExecutorchRuntimeHost::INTERFACE_NAME`).
    pub const INTERFACE_NAME: &'static str = INTERFACE_NAME;

    /// Fresh handler without the Tiered-VM path and without a
    /// SessionCache. `load-by-handle` / `load-by-handles` return
    /// a loud internal-error pointing at [`Self::with_tvm_host`]
    /// as the opt-in.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                sessions: HashMap::new(),
                tvm_host: None,
                cache: None,
            }),
        }
    }

    /// Fresh handler wired to a Tiered-VM host (tvm-wasm's
    /// `SharedTvmHost`), enabling the handle-based load paths.
    pub fn with_tvm_host(tvm_host: SharedTvmHost) -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                sessions: HashMap::new(),
                tvm_host: Some(tvm_host),
                cache: None,
            }),
        }
    }

    /// Fresh handler wired to a [`SessionCache`] for v0.3 graph-
    /// handle retention. The Tiered-VM path remains unavailable.
    pub fn with_cache(cache: SessionCache) -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                sessions: HashMap::new(),
                tvm_host: None,
                cache: Some(cache),
            }),
        }
    }

    /// Fresh handler wired to BOTH a Tiered-VM host and a
    /// `SessionCache`.
    pub fn with_tvm_and_cache(tvm_host: SharedTvmHost, cache: SessionCache) -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                sessions: HashMap::new(),
                tvm_host: Some(tvm_host),
                cache: Some(cache),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }

    pub(super) fn push_session(&self, session: ExecutorchSession) -> u32 {
        let mut g = self.inner.lock().unwrap();
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.sessions.insert(rep, SessionEntry { session });
        rep
    }
}

#[host_iface(sync)]
impl ExecutorchRuntimeHost {
    /// `[static]session.load(program-bytes, delegate) -> result<session,
    /// runtime-error>`.
    #[method("[static]session.load")]
    fn session_load_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        program_bytes: Vec<u8>,
        delegate: Option<Delegate>,
    ) -> RuntimeResult<Result<Resource<ExecutorchSessionResource>, ExecutorchRuntimeError>> {
        match self.load_bytes_impl(program_bytes, delegate) {
            Ok(rep) => Ok(Ok(Resource::<ExecutorchSessionResource>::from_raw(rep, true))),
            Err(e) => Ok(Err(e)),
        }
    }

    /// `[static]session.load-by-handle(region-handle, len, delegate)
    ///   -> result<session, runtime-error>`.
    #[method("[static]session.load-by-handle")]
    fn session_load_by_handle_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        region_handle: u64,
        len: u64,
        delegate: Option<Delegate>,
    ) -> RuntimeResult<Result<Resource<ExecutorchSessionResource>, ExecutorchRuntimeError>> {
        match self.load_by_handle_impl(region_handle, len, delegate) {
            Ok(rep) => Ok(Ok(Resource::<ExecutorchSessionResource>::from_raw(rep, true))),
            Err(e) => Ok(Err(e)),
        }
    }

    /// `[static]session.load-by-handles(handles, lens, delegate)
    ///   -> result<session, runtime-error>`.
    #[method("[static]session.load-by-handles")]
    fn session_load_by_handles_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        handles: Vec<u64>,
        lens: Vec<u64>,
        delegate: Option<Delegate>,
    ) -> RuntimeResult<Result<Resource<ExecutorchSessionResource>, ExecutorchRuntimeError>> {
        match self.load_by_handles_impl(handles, lens, delegate) {
            Ok(rep) => Ok(Ok(Resource::<ExecutorchSessionResource>::from_raw(rep, true))),
            Err(e) => Ok(Err(e)),
        }
    }

    /// `[method]session.method-names() -> list<string>`.
    #[method("[method]session.method-names")]
    fn session_method_names_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ExecutorchSessionResource>,
    ) -> RuntimeResult<Vec<String>> {
        Ok(self.method_names_impl(self_.handle()))
    }

    /// `[method]session.input-names(method) -> result<list<string>, runtime-error>`.
    #[method("[method]session.input-names")]
    fn session_input_names_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ExecutorchSessionResource>,
        method: String,
    ) -> RuntimeResult<Result<Vec<String>, ExecutorchRuntimeError>> {
        Ok(self.input_names_impl(self_.handle(), &method))
    }

    /// `[method]session.output-names(method) -> result<list<string>, runtime-error>`.
    #[method("[method]session.output-names")]
    fn session_output_names_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ExecutorchSessionResource>,
        method: String,
    ) -> RuntimeResult<Result<Vec<String>, ExecutorchRuntimeError>> {
        Ok(self.output_names_impl(self_.handle(), &method))
    }

    /// `[method]session.input-schemas(method) -> result<list<tensor-schema>, runtime-error>`.
    #[method("[method]session.input-schemas")]
    fn session_input_schemas_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ExecutorchSessionResource>,
        method: String,
    ) -> RuntimeResult<Result<Vec<TensorSchema>, ExecutorchRuntimeError>> {
        Ok(self.input_schemas_impl(self_.handle(), &method))
    }

    /// `[method]session.output-schemas(method) -> result<list<tensor-schema>, runtime-error>`.
    #[method("[method]session.output-schemas")]
    fn session_output_schemas_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ExecutorchSessionResource>,
        method: String,
    ) -> RuntimeResult<Result<Vec<TensorSchema>, ExecutorchRuntimeError>> {
        Ok(self.output_schemas_impl(self_.handle(), &method))
    }

    /// `[method]session.run(method, inputs) -> result<list<named-tensor>, runtime-error>`.
    #[method("[method]session.run")]
    fn session_run_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<ExecutorchSessionResource>,
        method: String,
        inputs: Vec<NamedTensor>,
    ) -> RuntimeResult<Result<Vec<NamedTensor>, ExecutorchRuntimeError>> {
        Ok(self.run_impl(self_.handle(), &method, inputs))
    }

    /// `[resource-drop]session(rep)` — release the side-table entry.
    #[method("[resource-drop]session")]
    fn session_drop_wit(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<ExecutorchSessionResource>,
    ) -> RuntimeResult<()> {
        self.drop_session_impl(rep.handle());
        Ok(())
    }
}

// ── Public plain-Rust helpers (test / direct-dispatch friendly) ──
//
// These bypass the `HostCallContext` indirection; the actual
// `#[host_iface(sync)]` methods above are thin dispatchers over the
// same `*_impl` logic in `session.rs`.  Downstream integration tests
// (`tests/*.rs`, `tiered.rs` unit tests) use these directly rather
// than reaching for the dispatch surface.
impl ExecutorchRuntimeHost {
    /// Load `.pte` bytes and return the fresh session's rep (u32).
    pub fn load_bytes(
        &self,
        program_bytes: Vec<u8>,
        delegate: Option<Delegate>,
    ) -> Result<u32, ExecutorchRuntimeError> {
        self.load_bytes_impl(program_bytes, delegate)
    }

    /// Tiered-VM single-region load; see [`Self::with_tvm_host`].
    pub fn load_by_handle(
        &self,
        region_handle: u64,
        len: u64,
        delegate: Option<Delegate>,
    ) -> Result<u32, ExecutorchRuntimeError> {
        self.load_by_handle_impl(region_handle, len, delegate)
    }

    /// Tiered-VM multi-region load; see [`Self::with_tvm_host`].
    pub fn load_by_handles(
        &self,
        handles: Vec<u64>,
        lens: Vec<u64>,
        delegate: Option<Delegate>,
    ) -> Result<u32, ExecutorchRuntimeError> {
        self.load_by_handles_impl(handles, lens, delegate)
    }

    /// Enumerate declared method names on the loaded program at `rep`.
    pub fn method_names(&self, rep: u32) -> Vec<String> {
        self.method_names_impl(rep)
    }

    /// Enumerate declared input names on the named method.
    pub fn input_names(
        &self,
        rep: u32,
        method: &str,
    ) -> Result<Vec<String>, ExecutorchRuntimeError> {
        self.input_names_impl(rep, method)
    }

    /// Enumerate declared output names on the named method.
    pub fn output_names(
        &self,
        rep: u32,
        method: &str,
    ) -> Result<Vec<String>, ExecutorchRuntimeError> {
        self.output_names_impl(rep, method)
    }

    /// Declared shape + dtype for each input in the named method.
    pub fn input_schemas(
        &self,
        rep: u32,
        method: &str,
    ) -> Result<Vec<TensorSchema>, ExecutorchRuntimeError> {
        self.input_schemas_impl(rep, method)
    }

    /// Declared shape + dtype for each output in the named method.
    pub fn output_schemas(
        &self,
        rep: u32,
        method: &str,
    ) -> Result<Vec<TensorSchema>, ExecutorchRuntimeError> {
        self.output_schemas_impl(rep, method)
    }

    /// Execute the named method with WIT-shaped named inputs; mirror
    /// of the `[method]session.run` dispatch target.
    pub fn run_named(
        &self,
        rep: u32,
        method: &str,
        inputs: Vec<NamedTensor>,
    ) -> Result<Vec<NamedTensor>, ExecutorchRuntimeError> {
        self.run_impl(rep, method, inputs)
    }

    /// Release the side-table entry (idempotent — no-op on an unknown rep).
    pub fn drop_session(&self, rep: u32) {
        self.drop_session_impl(rep);
    }
}
