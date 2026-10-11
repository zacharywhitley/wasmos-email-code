//! Abstraction-side satisfier for `host:tvm-runtime/runtime@0.1.0`.
//!
//! Sibling to [`crate::onnx`]. Same underlying
//! `inflect_tvm_kernel::HostSession` calls, same tensor
//! conversion (all six numeric arms wired via `TensorPayload` +
//! `GenericTensor`; `uint32` remains unsupported until the kernel
//! grows a matching arm — mirrors the wasmtime path), same failure
//! taxonomy — just installed via
//! `wasmos_runtime_api::HostImports::register_sync` instead of
//! wasmtime's `Linker::instance()`.
//!
//! ## Wire shape
//!
//! Mirror types [`TensorData`], [`Tensor`], and [`TvmRuntimeError`]
//! carry `#[derive(WitVariant / WitRecord)]` derives. Field names
//! use Rust snake_case; derives auto-kebab at wire time (e.g.
//! `float32` variant case, `internal-error` variant case, `tensor`
//! record type name).
//!
//! ## Resource lifecycle
//!
//! Same pattern as the ORT sibling — `[static]session.load(bytes)`
//! allocates a fresh rep, stashes the `inflect_tvm_kernel::HostSession`
//! in a per-instance `Mutex<HashMap<u32, TvmSessionState>>`, hands the
//! guest a [`Resource<TvmSessionResource>`]. Guest calls
//! `[method]session.run` route through `Resource::handle()` → rep →
//! side-table lookup. `[resource-drop]session` releases the entry
//! (dropping the kernel session releases the Relax VM handles + the
//! temp file backing the loaded `.so`).
//!
//! ## Tiered-VM tiered-load
//!
//! Basic-path handlers reject `[static]session.load-by-handle` and
//! `[static]session.load-by-handles` with a loud `internal-error`
//! naming [`HostTvmRuntime::with_tiered_vm`] as the migration target.
//! Consumers that need the tiered-load verbs enable them by calling
//! `HostTvmRuntime::new().with_tiered_vm(shared_tvm_host.clone())`;
//! the same handler then reads bytes out of tvm-wasm regions via
//! `BytesHost::read` + spool-loads through
//! `inflect_tvm_kernel::HostSession::load`, byte-for-byte equivalent
//! to the retired wasmtime `add_tvm_runtime_to_linker_with_tiered_vm`
//! path.

use std::collections::HashMap;
use std::sync::Mutex;

use inflect_tvm_kernel::{GenericTensor, HostSession, TensorPayload};
use tvm_core::Handle as TvmCoreHandle;
use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;
use tvm_wasmtime::SharedTvmHost;
use wasmos_runtime_api::{
    host_iface, HostCallContext, HostImports, HostResourceType, Resource, RuntimeError,
    RuntimeResult, WitRecord, WitVariant,
};

/// Canonical interface name the guest imports and this handler
/// registers under. Matches ADR-0004 Layer-1 versioning.
pub const INTERFACE_NAME: &str = "host:tvm-runtime/runtime@0.1.0";

// ── WIT mirror types ────────────────────────────────────────────────

/// Mirror of the WIT `host:tvm-runtime/runtime.tensor-data` variant.
/// Seven element-type arms (one more than the ORT sibling — the M14
/// follow-on added `uint32` for the WebGPU-encoder tokens path).
///
/// Wire coverage matches the wasmtime path: the six numeric arms
/// pass through `TensorPayload`; `uint32` returns `Unsupported` on
/// the WIT error side until `inflect_tvm_kernel::TensorPayload`
/// grows a matching variant (DLPack `code=1 bits=32` marshalling
/// lives there).
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TensorData {
    Float32(Vec<f32>),
    /// WIT: `float16(list<u16>)` — bit-repr; no native f16.
    Float16(Vec<u16>),
    Int32(Vec<i32>),
    Int64(Vec<i64>),
    Uint8(Vec<u8>),
    Int8(Vec<i8>),
    /// M14 follow-on: WebGPU encoder path token dtype. Unsupported
    /// at the kernel today — returns `Unsupported` at the boundary.
    Uint32(Vec<u32>),
}

/// Mirror of the WIT `host:tvm-runtime/runtime.tensor` record.
/// `shape` is batch-major little-endian (matches NumPy + DLPack);
/// scalar tensors have `shape: []` and a one-element `data` list.
///
/// Positional (not `named-tensor` like ORT): TVM's Relax VM `main`
/// takes positional inputs; name↔position mapping lives in the
/// wasm provider via `graph-io.json`.
#[derive(Debug, Clone, PartialEq, WitRecord)]
pub struct Tensor {
    pub shape: Vec<u32>,
    pub data: TensorData,
}

