//! ADR-0029 abstraction-side satisfier for
//! `host:tvm-runtime/runtime@0.1.0`.
//!
//! Migrated 2026-10-11 (Session 1 of the cognition ADR-0029 arc,
//! TVM half) from `wasmtime::component::bindgen!` to
//! `wasmos_runtime_api`'s `#[host_iface(sync)]` seam. The two
//! `add_tvm_runtime_to_linker` free-function helpers remain for
//! raw-wasmtime consumers but now install the abstraction
//! handler via `wasmos_runtime_select::sync_bridge_resource::
//! install_host_call` — their signatures gain `(engine,
//! component)` parameters mirroring Slice-2A/2B precedent.

use std::collections::HashMap;
use std::sync::Mutex;

use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitRecord, WitVariant,
};

use inflect_tvm_kernel::{GenericTensor, HostSession, TensorPayload};

// Re-export the tvm-wasmtime machinery for the tiered-VM path.
use tvm_core::Handle as TvmCoreHandle;
use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;
use tvm_wasmtime::SharedTvmHost;

/// Canonical interface name the guest imports and this handler
/// registers under.
pub const INTERFACE_NAME: &str = "host:tvm-runtime/runtime@0.1.0";

// ── WIT mirror types ───────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TensorData {
    Float32(Vec<f32>),
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
    Uint32(Vec<u32>),
}

#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TvmRuntimeError {
    InvalidModel(String),
    InvalidInput(String),
    ExecutionFailed(String),
    Unsupported(String),
    InternalError(String),
}

// Legacy module alias so existing bindgen-style call-sites still
// compile against `w48::tvm::runtime::*` while they migrate.
pub mod runtime {
    pub use super::{Tensor, TensorData, TvmRuntimeError as RuntimeError};
}

// ── Resource marker + handler ──────────────────────────────────

/// `HostResourceType` marker for the WIT `session` resource. The
/// real `HostSession` from `inflect_tvm_kernel` lives in the
/// handler's side-table keyed by rep.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "host:tvm-runtime/runtime", name = "session")]
pub struct TvmHostSession;

struct SessionEntry {
    inner: Option<HostSession>,
}

struct Inner {
    next_rep: u32,
    sessions: HashMap<u32, SessionEntry>,
    /// Tiered-VM host handle when the handler was constructed via
    /// `TvmRuntimeHost::with_tiered_vm(...)`. `load-by-handle` /
    /// `load-by-handles` return a loud internal-error when this is
    /// `None` (same as pre-migration shape).
    tiered_vm_host: Option<SharedTvmHost>,
}

/// Abstraction-side satisfier for [`INTERFACE_NAME`]. Owns the
/// per-instance side table of loaded Relax-VM sessions.
pub struct TvmRuntimeHost {
    inner: Mutex<Inner>,
}

impl Default for TvmRuntimeHost {
    fn default() -> Self {
        Self::new()
    }
}

impl TvmRuntimeHost {
    /// Fresh handler without the Tiered-VM path. `load-by-handle`
    /// and `load-by-handles` surface an internal-error pointing at
    /// [`Self::with_tiered_vm`] as the opt-in.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                sessions: HashMap::new(),
                tiered_vm_host: None,
            }),
        }
    }

    /// Fresh handler wired to a Tiered-VM host (tvm-wasm's
    /// `SharedTvmHost`), enabling the handle-based load paths.
    pub fn with_tiered_vm(tiered_vm_host: SharedTvmHost) -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_rep: 1,
                sessions: HashMap::new(),
                tiered_vm_host: Some(tiered_vm_host),
            }),
        }
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

