// Native `host:tvm-runtime/runtime@0.1.0` implementation, wasmtime 47
// flavour. Sibling to `crate::onnx` — same shape (single `resource
// session`, sessions live in a wasmtime resource table the consumer
// owns), different Layer-1 primitive on the C++ edge (TVM's Relax VM
// via `inflect-tvm-kernel::HostSession` instead of ORT's `Session::run`).
//
// Design invariants inherited from the pre-extraction copy at
// `crates/inflect-component-wasmos-host/src/host/tvm_runtime.rs`:
//
//   - One `resource session` per loaded Relax-VM `.so`, matching TVM's
//     `ffi.Module.load_from_file.so` + `vm_load_executable` chain.
//     Providers that compose multiple graphs into a "model bundle"
//     hold multiple session handles.
//   - `session::run` is positional (list<tensor> in/out) not named;
//     TVM's Relax VM `main` takes positional inputs. Name↔position
//     mapping lives in the wasm provider via `graph-io.json`; this
//     Layer-1 primitive stays generic.
//   - Tensor conversion is `host:tvm-runtime` <-> `inflect-tvm-
//     kernel::GenericTensor`; smaller than the M5 kernel's translation
//     because there is no bundle assembly at this layer.

use wasmtime::component::{HasData, Linker, Resource, ResourceTable};

use inflect_tvm_kernel::{GenericTensor, HostSession, TensorPayload};

// Same `interfaces:` mode as the ONNX sibling; see `crate::onnx` for
// the rationale on why this generates just the interface's Rust
// surface and lets consumers keep their own world bindgen.
wasmtime::component::bindgen!({
    path: "../../wit",
    interfaces: "import host:tvm-runtime/runtime@0.1.0;",
    with: {
        "host:tvm-runtime/runtime.session": crate::tvm::TvmHostSession,
    },
    imports: { default: trappable },
});

pub use host::tvm_runtime::runtime;

/// Backing store for one imported `host:tvm-runtime/runtime.session`
/// resource. Owns the underlying `inflect-tvm-kernel::HostSession`.
/// Dropping the outer resource (via `HostSession::drop` below) drops
/// this struct, which drops the kernel session, which discharges the
/// Relax VM handles and the temp file backing the loaded `.so`.
pub struct TvmHostSession {
    /// Option so `session.run` can take `&mut HostSession` via
    /// `.take()` — same idiom as `OrtSession::inner`. Put back before
    /// returning; `run` is the only mutating call.
    inner: Option<HostSession>,
}

impl TvmHostSession {
    fn new(session: HostSession) -> Self {
        Self {
            inner: Some(session),
        }
    }
}

// ── tensor conversion ──────────────────────────────────────────────────