/// Mirror of the WIT `host:tvm-runtime/runtime.runtime-error`
/// variant. Same five arms as the wasmtime-bindgen path — kept as a
/// parallel type because bindgen-generated types can't carry
/// `#[derive(WitVariant)]`. Byte-identical shape to
/// [`crate::onnx::OrtRuntimeError`] but kept separate
/// because they live in different WIT packages.
#[derive(Debug, Clone, PartialEq, WitVariant)]
pub enum TvmRuntimeError {
    InvalidModel(String),
    InvalidInput(String),
    ExecutionFailed(String),
    Unsupported(String),
    InternalError(String),
}

/// `HostResourceType` marker for the WIT `session` resource.
/// Consumers accept `Resource<TvmSessionResource>` in handler
/// signatures; the `#[host_iface]` classifier routes it through
/// the `HostCallContext` typed-resource helpers.
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "host:tvm-runtime/runtime", name = "session")]
pub struct TvmSessionResource;

// ── Tensor conversion ─────────────────────────────────────────────

/// Mirror `Tensor` → kernel `GenericTensor`. All six numeric arms
/// pass through; `uint32` returns `Unsupported` because the kernel
/// hasn't grown that variant yet (DLPack `code=1 bits=32` follow-on).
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
                 (inflect-tvm-kernel::TensorPayload has no Uint32 arm); \
                 follow-up: plumb uint32 through the kernel + DLPack tag"
                    .to_string(),
            ));
        }
    };
    Ok(GenericTensor {
        shape: t.shape,
        data: payload,
    })
}

/// Kernel `GenericTensor` → mirror `Tensor`. Six arms round-trip
/// through `TensorPayload`; there is no reverse `Uint32` case
/// because the kernel doesn't produce `TensorPayload::Uint32`.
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

/// Kernel error → WIT error. Same mapping the wasmtime path uses.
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

// ── Session side-table state ──────────────────────────────────────

/// Per-rep session state. The kernel `HostSession` is `Option<>` so
/// `run` can `.take()` it out (kernel `HostSession::run` needs
/// `&mut self`), do the call, then put it back — matches the ORT
/// sibling + wasmtime path pattern.
struct TvmSessionState {
    session: Option<HostSession>,
}

struct HostTvmRuntimeInner {
    /// Monotonic rep allocator (starts at 1).
    next_rep: u32,
    sessions: HashMap<u32, TvmSessionState>,
    /// Optional Tiered VM (tvm-wasm) host. `Some` when the handler
    /// was constructed via [`HostTvmRuntime::with_tiered_vm`];
    /// `None` (the default) selects the basic path where the
    /// tiered-load verbs return a loud `internal-error`.
    tvm_host: Option<SharedTvmHost>,
}

// ── Handler ──────────────────────────────────────────────────────

/// Abstraction-side TVM satisfier. Owns the per-instance side table
/// (`Mutex<HashMap<u32, TvmSessionState>>`). `Send + Sync` because
/// [`wasmos_runtime_api::SyncHostCall`] requires it.
///
/// Two paths, one type: [`HostTvmRuntime::new`] gives the basic path
/// (`[static]session.load-by-handle` + `[static]session.load-by-handles`
/// return a loud `internal-error`). [`HostTvmRuntime::with_tiered_vm`]
/// upgrades that same handler with a [`SharedTvmHost`] clone; the
/// tiered-load verbs then read bytes out of tvm-wasm regions via
/// `BytesHost::read` and spool-load through
/// `inflect_tvm_kernel::HostSession::load` — byte-for-byte equivalent
/// to the retired wasmtime `add_tvm_runtime_to_linker_with_tiered_vm`
/// path. Consumers that never call the tiered-load verbs can stay on
/// [`HostTvmRuntime::new`].
///
/// Construct with [`Self::new`] (or `Default::default()`), optionally
/// chain [`Self::with_tiered_vm`], then register via [`Self::install_on`]
/// in the chained-imports style.
///
/// Consumer example (mirrors what a cognition `-wasmos-linked` crate
/// does after the ADR-0029 port lands — inflect specifically, which
/// is the only linked crate using TVM):
///
/// ```ignore
/// use wasmos_host_primitives::tvm::HostTvmRuntime;
/// use wasmos_runtime_api::HostImports;
///
/// // Basic path — session::load only:
/// let imports = HostTvmRuntime::new().install_on(HostImports::new());
///
/// // Tiered-VM path — session::load + session::load-by-handle(s):
/// let imports = HostTvmRuntime::new()
///     .with_tiered_vm(shared_tvm_host.clone())
///     .install_on(HostImports::new());
/// ```
pub struct HostTvmRuntime {
    inner: Mutex<HostTvmRuntimeInner>,
}