#[host_iface(sync)]
impl TvmRuntimeHost {
    /// `[static]session.load(module-bytes) -> result<session, runtime-error>`.
    #[method("[static]session.load")]
    fn session_load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        module_bytes: Vec<u8>,
    ) -> RuntimeResult<Result<Resource<TvmHostSession>, TvmRuntimeError>> {
        match HostSession::load(&module_bytes) {
            Ok(session) => Ok(Ok(self.push_session(session))),
            Err(e) => Ok(Err(kernel_err_to_wit(e))),
        }
    }

    /// `[static]session.load-by-handle(region-handle, len)
    ///   -> result<session, runtime-error>` — Tiered-VM
    /// handle-based load. Only wired when the handler was built
    /// via [`TvmRuntimeHost::with_tiered_vm`].
    #[method("[static]session.load-by-handle")]
    fn session_load_by_handle(
        &self,
        _ctx: &mut HostCallContext<'_>,
        region_handle: u64,
        len: u64,
    ) -> RuntimeResult<Result<Resource<TvmHostSession>, TvmRuntimeError>> {
        let mut tvm_host = match self.take_tiered_vm_or_err("session::load-by-handle") {
            Ok(h) => h,
            Err(e) => return Ok(Err(e)),
        };
        let core_handle = TvmCoreHandle::unpack(region_handle);
        if core_handle.is_null() {
            return Ok(Err(TvmRuntimeError::InvalidInput(
                "session::load-by-handle: region_handle unpacks to \
                 Handle::NULL (region_id=0 generation=0 offset=0). \
                 Callers must pass a handle produced by a live tvm-wasm \
                 allocation."
                    .to_string(),
            )));
        }
        let wit_handle = TvmWitHandle {
            region_id: core_handle.region_id,
            generation: core_handle.generation,
            offset: core_handle.offset,
        };
        let len_u32: u32 = match u32::try_from(len) {
            Ok(v) => v,
            Err(_) => {
                return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                    "session::load-by-handle: single-region len {len} \
                     exceeds u32::MAX ({} bytes) — >4 GiB Relax-VM \
                     images need session::load-by-handles for multi-region \
                     composition",
                    u32::MAX
                ))));
            }
        };
        let module_bytes = match TvmBytesHost::read(&mut tvm_host, wit_handle, len_u32) {
            Ok(v) => v,
            Err(e) => {
                return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                    "session::load-by-handle: reading {len_u32} bytes at \
                     {core_handle:?} from tvm-wasm region failed: {e:?}"
                ))));
            }
        };
        match HostSession::load(&module_bytes) {
            Ok(session) => Ok(Ok(self.push_session(session))),
            Err(e) => Ok(Err(kernel_err_to_wit(e))),
        }
    }

    /// `[static]session.load-by-handles(handles, lens)
    ///   -> result<session, runtime-error>`.
    #[method("[static]session.load-by-handles")]
    fn session_load_by_handles(
        &self,
        _ctx: &mut HostCallContext<'_>,
        handles: Vec<u64>,
        lens: Vec<u64>,
    ) -> RuntimeResult<Result<Resource<TvmHostSession>, TvmRuntimeError>> {
        let mut tvm_host = match self.take_tiered_vm_or_err("session::load-by-handles") {
            Ok(h) => h,
            Err(e) => return Ok(Err(e)),
        };
        if handles.len() != lens.len() {
            return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                "session::load-by-handles: handles.len()={} != lens.len()={}",
                handles.len(),
                lens.len(),
            ))));
        }
        if handles.is_empty() {
            return Ok(Err(TvmRuntimeError::InvalidInput(
                "session::load-by-handles: both lists must be non-empty."
                    .to_string(),
            )));
        }
        let mut total: usize = 0;
        for &l in &lens {
            let l_us: usize = match usize::try_from(l) {
                Ok(v) => v,
                Err(_) => {
                    return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                        "session::load-by-handles: len {l} exceeds usize::MAX"
                    ))));
                }
            };
            total = match total.checked_add(l_us) {
                Some(v) => v,
                None => {
                    return Ok(Err(TvmRuntimeError::InvalidInput(
                        "session::load-by-handles: sum of lens overflows usize".to_string(),
                    )));
                }
            };
        }
        let mut assembled = Vec::with_capacity(total);
        for (i, (&region_handle, &len)) in handles.iter().zip(lens.iter()).enumerate() {
            let core_handle = TvmCoreHandle::unpack(region_handle);
            if core_handle.is_null() {
                return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                    "session::load-by-handles: handles[{i}] unpacks to Handle::NULL"
                ))));
            }
            let wit_handle = TvmWitHandle {
                region_id: core_handle.region_id,
                generation: core_handle.generation,
                offset: core_handle.offset,
            };
            let len_u32: u32 = match u32::try_from(len) {
                Ok(v) => v,
                Err(_) => {
                    return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                        "session::load-by-handles: lens[{i}]={len} exceeds u32::MAX"
                    ))));
                }
            };
            match TvmBytesHost::read(&mut tvm_host, wit_handle, len_u32) {
                Ok(v) => assembled.extend_from_slice(&v),
                Err(e) => {
                    return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                        "session::load-by-handles: reading handles[{i}]={core_handle:?} failed: {e:?}"
                    ))));
                }
            }
        }
        match HostSession::load(&assembled) {
            Ok(session) => Ok(Ok(self.push_session(session))),
            Err(e) => Ok(Err(kernel_err_to_wit(e))),
        }
    }

    /// `[method]session.run(inputs) -> result<list<tensor>, runtime-error>`.
    #[method("[method]session.run")]
    fn session_run(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<TvmHostSession>,
        inputs: Vec<Tensor>,
    ) -> RuntimeResult<Result<Vec<Tensor>, TvmRuntimeError>> {
        let rep = self_.handle();
        let mut g = self.inner.lock().unwrap();
        let entry = match g.sessions.get_mut(&rep) {
            Some(e) => e,
            None => {
                return Ok(Err(TvmRuntimeError::InternalError(format!(
                    "tvm-runtime: run() on unknown session rep {rep}"
                ))));
            }
        };
        let mut session = match entry.inner.take() {
            Some(s) => s,
            None => {
                return Ok(Err(TvmRuntimeError::InternalError(
                    "session inner missing — invariant broken".to_string(),
                )));
            }
        };
        drop(g);

        let mut kernel_inputs: Vec<GenericTensor> = Vec::with_capacity(inputs.len());
        for (i, t) in inputs.into_iter().enumerate() {
            match wit_to_kernel_tensor(t) {
                Ok(gt) => kernel_inputs.push(gt),
                Err(e) => {
                    // Put session back on error.
                    let mut g = self.inner.lock().unwrap();
                    if let Some(ent) = g.sessions.get_mut(&rep) {
                        ent.inner = Some(session);
                    }
                    return Ok(Err(match e {
                        TvmRuntimeError::InvalidInput(s) => {
                            TvmRuntimeError::InvalidInput(format!("input #{i}: {s}"))
                        }
                        other => other,
                    }));
                }
            }
        }

        let converted: Result<Vec<Tensor>, TvmRuntimeError> = match session.run(kernel_inputs) {
            Ok(outputs) => Ok(outputs.into_iter().map(kernel_to_wit_tensor).collect()),
            Err(e) => Err(kernel_err_to_wit(e)),
        };

        // Restore the session.
        let mut g = self.inner.lock().unwrap();
        if let Some(ent) = g.sessions.get_mut(&rep) {
            ent.inner = Some(session);
        }
        Ok(converted)
    }

    /// `[resource-drop]session(rep)` — release the side-table entry.
    #[method("[resource-drop]session")]
    fn session_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<TvmHostSession>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().unwrap();
        g.sessions.remove(&rep.handle());
        Ok(())
    }
}