fn wit_to_kernel_tensor(t: runtime::Tensor) -> Result<GenericTensor, runtime::RuntimeError> {
    let payload = match t.data {
        runtime::TensorData::Float32(v) => TensorPayload::Float32(v),
        runtime::TensorData::Float16(v) => TensorPayload::Float16(v),
        runtime::TensorData::Int32(v) => TensorPayload::Int32(v),
        runtime::TensorData::Int64(v) => TensorPayload::Int64(v),
        runtime::TensorData::Uint8(v) => TensorPayload::Uint8(v),
        runtime::TensorData::Int8(v) => TensorPayload::Int8(v),
        // M14 follow-up: `host:tvm-runtime` declares a `uint32` arm on
        // `tensor-data` for the WebGPU-encoder tokens path, but
        // `inflect-tvm-kernel::TensorPayload` has not grown a matching
        // variant yet (the DLPack marshalling for `code=1 bits=32` lives
        // at that layer). Reject here rather than silently dropping to
        // an approximate arm; the follow-up landing extends
        // `TensorPayload` and its DLPack tag emission end-to-end.
        runtime::TensorData::Uint32(_) => {
            return Err(runtime::RuntimeError::Unsupported(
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

fn kernel_to_wit_tensor(t: GenericTensor) -> runtime::Tensor {
    let data = match t.data {
        TensorPayload::Float32(v) => runtime::TensorData::Float32(v),
        TensorPayload::Float16(v) => runtime::TensorData::Float16(v),
        TensorPayload::Int32(v) => runtime::TensorData::Int32(v),
        TensorPayload::Int64(v) => runtime::TensorData::Int64(v),
        TensorPayload::Uint8(v) => runtime::TensorData::Uint8(v),
        TensorPayload::Int8(v) => runtime::TensorData::Int8(v),
    };
    runtime::Tensor {
        shape: t.shape,
        data,
    }
}

fn kernel_err_to_wit(e: inflect_tvm_kernel::GenericInferenceError) -> runtime::RuntimeError {
    use inflect_tvm_kernel::GenericInferenceError as K;
    match e {
        K::ModelNotFound(s) => runtime::RuntimeError::InvalidModel(s),
        K::UnknownGraph(s) => runtime::RuntimeError::InvalidInput(s),
        K::InvalidInput(s) => runtime::RuntimeError::InvalidInput(s),
        K::ExecutionFailed(s) => runtime::RuntimeError::ExecutionFailed(s),
        K::Unsupported(s) => runtime::RuntimeError::Unsupported(s),
    }
}

// ── host trait impls, keyed to `ResourceTable` ─────────────────────────

impl runtime::Host for ResourceTable {}

impl runtime::HostSession for ResourceTable {
    fn load(
        &mut self,
        module_bytes: Vec<u8>,
    ) -> wasmtime::Result<Result<Resource<TvmHostSession>, runtime::RuntimeError>> {
        let session = match HostSession::load(&module_bytes) {
            Ok(s) => s,
            Err(e) => return Ok(Err(kernel_err_to_wit(e))),
        };

        let res = self.push(TvmHostSession::new(session))?;
        Ok(Ok(res))
    }

    // ── Tiered-load fallthrough for the no-Tiered-VM linker path ────
    //
    // The `add_tvm_runtime_to_linker` helper below wires the linker
    // via `HasData` = `&mut ResourceTable` — no `SharedTvmHost` in
    // scope, so the tiered-load verbs return a loud internal-error
    // pointing at `add_tvm_runtime_to_linker_with_tiered_vm`. Callers
    // that want the real handle → bytes path opt in there.
    fn load_by_handle(
        &mut self,
        _region_handle: u64,
        _len: u64,
    ) -> wasmtime::Result<Result<Resource<TvmHostSession>, runtime::RuntimeError>> {
        Ok(Err(runtime::RuntimeError::InternalError(
            "session::load-by-handle: linker was registered via \
             add_tvm_runtime_to_linker (no Tiered-VM host wired). \
             Re-register via add_tvm_runtime_to_linker_with_tiered_vm \
             to enable this path, or fall back to \
             session::load(module-bytes). See \
             docs/tvm-tiered-vm-integration-plan.md §Phase 6.1."
                .to_string(),
        )))
    }

    fn load_by_handles(
        &mut self,
        _handles: Vec<u64>,
        _lens: Vec<u64>,
    ) -> wasmtime::Result<Result<Resource<TvmHostSession>, runtime::RuntimeError>> {
        Ok(Err(runtime::RuntimeError::InternalError(
            "session::load-by-handles: linker was registered via \
             add_tvm_runtime_to_linker (no Tiered-VM host wired). \
             Re-register via add_tvm_runtime_to_linker_with_tiered_vm \
             to enable this path, or fall back to \
             session::load(module-bytes). See \
             docs/tvm-tiered-vm-integration-plan.md §Phase 6.1."
                .to_string(),
        )))
    }

    fn run(
        &mut self,
        self_: Resource<TvmHostSession>,
        inputs: Vec<runtime::Tensor>,
    ) -> wasmtime::Result<Result<Vec<runtime::Tensor>, runtime::RuntimeError>> {
        // Take the kernel session out mutably. Kernel's `run` needs
        // `&mut self`; put back before returning (drop semantics
        // unchanged for the caller). Same idiom as `OrtSession::inner`
        // in `crate::onnx`.
        let entry = self.get_mut(&self_)?;
        let Some(mut session) = entry.inner.take() else {
            return Ok(Err(runtime::RuntimeError::InternalError(
                "session inner missing — invariant broken".to_string(),
            )));
        };

        // Convert positional inputs to kernel tensors.
        let mut kernel_inputs: Vec<GenericTensor> = Vec::with_capacity(inputs.len());
        for (i, t) in inputs.into_iter().enumerate() {
            match wit_to_kernel_tensor(t) {
                Ok(g) => kernel_inputs.push(g),
                Err(e) => {
                    self.get_mut(&self_)?.inner = Some(session);
                    return Ok(Err(match e {
                        runtime::RuntimeError::InvalidInput(s) => {
                            runtime::RuntimeError::InvalidInput(format!("input #{i}: {s}"))
                        }
                        other => other,
                    }));
                }
            }
        }

        let converted: Result<Vec<runtime::Tensor>, runtime::RuntimeError> =
            match session.run(kernel_inputs) {
                Ok(outputs) => Ok(outputs.into_iter().map(kernel_to_wit_tensor).collect()),
                Err(e) => Err(kernel_err_to_wit(e)),
            };

        // Put the session back for future calls, regardless of run
        // outcome.
        self.get_mut(&self_)?.inner = Some(session);
        Ok(converted)
    }

    fn drop(&mut self, rep: Resource<TvmHostSession>) -> wasmtime::Result<()> {
        ResourceTable::delete(self, rep)?;
        Ok(())
    }
}

// ── public linker helper ───────────────────────────────────────────────

/// Private marker used to plumb `&mut ResourceTable` through
/// `bindgen!`'s [`HasData`] layer. Not exposed to consumers — they
/// call [`add_tvm_runtime_to_linker`] which hides the marker.
struct TvmRuntimeData;

impl HasData for TvmRuntimeData {
    type Data<'a> = &'a mut ResourceTable;
}

/// Register `host:tvm-runtime/runtime@0.1.0` on `linker`. `getter`
/// returns the [`ResourceTable`] session handles are stored in;
/// consumers usually hand back a `&mut s.tvm_table` (or a shared
/// `&mut s.table`, since the resource table is type-generic).
///
/// This variant does NOT wire the Tiered-VM (tvm-wasm) tiered-load
/// path — `session::load-by-handle` and `session::load-by-handles`
/// return a loud `internal-error` naming
/// [`add_tvm_runtime_to_linker_with_tiered_vm`] below as the
/// migration target. Consumers that never call the tiered-load
/// verbs are unaffected.
pub fn add_tvm_runtime_to_linker<T: 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> &mut ResourceTable,
) -> wasmtime::Result<()> {
    runtime::add_to_linker::<T, TvmRuntimeData>(linker, getter)
}

// ── Tiered-VM enabled linker helper (Phase 6.1) ────────────────────────
//
// Same shape as the primary target's `executorch-runtime-native`
// ctx wrapper (executorch commit `b9640fa`, Phase 3.A'). Separate
// `HasData` marker + separate `HostSession` impl on the ctx so the
// two paths coexist — a caller that wants the tiered-load verbs wired
// against `tvm_wasmtime::SharedTvmHost` uses this helper; every
// existing caller of `add_tvm_runtime_to_linker` above stays
// bit-identical.

use tvm_core::Handle as TvmCoreHandle;
use tvm_wasmtime::bindings::tvm::memory::bytes::Host as TvmBytesHost;
use tvm_wasmtime::bindings::tvm::memory::types::Handle as TvmWitHandle;
use tvm_wasmtime::SharedTvmHost;

/// Ctx wrapper for the Tiered-VM-enabled `host:tvm-runtime` path.
///
/// Carries the resource table sessions live in plus an owned handle
/// to the Tiered-VM host state — a `SharedTvmHost` clone that shares
/// the underlying `Arc<Mutex<...>>`. Consumers that don't use the
/// tiered-load verbs can stay on [`add_tvm_runtime_to_linker`]; this
/// path is opt-in.
///
/// Two-TVMs disambiguation: `tiered_vm_host` refers to the **Tiered
/// Virtual Memory** substrate at `~/git/tvm-wasm/`, NOT Apache TVM's
/// runtime. See MEMORY note `two_tvms_disambiguation` and
/// `docs/tvm-tiered-vm-integration-plan.md` "Naming — read this
/// first" for the load-bearing distinction.
pub struct HostTvmRuntimeCtx<'a> {
    pub table: &'a mut ResourceTable,
    pub tiered_vm_host: SharedTvmHost,
}

impl runtime::Host for HostTvmRuntimeCtx<'_> {}

impl runtime::HostSession for HostTvmRuntimeCtx<'_> {
    fn load(
        &mut self,
        module_bytes: Vec<u8>,
    ) -> wasmtime::Result<Result<Resource<TvmHostSession>, runtime::RuntimeError>> {
        // Delegate to the ResourceTable impl above by reusing the same
        // load body — sessions land in `self.table` either way.
        <ResourceTable as runtime::HostSession>::load(self.table, module_bytes)
    }

    fn run(
        &mut self,
        self_: Resource<TvmHostSession>,
        inputs: Vec<runtime::Tensor>,
    ) -> wasmtime::Result<Result<Vec<runtime::Tensor>, runtime::RuntimeError>> {
        <ResourceTable as runtime::HostSession>::run(self.table, self_, inputs)
    }

    fn drop(&mut self, rep: Resource<TvmHostSession>) -> wasmtime::Result<()> {
        <ResourceTable as runtime::HostSession>::drop(self.table, rep)
    }

    // ── Tiered-VM load-by-handle path (Phase 6.1) ──────────────────
    //
    // Reads the caller-supplied region for `len` bytes via
    // `BytesHost::read` on the shared Tiered-VM host, then spool-loads
    // through `inflect_tvm_kernel::HostSession::load` (which handles
    // the temp-file + `ffi.Module.load_from_file.so` +
    // `vm_load_executable` chain internally). Byte-for-byte
    // equivalent to `load(module_bytes)` — the tiered path just
    // moves the `.so` bytes out of a native tvm-wasm region instead
    // of a wasm-heap Vec<u8>.
    //
    // Naming discipline: `tiered_vm_host` = Tiered VM (tvm-wasm);
    // `HostSession::load` reaches into Apache TVM's Relax-VM loader.
    // Two different TVMs in one function body — read the docstring on
    // `HostTvmRuntimeCtx` if the disambiguation matters here.
    fn load_by_handle(
        &mut self,
        region_handle: u64,
        len: u64,
    ) -> wasmtime::Result<Result<Resource<TvmHostSession>, runtime::RuntimeError>> {
        // Unpack twice — tvm_core's Handle for null-check + Debug,
        // then the WIT record shape BytesHost::read expects. The two
        // types are byte-identical but bindgen! generates its own
        // Handle so we translate field-by-field. Mirrors executorch's
        // Phase 3.A' pattern.
        let core_handle = TvmCoreHandle::unpack(region_handle);
        if core_handle.is_null() {
            return Ok(Err(runtime::RuntimeError::InvalidInput(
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
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session::load-by-handle: single-region len {len} \
                     exceeds u32::MAX ({} bytes) — >4 GiB Relax-VM \
                     images need session::load-by-handles for multi-region \
                     composition (docs/tvm-tiered-vm-integration-plan.md \
                     §Phase 4)",
                    u32::MAX
                ))));
            }
        };

        let module_bytes = match TvmBytesHost::read(&mut self.tiered_vm_host, wit_handle, len_u32) {
            Ok(v) => v,
            Err(e) => {
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                    "session::load-by-handle: reading {len_u32} bytes at \
                     {core_handle:?} from tvm-wasm region failed: {e:?}"
                ))));
            }
        };

        // Same load path as `load(bytes)` — kept as its own site so
        // future divergence (e.g. region-backed mmap for the load
        // path, avoiding the temp-file spool) stays local. Errors
        // still map through `kernel_err_to_wit` for shape parity with
        // the `load` above.
        let session = match HostSession::load(&module_bytes) {
            Ok(s) => s,
            Err(e) => return Ok(Err(kernel_err_to_wit(e))),
        };
        let res = self.table.push(TvmHostSession::new(session))?;
        Ok(Ok(res))
    }

    // ── Multi-region composition (>4 GiB Relax-VM images) ────────────
    //
    // Concatenates bytes across N regions host-side, then feeds the
    // assembled bytes to the same `HostSession::load` path as
    // `load_by_handle` / `load`. Total assembled length must fit host
    // `Vec<u8>` (usize::MAX ≥ 4 GiB on 64-bit hosts, plenty for real
    // Relax-VM images).
    fn load_by_handles(
        &mut self,
        handles: Vec<u64>,
        lens: Vec<u64>,
    ) -> wasmtime::Result<Result<Resource<TvmHostSession>, runtime::RuntimeError>> {
        if handles.len() != lens.len() {
            return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                "session::load-by-handles: handles.len()={} != lens.len()={}",
                handles.len(),
                lens.len(),
            ))));
        }
        if handles.is_empty() {
            return Ok(Err(runtime::RuntimeError::InvalidInput(
                "session::load-by-handles: both lists must be non-empty. \
                 Callers with a single region should use \
                 session::load-by-handle."
                    .to_string(),
            )));
        }

        // Sum lens up-front — bail if it doesn't fit in usize (32-bit
        // hosts can't concat a >4 GiB image; 64-bit is effectively
        // unbounded).
        let mut total: usize = 0;
        for &l in &lens {
            let l_us: usize = match usize::try_from(l) {
                Ok(v) => v,
                Err(_) => {
                    return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                        "session::load-by-handles: len {l} exceeds usize::MAX \
                         on this host"
                    ))));
                }
            };
            total = match total.checked_add(l_us) {
                Some(v) => v,
                None => {
                    return Ok(Err(runtime::RuntimeError::InvalidInput(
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
                return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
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
                    return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
                        "session::load-by-handles: lens[{i}]={len} exceeds \
                         u32::MAX for a single region — split into \
                         additional list entries (each ≤ 4 GiB)"
                    ))));
                }
            };
            match TvmBytesHost::read(&mut self.tiered_vm_host, wit_handle, len_u32) {
                Ok(v) => assembled.extend_from_slice(&v),
                Err(e) => {
                    return Ok(Err(runtime::RuntimeError::InvalidInput(format!(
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
        let res = self.table.push(TvmHostSession::new(session))?;
        Ok(Ok(res))
    }
}

/// Private HasData marker for the Tiered-VM-enabled path — parallel
/// to `TvmRuntimeData` but with the ctx wrapper as its Data type.
struct TvmRuntimeDataWithTieredVm;

impl HasData for TvmRuntimeDataWithTieredVm {
    type Data<'a> = HostTvmRuntimeCtx<'a>;
}

/// Register `host:tvm-runtime/runtime@0.1.0` on `linker` with the
/// Tiered-VM tiered-load path enabled. `getter` returns a
/// [`HostTvmRuntimeCtx`] wrapping the resource table + a
/// `SharedTvmHost` clone.
///
/// Consumers that don't need the tiered-load verbs should use
/// [`add_tvm_runtime_to_linker`] above instead — that path has no
/// `tvm-wasmtime` dependency and no `SharedTvmHost` requirement.
pub fn add_tvm_runtime_to_linker_with_tiered_vm<T: 'static>(
    linker: &mut Linker<T>,
    getter: fn(&mut T) -> HostTvmRuntimeCtx<'_>,
) -> wasmtime::Result<()> {
    runtime::add_to_linker::<T, TvmRuntimeDataWithTieredVm>(linker, getter)
}

// ── unit tests — Phase 6.1 reachable failure branches ──────────────────
//
// Cover the branches reachable without a real
// `inflect_tvm_kernel::HostSession::load` (which needs a valid Relax-VM
// `.so`, a build-heavy fixture we can't ship in-tree). Same posture as
// executorch-runtime-native's Phase 3.A' tests — the load-success arm
// stays covered by the higher-level bench harnesses (bench-wasi-nn-tvm-*).

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tvm::runtime::HostSession as RuntimeHostSession;
    use tvm_wasmtime::SharedTvmHost;

    fn ctx_with_fresh_host<'a>(table: &'a mut ResourceTable) -> HostTvmRuntimeCtx<'a> {
        HostTvmRuntimeCtx {
            table,
            tiered_vm_host: SharedTvmHost::new(),
        }
    }

    #[test]
    fn load_by_handle_null_handle_rejected() {
        let mut table = ResourceTable::new();
        let mut ctx = ctx_with_fresh_host(&mut table);
        let r = RuntimeHostSession::load_by_handle(&mut ctx, 0, 128).expect("wasmtime OK");
        let err = r.expect_err("null handle should be InvalidInput");
        match err {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(msg.contains("Handle::NULL"), "msg={msg}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handle_oversize_len_rejected() {
        let mut table = ResourceTable::new();
        let mut ctx = ctx_with_fresh_host(&mut table);
        // Non-null handle bits, but len > u32::MAX so we bail on the
        // usize/u32 check before any region read is attempted.
        let non_null_handle: u64 = 0x0000_0001_0000_0001; // arbitrary non-null
        let r = ctx
            .load_by_handle(non_null_handle, u64::from(u32::MAX) + 1)
            .expect("wasmtime OK");
        let err = r.expect_err("oversize len should be InvalidInput");
        match err {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(msg.contains("u32::MAX"), "msg={msg}");
                assert!(msg.contains("load-by-handles"), "msg={msg}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handles_length_mismatch_rejected() {
        let mut table = ResourceTable::new();
        let mut ctx = ctx_with_fresh_host(&mut table);
        let r = ctx
            .load_by_handles(vec![0x1, 0x2], vec![10])
            .expect("wasmtime OK");
        let err = r.expect_err("mismatched lists should be InvalidInput");
        match err {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(msg.contains("handles.len()=2"), "msg={msg}");
                assert!(msg.contains("lens.len()=1"), "msg={msg}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handles_empty_rejected() {
        let mut table = ResourceTable::new();
        let mut ctx = ctx_with_fresh_host(&mut table);
        let r = RuntimeHostSession::load_by_handles(&mut ctx, vec![], vec![]).expect("wasmtime OK");
        let err = r.expect_err("empty lists should be InvalidInput");
        match err {
            runtime::RuntimeError::InvalidInput(msg) => {
                assert!(msg.contains("non-empty"), "msg={msg}");
            }
            other => panic!("expected InvalidInput, got {other:?}"),
        }
    }

    #[test]
    fn load_by_handle_no_tiered_vm_on_resource_table_impl() {
        // The `add_tvm_runtime_to_linker` path uses `HasData::Data<'a>
        // = &'a mut ResourceTable`, so the fallback (no Tiered VM host
        // in scope) has to return a loud internal-error. Exercise the
        // ResourceTable trait impl's load_by_handle directly.
        let mut table = ResourceTable::new();
        let r =
            <ResourceTable as runtime::HostSession>::load_by_handle(&mut table, 0x1, 128)
                .expect("wasmtime OK");
        let err = r.expect_err("no-tiered-vm should be InternalError");
        match err {
            runtime::RuntimeError::InternalError(msg) => {
                assert!(
                    msg.contains("add_tvm_runtime_to_linker_with_tiered_vm"),
                    "msg={msg}"
                );
            }
            other => panic!("expected InternalError, got {other:?}"),
        }
    }
}