impl HostTvmRuntime {
    /// Construct a fresh handler with an empty session side table.
    /// The tiered-load verbs return a loud `internal-error` in this
    /// configuration; use [`Self::with_tiered_vm`] to enable them.
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(HostTvmRuntimeInner {
                next_rep: 1,
                sessions: HashMap::new(),
                tvm_host: None,
            }),
        }
    }

    /// Enable the Tiered-VM tiered-load path. `tvm_host` is a
    /// [`SharedTvmHost`] clone that shares the underlying
    /// `Arc<Mutex<...>>` with the rest of the host process. The
    /// handler's `[static]session.load-by-handle` /
    /// `[static]session.load-by-handles` methods will read bytes out
    /// of tvm-wasm regions via `BytesHost::read` on this handle
    /// instead of returning `internal("basic-path")`.
    ///
    /// Byte-for-byte equivalent to the retired wasmtime
    /// `add_tvm_runtime_to_linker_with_tiered_vm` path — same
    /// [`tvm_core::Handle::unpack`] null check, same u32/usize length
    /// guards, same [`inflect_tvm_kernel::HostSession::load`] spool
    /// path.
    ///
    /// Chainable with [`Self::new`] and [`Self::install_on`]:
    ///
    /// ```ignore
    /// HostTvmRuntime::new()
    ///     .with_tiered_vm(shared_tvm_host.clone())
    ///     .install_on(HostImports::new());
    /// ```
    pub fn with_tiered_vm(self, tvm_host: SharedTvmHost) -> Self {
        {
            let mut g = self.inner.lock().unwrap();
            g.tvm_host = Some(tvm_host);
        }
        self
    }

    /// Register `self` on `imports` under [`INTERFACE_NAME`].
    /// Returns the updated `HostImports` for chained registration.
    pub fn install_on(self, imports: HostImports) -> HostImports {
        imports.register_sync(INTERFACE_NAME, self)
    }
}

impl Default for HostTvmRuntime {
    fn default() -> Self {
        Self::new()
    }
}

#[host_iface(sync)]
impl HostTvmRuntime {
    /// `[static]session.load(module-bytes: list<u8>) -> result<session,
    /// runtime-error>` — load a Relax-VM compiled graph from raw
    /// `.so` bytes. Blocking; may take a fraction of a second for
    /// large models. Returns a `Resource<TvmSessionResource>` handle
    /// on success.
    ///
    /// Matches the WIT `static func` semantics — no `self_` param;
    /// allocates a fresh rep unconditionally.
    #[method("[static]session.load")]
    fn session_load(
        &self,
        _ctx: &mut HostCallContext<'_>,
        module_bytes: Vec<u8>,
    ) -> RuntimeResult<Result<Resource<TvmSessionResource>, TvmRuntimeError>> {
        let session = match HostSession::load(&module_bytes) {
            Ok(s) => s,
            Err(e) => return Ok(Err(kernel_err_to_wit(e))),
        };
        let mut g = self.inner.lock().unwrap();
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.sessions.insert(
            rep,
            TvmSessionState {
                session: Some(session),
            },
        );
        Ok(Ok(Resource::<TvmSessionResource>::from_raw(rep, true)))
    }

    /// `[static]session.load-by-handle(region_handle: u64, len: u64)`
    /// — the Tiered-VM tiered-load verb. When the handler was
    /// constructed via [`HostTvmRuntime::with_tiered_vm`], the
    /// region's bytes are read via `BytesHost::read` and spool-loaded
    /// through `inflect_tvm_kernel::HostSession::load` — byte-for-byte
    /// equivalent to the retired wasmtime
    /// `add_tvm_runtime_to_linker_with_tiered_vm` path. When the
    /// handler was constructed via [`HostTvmRuntime::new`] (no
    /// Tiered-VM wired), the call returns a loud `internal-error`
    /// naming [`HostTvmRuntime::with_tiered_vm`] as the migration
    /// target.
    #[method("[static]session.load-by-handle")]
    fn session_load_by_handle(
        &self,
        _ctx: &mut HostCallContext<'_>,
        region_handle: u64,
        len: u64,
    ) -> RuntimeResult<Result<Resource<TvmSessionResource>, TvmRuntimeError>> {
        // Snapshot the tvm_host handle under a short lock so we can
        // release the mutex before doing the (potentially large)
        // BytesHost::read + HostSession::load work.
        let mut tvm_host = match self.inner.lock().unwrap().tvm_host.clone() {
            Some(h) => h,
            None => {
                return Ok(Err(TvmRuntimeError::InternalError(
                    "session::load-by-handle: HostTvmRuntime is the basic-path \
                     abstraction handler (no Tiered-VM wired). Construct via \
                     HostTvmRuntime::new().with_tiered_vm(shared_tvm_host) to \
                     enable this path, or fall back to session::load(module-bytes)."
                        .to_string(),
                )));
            }
        };

        // Unpack twice — tvm_core's Handle for null-check + Debug,
        // then the WIT record shape BytesHost::read expects. The two
        // types are byte-identical but bindgen! generates its own
        // Handle so we translate field-by-field. Mirrors the retired
        // wasmtime path verbatim.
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
                     composition (docs/tvm-tiered-vm-integration-plan.md \
                     §Phase 4)",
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

        let session = match HostSession::load(&module_bytes) {
            Ok(s) => s,
            Err(e) => return Ok(Err(kernel_err_to_wit(e))),
        };
        let mut g = self.inner.lock().unwrap();
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.sessions.insert(
            rep,
            TvmSessionState {
                session: Some(session),
            },
        );
        Ok(Ok(Resource::<TvmSessionResource>::from_raw(rep, true)))
    }