impl TvmRuntimeHost {
    fn push_session(&self, session: HostSession) -> Resource<TvmHostSession> {
        let mut g = self.inner.lock().unwrap();
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.sessions.insert(rep, SessionEntry { inner: Some(session) });
        Resource::<TvmHostSession>::from_raw(rep, true)
    }

    fn take_tiered_vm_or_err(&self, verb: &str) -> Result<SharedTvmHost, TvmRuntimeError> {
        let g = self.inner.lock().unwrap();
        match g.tiered_vm_host.as_ref() {
            Some(h) => Ok(h.clone()),
            None => Err(TvmRuntimeError::InternalError(format!(
                "{verb}: handler was built via TvmRuntimeHost::new (no \
                 Tiered-VM host wired). Re-build via TvmRuntimeHost::\
                 with_tiered_vm to enable this path, or fall back to \
                 session::load(module-bytes)."
            ))),
        }
    }
}

// ── Tensor conversion helpers ──────────────────────────────────

fn wit_to_kernel_tensor(t: Tensor) -> Result<GenericTensor, TvmRuntimeError> {
    let payload = match t.data {
        TensorData::Float32(v) => TensorPayload::Float32(v),
        TensorData::Float16(v) => TensorPayload::Float16(v),
        TensorData::Int32(v) => TensorPayload::Int32(v),
        TensorData::Int64(v) => TensorPayload::Int64(v),
        TensorData::Uint8(v) => TensorPayload::Uint8(v),
        TensorData::Int8(v) => TensorPayload::Int8(v),
        TensorData::Uint32(_) => {
            return Err(TvmRuntimeError::Unsupported(
                "uint32 tensors not yet mapped through wasmos-host-primitives \
                 (inflect-tvm-kernel::TensorPayload has no Uint32 arm)"
                    .to_string(),
            ));
        }
    };
    Ok(GenericTensor {
        shape: t.shape,
        data: payload,
    })
}

fn kernel_to_wit_tensor(t: GenericTensor) -> Tensor {
    let data = match t.data {
        TensorPayload::Float32(v) => TensorData::Float32(v),
        TensorPayload::Float16(v) => TensorData::Float16(v),
        TensorPayload::Int32(v) => TensorData::Int32(v),
        TensorPayload::Int64(v) => TensorData::Int64(v),
        TensorPayload::Uint8(v) => TensorData::Uint8(v),
        TensorPayload::Int8(v) => TensorData::Int8(v),
    };
    Tensor {
        shape: t.shape,
        data,
    }
}

fn kernel_err_to_wit(e: inflect_tvm_kernel::GenericInferenceError) -> TvmRuntimeError {
    use inflect_tvm_kernel::GenericInferenceError as K;
    match e {
        K::ModelNotFound(s) => TvmRuntimeError::InvalidModel(s),
        K::UnknownGraph(s) => TvmRuntimeError::InvalidInput(s),
        K::InvalidInput(s) => TvmRuntimeError::InvalidInput(s),
        K::ExecutionFailed(s) => TvmRuntimeError::ExecutionFailed(s),
        K::Unsupported(s) => TvmRuntimeError::Unsupported(s),
    }
}

// Suppress RuntimeError unused-import warning when the tests
// aren't being compiled.
#[allow(dead_code)]
fn _retain_runtime_error_import() -> RuntimeError {
    RuntimeError::msg("unused")
}