    /// `[static]session.load-by-handles(handles: list<u64>, lens:
    /// list<u64>)` — multi-region composition (>4 GiB Relax-VM
    /// images). When the handler was constructed via
    /// [`HostTvmRuntime::with_tiered_vm`], bytes are concatenated
    /// across the N regions host-side, then fed to the same
    /// `HostSession::load` path as `load-by-handle`. When no
    /// Tiered-VM is wired, returns the same `internal-error` as
    /// `load-by-handle` above.
    #[method("[static]session.load-by-handles")]
    fn session_load_by_handles(
        &self,
        _ctx: &mut HostCallContext<'_>,
        handles: Vec<u64>,
        lens: Vec<u64>,
    ) -> RuntimeResult<Result<Resource<TvmSessionResource>, TvmRuntimeError>> {
        let mut tvm_host = match self.inner.lock().unwrap().tvm_host.clone() {
            Some(h) => h,
            None => {
                return Ok(Err(TvmRuntimeError::InternalError(
                    "session::load-by-handles: HostTvmRuntime is the basic-path \
                     abstraction handler (no Tiered-VM wired). Construct via \
                     HostTvmRuntime::new().with_tiered_vm(shared_tvm_host) to \
                     enable this path, or fall back to session::load(module-bytes)."
                        .to_string(),
                )));
            }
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
                "session::load-by-handles: both lists must be non-empty. \
                 Callers with a single region should use \
                 session::load-by-handle."
                    .to_string(),
            )));
        }

        // Sum lens up-front — bail if it doesn't fit in usize.
        let mut total: usize = 0;
        for &l in &lens {
            let l_us: usize = match usize::try_from(l) {
                Ok(v) => v,
                Err(_) => {
                    return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                        "session::load-by-handles: len {l} exceeds usize::MAX \
                         on this host"
                    ))));
                }
            };
            total = match total.checked_add(l_us) {
                Some(v) => v,
                None => {
                    return Ok(Err(TvmRuntimeError::InvalidInput(
                        "session::load-by-handles: sum of lens overflows \
                         usize — model too big for this host's address space"
                            .to_string(),
                    )));
                }
            };
        }

        let mut assembled = Vec::with_capacity(total);
        for (i, (&region_handle, &len)) in handles.iter().zip(lens.iter()).enumerate() {
            let core_handle = TvmCoreHandle::unpack(region_handle);
            if core_handle.is_null() {
                return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                    "session::load-by-handles: handles[{i}] unpacks to \
                     Handle::NULL — every element must be a live tvm-wasm \
                     allocation"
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
                        "session::load-by-handles: lens[{i}]={len} exceeds \
                         u32::MAX for a single region — split into \
                         additional list entries (each ≤ 4 GiB)"
                    ))));
                }
            };
            match TvmBytesHost::read(&mut tvm_host, wit_handle, len_u32) {
                Ok(v) => assembled.extend_from_slice(&v),
                Err(e) => {
                    return Ok(Err(TvmRuntimeError::InvalidInput(format!(
                        "session::load-by-handles: reading {len_u32} bytes at \
                         handles[{i}]={core_handle:?} failed: {e:?}"
                    ))));
                }
            }
        }

        let session = match HostSession::load(&assembled) {
            Ok(s) => s,
            Err(e) => return Ok(Err(kernel_err_to_wit(e))),
        };
        let mut g = self.inner.lock().unwrap();
        let rep = g.next_rep;
        g.next_rep = g.next_rep.wrapping_add(1);
        g.sessions.insert(
            rep,
            TvmSessionState {
                session: Some(session),
            },
        );
        Ok(Ok(Resource::<TvmSessionResource>::from_raw(rep, true)))
    }

    /// `[method]session.run(inputs: list<tensor>) -> result<list<tensor>,
    /// runtime-error>` — run the Relax VM `main` on positional inputs.
    ///
    /// Takes the kernel `HostSession` out of the side table via
    /// `Option::take()` while the kernel `run` executes, then puts it
    /// back — matches the ORT sibling's pattern.
    #[method("[method]session.run")]
    fn session_run(
        &self,
        _ctx: &mut HostCallContext<'_>,
        self_: Resource<TvmSessionResource>,
        inputs: Vec<Tensor>,
    ) -> RuntimeResult<Result<Vec<Tensor>, TvmRuntimeError>> {
        let rep = self_.handle();

        // Take the kernel session out under a short lock.
        let mut session = {
            let mut g = self.inner.lock().unwrap();
            let state = g.sessions.get_mut(&rep).ok_or_else(|| {
                RuntimeError::msg(format!("tvm-runtime: run on unknown session rep {rep}"))
            })?;
            match state.session.take() {
                Some(s) => s,
                None => {
                    return Ok(Err(TvmRuntimeError::InternalError(
                        "session inner missing — invariant broken (concurrent run?)".to_string(),
                    )));
                }
            }
        };

        // Helper: put the session back before returning.
        let put_back = |session: HostSession| {
            let mut g = self.inner.lock().unwrap();
            if let Some(state) = g.sessions.get_mut(&rep) {
                state.session = Some(session);
            }
        };

        // Convert positional inputs to kernel tensors. Preserve the
        // index in the error message on failure — matches the wasmtime
        // path's `format!("input #{i}: {s}")` shape.
        let mut kernel_inputs: Vec<GenericTensor> = Vec::with_capacity(inputs.len());
        for (i, t) in inputs.into_iter().enumerate() {
            match wit_to_kernel_tensor(t) {
                Ok(g) => kernel_inputs.push(g),
                Err(e) => {
                    put_back(session);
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

        put_back(session);
        Ok(converted)
    }

    /// `[resource-drop]session(rep)` — release the side-table entry.
    /// Dropping the stashed `HostSession` releases the Relax VM
    /// handles + the temp file backing the loaded `.so` (via the
    /// kernel's `Drop` impl).
    #[method("[resource-drop]session")]
    fn session_drop(
        &self,
        _ctx: &mut HostCallContext<'_>,
        rep: Resource<TvmSessionResource>,
    ) -> RuntimeResult<()> {
        let mut g = self.inner.lock().unwrap();
        g.sessions.remove(&rep.handle());
        Ok(())
    }
}

// ── Tests ─────────────────────────────────────────────────────────
//
// Same posture as the ORT sibling: cover mirror-type round trips,
// the interface registration, kernel↔WIT conversion, and the
// reachable failure branches (uint32 unsupported, load-by-handle
// basic-path stub). An end-to-end load-run cycle needs a real Relax
// VM `.so` fixture, which lives in the higher-level bench harnesses.

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use wasmos_runtime_api::{HostCallCtxImpl, SyncHostCall, Value};

    // ── Mirror-type derive round trips ────────────────────────────

    #[test]
    fn tensor_data_all_arms_round_trip() {
        use wasmos_runtime_api::WitBridge;
        for orig in [
            TensorData::Float32(vec![1.5, -2.0, 3.25]),
            TensorData::Float16(vec![0x3c00, 0x0000]),
            TensorData::Int32(vec![-1, 0, 42]),
            TensorData::Int64(vec![1, -1, i64::MAX]),
            TensorData::Uint8(vec![0, 128, 255]),
            TensorData::Int8(vec![-1, 0, 127]),
            TensorData::Uint32(vec![0, u32::MAX, 42]),
        ] {
            let v = orig.clone().to_value();
            let back = TensorData::from_value(v).expect("round trip");
            assert_eq!(back, orig);
        }
    }

    #[test]
    fn tensor_record_round_trips() {
        use wasmos_runtime_api::WitBridge;
        let orig = Tensor {
            shape: vec![1, 512],
            data: TensorData::Int64(vec![1, 2, 3, 4, 5]),
        };
        let v = orig.clone().to_value();
        let back = Tensor::from_value(v).expect("round trip");
        assert_eq!(back, orig);
    }

    #[test]
    fn runtime_error_all_arms_round_trip() {
        use wasmos_runtime_api::WitBridge;
        for orig in [
            TvmRuntimeError::InvalidModel("bad".into()),
            TvmRuntimeError::InvalidInput("bad".into()),
            TvmRuntimeError::ExecutionFailed("bad".into()),
            TvmRuntimeError::Unsupported("bad".into()),
            TvmRuntimeError::InternalError("bad".into()),
        ] {
            let v = orig.clone().to_value();
            let back = TvmRuntimeError::from_value(v).expect("round trip");
            assert_eq!(back, orig);
        }
    }

    #[test]
    fn runtime_error_wire_shape_uses_kebab_case() {
        use wasmos_runtime_api::WitBridge;
        for (orig, expected_discriminant) in [
            (TvmRuntimeError::InvalidModel("x".into()), "invalid-model"),
            (TvmRuntimeError::InvalidInput("x".into()), "invalid-input"),
            (
                TvmRuntimeError::ExecutionFailed("x".into()),
                "execution-failed",
            ),
            (TvmRuntimeError::Unsupported("x".into()), "unsupported"),
            (
                TvmRuntimeError::InternalError("x".into()),
                "internal-error",
            ),
        ] {
            let v = orig.to_value();
            match v {
                Value::Variant {
                    discriminant,
                    payload: _,
                } => assert_eq!(discriminant, expected_discriminant),
                other => panic!("expected Variant, got {other:?}"),
            }
        }
    }

    // ── Kernel↔WIT conversion ────────────────────────────────────

    #[test]
    fn wit_to_kernel_all_supported_arms() {
        use inflect_tvm_kernel::TensorPayload as TP;
        // Verify each supported WIT arm maps to the correct
        // TensorPayload arm.
        let cases: Vec<(TensorData, fn(&TP) -> bool)> = vec![
            (
                TensorData::Float32(vec![1.0]),
                (|p| matches!(p, TP::Float32(v) if v == &vec![1.0])) as fn(&TP) -> bool,
            ),
            (
                TensorData::Float16(vec![0x3c00]),
                |p| matches!(p, TP::Float16(v) if v == &vec![0x3c00u16]),
            ),
            (
                TensorData::Int32(vec![-1]),
                |p| matches!(p, TP::Int32(v) if v == &vec![-1i32]),
            ),
            (
                TensorData::Int64(vec![i64::MAX]),
                |p| matches!(p, TP::Int64(v) if v == &vec![i64::MAX]),
            ),
            (
                TensorData::Uint8(vec![255]),
                |p| matches!(p, TP::Uint8(v) if v == &vec![255u8]),
            ),
            (
                TensorData::Int8(vec![-1]),
                |p| matches!(p, TP::Int8(v) if v == &vec![-1i8]),
            ),
        ];
        for (data, check) in cases {
            let t = Tensor {
                shape: vec![1],
                data,
            };
            let g = wit_to_kernel_tensor(t).expect("convert");
            assert!(check(&g.data), "unexpected TensorPayload: {:?}", g.data);
        }
    }

    #[test]
    fn wit_to_kernel_uint32_returns_unsupported() {
        let t = Tensor {
            shape: vec![3],
            data: TensorData::Uint32(vec![1, 2, 3]),
        };
        match wit_to_kernel_tensor(t) {
            Err(TvmRuntimeError::Unsupported(msg)) => {
                assert!(msg.contains("uint32"), "msg={msg}");
                assert!(msg.contains("TensorPayload"), "msg={msg}");
            }
            other => panic!("expected Unsupported, got {other:?}"),
        }
    }

    #[test]
    fn kernel_to_wit_round_trip_via_wit_to_kernel() {
        use wasmos_runtime_api::WitBridge;
        let orig = Tensor {
            shape: vec![2, 3],
            data: TensorData::Float32(vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0]),
        };
        // wit → kernel → wit → Value → wit — proves each conversion
        // hop preserves shape + payload.
        let g = wit_to_kernel_tensor(orig.clone()).expect("wit→kernel");
        let back = kernel_to_wit_tensor(g);
        assert_eq!(back, orig);
        let v = back.to_value();
        let back2 = Tensor::from_value(v).expect("Value round trip");
        assert_eq!(back2, orig);
    }

    #[test]
    fn kernel_err_maps_to_wit_arms() {
        use inflect_tvm_kernel::GenericInferenceError as K;
        assert!(matches!(
            kernel_err_to_wit(K::ModelNotFound("x".into())),
            TvmRuntimeError::InvalidModel(_)
        ));
        assert!(matches!(
            kernel_err_to_wit(K::UnknownGraph("x".into())),
            TvmRuntimeError::InvalidInput(_)
        ));
        assert!(matches!(
            kernel_err_to_wit(K::InvalidInput("x".into())),
            TvmRuntimeError::InvalidInput(_)
        ));
        assert!(matches!(
            kernel_err_to_wit(K::ExecutionFailed("x".into())),
            TvmRuntimeError::ExecutionFailed(_)
        ));
        assert!(matches!(
            kernel_err_to_wit(K::Unsupported("x".into())),
            TvmRuntimeError::Unsupported(_)
        ));
    }

    // ── Dispatch surface (without a live kernel session) ─────────

    /// Same stub ctx pattern as the ORT sibling — synthetic
    /// (store_id, handle_id) → rep mapping.
    #[derive(Default)]
    struct StubCtxState {
        reps: HashMap<(u64, u64), u32>,
        next_handle: u64,
    }

    struct StubCtx {
        state: Arc<std::sync::Mutex<StubCtxState>>,
    }

    impl HostCallCtxImpl for StubCtx {
        fn new_host_resource(
            &mut self,
            _iface: &str,
            _res: &str,
            rep: u32,
        ) -> RuntimeResult<Value> {
            let mut s = self.state.lock().unwrap();
            let handle_id = s.next_handle;
            s.next_handle += 1;
            let store_id = 0xBEEFu64;
            s.reps.insert((store_id, handle_id), rep);
            Ok(Value::Resource {
                store_id,
                handle_id,
            })
        }
        fn resource_rep(&mut self, value: &Value) -> RuntimeResult<u32> {
            let Value::Resource {
                store_id,
                handle_id,
            } = value
            else {
                return Err(RuntimeError::msg(format!(
                    "stub resource_rep: expected Value::Resource, got {value:?}"
                )));
            };
            let s = self.state.lock().unwrap();
            s.reps
                .get(&(*store_id, *handle_id))
                .copied()
                .ok_or_else(|| {
                    RuntimeError::msg(format!(
                        "stub resource_rep: no rep for (store_id={store_id}, handle_id={handle_id})"
                    ))
                })
        }
    }

    fn ctx<'a>(state: &Arc<std::sync::Mutex<StubCtxState>>) -> HostCallContext<'a> {
        let boxed: &'a mut StubCtx = Box::leak(Box::new(StubCtx {
            state: Arc::clone(state),
        }));
        HostCallContext::new(boxed)
    }

    #[test]
    fn install_registers_the_interface() {
        let imports = HostTvmRuntime::new().install_on(HostImports::new());
        assert!(
            imports.get(INTERFACE_NAME).is_some(),
            "abstraction handler should register under {INTERFACE_NAME}"
        );
    }

    #[test]
    fn load_by_handle_basic_path_returns_internal_error() {
        let handler = HostTvmRuntime::new();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        let out = handler
            .call(
                &mut c,
                "[static]session.load-by-handle",
                vec![Value::U64(0x1234), Value::U64(128)],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: Some(inner),
                } => {
                    assert_eq!(discriminant, "internal-error");
                    match inner.as_ref() {
                        Value::String(msg) => {
                            assert!(msg.contains("basic-path"), "msg={msg}");
                            assert!(msg.contains("Tiered-VM"), "msg={msg}");
                            assert!(msg.contains("with_tiered_vm"), "msg={msg}");
                        }
                        other => panic!("expected String payload, got {other:?}"),
                    }
                }
                other => panic!("expected internal-error variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(Some(Variant))), got {other:?}"),
        }
    }

    #[test]
    fn load_by_handles_basic_path_returns_internal_error() {
        let handler = HostTvmRuntime::new();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        let out = handler
            .call(
                &mut c,
                "[static]session.load-by-handles",
                vec![
                    Value::List(vec![Value::U64(1), Value::U64(2)]),
                    Value::List(vec![Value::U64(100), Value::U64(200)]),
                ],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: Some(_),
                } => assert_eq!(discriminant, "internal-error"),
                other => panic!("expected internal-error variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(Some(...))), got {other:?}"),
        }
    }

    #[test]
    fn on_resource_drop_missing_entry_is_noop() {
        let handler = HostTvmRuntime::new();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        handler
            .on_resource_drop(&mut c, "session", 4242)
            .expect("drop of unknown rep should succeed");
    }

    // ── Tiered-VM path (with_tiered_vm) reachable failure branches ─────
    //
    // Mirrors the wasmtime path's coverage in `crate::tvm` tests: the
    // load-success arm still needs a real Relax-VM `.so` (deferred to
    // the higher-level bench harnesses), so these tests cover every
    // pre-`HostSession::load` branch — null handle, oversize len,
    // length mismatch, empty lists.

    fn tiered_handler() -> HostTvmRuntime {
        HostTvmRuntime::new().with_tiered_vm(SharedTvmHost::new())
    }

    #[test]
    fn tiered_load_by_handle_null_handle_rejected() {
        let handler = tiered_handler();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        let out = handler
            .call(
                &mut c,
                "[static]session.load-by-handle",
                vec![Value::U64(0), Value::U64(128)],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: Some(inner),
                } => {
                    assert_eq!(discriminant, "invalid-input");
                    match inner.as_ref() {
                        Value::String(msg) => {
                            assert!(msg.contains("Handle::NULL"), "msg={msg}");
                        }
                        other => panic!("expected String payload, got {other:?}"),
                    }
                }
                other => panic!("expected invalid-input variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(Some(Variant))), got {other:?}"),
        }
    }

    #[test]
    fn tiered_load_by_handle_oversize_len_rejected() {
        let handler = tiered_handler();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        // Non-null handle bits, but len > u32::MAX so we bail on the
        // usize/u32 check before any region read is attempted.
        let non_null_handle: u64 = 0x0000_0001_0000_0001;
        let oversize: u64 = u64::from(u32::MAX) + 1;
        let out = handler
            .call(
                &mut c,
                "[static]session.load-by-handle",
                vec![Value::U64(non_null_handle), Value::U64(oversize)],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: Some(inner),
                } => {
                    assert_eq!(discriminant, "invalid-input");
                    match inner.as_ref() {
                        Value::String(msg) => {
                            assert!(msg.contains("u32::MAX"), "msg={msg}");
                            assert!(msg.contains("load-by-handles"), "msg={msg}");
                        }
                        other => panic!("expected String payload, got {other:?}"),
                    }
                }
                other => panic!("expected invalid-input variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(Some(Variant))), got {other:?}"),
        }
    }

    #[test]
    fn tiered_load_by_handles_length_mismatch_rejected() {
        let handler = tiered_handler();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        let out = handler
            .call(
                &mut c,
                "[static]session.load-by-handles",
                vec![
                    Value::List(vec![Value::U64(1), Value::U64(2)]),
                    Value::List(vec![Value::U64(10)]),
                ],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: Some(inner),
                } => {
                    assert_eq!(discriminant, "invalid-input");
                    match inner.as_ref() {
                        Value::String(msg) => {
                            assert!(msg.contains("handles.len()=2"), "msg={msg}");
                            assert!(msg.contains("lens.len()=1"), "msg={msg}");
                        }
                        other => panic!("expected String payload, got {other:?}"),
                    }
                }
                other => panic!("expected invalid-input variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(Some(Variant))), got {other:?}"),
        }
    }

    #[test]
    fn tiered_load_by_handles_empty_rejected() {
        let handler = tiered_handler();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        let out = handler
            .call(
                &mut c,
                "[static]session.load-by-handles",
                vec![Value::List(vec![]), Value::List(vec![])],
            )
            .expect("dispatch");
        match out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant {
                    discriminant,
                    payload: Some(inner),
                } => {
                    assert_eq!(discriminant, "invalid-input");
                    match inner.as_ref() {
                        Value::String(msg) => {
                            assert!(msg.contains("non-empty"), "msg={msg}");
                        }
                        other => panic!("expected String payload, got {other:?}"),
                    }
                }
                other => panic!("expected invalid-input variant, got {other:?}"),
            },
            other => panic!("expected Result(Err(Some(Variant))), got {other:?}"),
        }
    }

    #[test]
    fn with_tiered_vm_upgrades_basic_handler() {
        // Sanity: basic HostTvmRuntime rejects load-by-handle with
        // internal-error; the same handler upgraded via
        // `with_tiered_vm` now returns invalid-input on the null
        // handle branch (proving the tiered path is now active).
        let basic = HostTvmRuntime::new();
        let state = Arc::new(std::sync::Mutex::new(StubCtxState::default()));
        let mut c = ctx(&state);
        let basic_out = basic
            .call(
                &mut c,
                "[static]session.load-by-handle",
                vec![Value::U64(0), Value::U64(0)],
            )
            .expect("basic dispatch");
        match basic_out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant { discriminant, .. } => {
                    assert_eq!(discriminant, "internal-error");
                }
                other => panic!("basic: expected variant, got {other:?}"),
            },
            other => panic!("basic: expected Result(Err(Some(...))), got {other:?}"),
        }

        let tiered = HostTvmRuntime::new().with_tiered_vm(SharedTvmHost::new());
        let tiered_out = tiered
            .call(
                &mut c,
                "[static]session.load-by-handle",
                vec![Value::U64(0), Value::U64(0)],
            )
            .expect("tiered dispatch");
        match tiered_out.as_slice() {
            [Value::Result(Err(Some(payload)))] => match payload.as_ref() {
                Value::Variant { discriminant, .. } => {
                    // Tiered path routes past the internal-error gate;
                    // null-handle rejection lands under invalid-input.
                    assert_eq!(discriminant, "invalid-input");
                }
                other => panic!("tiered: expected variant, got {other:?}"),
            },
            other => panic!("tiered: expected Result(Err(Some(...))), got {other:?}"),
        }
    }
}
