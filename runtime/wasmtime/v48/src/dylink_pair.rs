//! Phase 6.21 — `instantiate_dylink_pair` compound primitive.
//!
//! Two paired wasi-sdk PIC modules (`peer` = libc.so + `guest`)
//! share ONE `wasmtime::Store<DylinkPairState>` and ONE shared linear memory
//! + ONE shared function table. The primitive parses each
//! module's `dylink.0` metadata, plans the shared layout, wires
//! the standard PIC imports (`env.memory`,
//! `env.__indirect_function_table`, `env.__memory_base`,
//! `env.__table_base`, `env.__stack_pointer`), instantiates the
//! peer first, then the guest with the peer's exports auto-wired
//! into place, runs the `resolve_gots` pass, and returns two
//! [`wasmos_runtime_api::ModuleInstance`] handles pointing at
//! [`WasmtimeSharedStoreInstance`] backings.
//!
//! # Security posture (design compliance)
//!
//! Per `docs/design/runtime-abstraction/security-posture.md`:
//!
//! 1. **`&mut Store` capability** — held inside this module only.
//!    The store is created here, wired here, handed out ONLY as
//!    `Arc<tokio::sync::Mutex<Store<DylinkPairState>>>` (opaque to the
//!    consumer through the [`ModuleInstance`] wrapper).
//! 2. **Opaque handles outliving borrows** — every method that
//!    reaches the store acquires the mutex first; the guard's
//!    lifetime is bounded by the async call.
//! 3. **Cross-instance state manipulation** — the two returned
//!    handles share store + memory + table BY IMPORT, wired at
//!    instantiate time; post-instantiate they can't reach across
//!    (no `install_funcref_into_table` primitive exposed).
//! 4. **Real workload** — fiji-jit-broker's dylink loader.
//! 5. **Compound over raw** — this IS the compound.
//!
//! # Known deferrals
//!
//! * `MemoryView` returns `CapabilityUnavailable(wasmos:memory-
//!   view)` on shared-store instances (the borrow-scoped view
//!   can't outlive an async mutex acquisition). Consumers use
//!   the async `read_memory` / `write_memory` methods, which do
//!   `.lock().await` internally.
//! * `context.core_imports` (host async callbacks) are rejected
//!   with a clean error. Host callbacks would deadlock the
//!   shared-store mutex on re-entry. Descriptor-based imports
//!   (`core_global_imports`, `core_table_imports`,
//!   `shared_memory_imports`) work as expected.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::Mutex as TokioMutex;
use wasmos_runtime_api::capability::well_known::WASMOS_MEMORY_VIEW;
use wasmos_runtime_api::error::{CapabilityError, MissingImportError};
use wasmos_runtime_api::runtime::{MemoryView, ModuleInstanceImpl};
use wasmos_runtime_api::{CoreValue, RuntimeError, RuntimeResult};
use wasmtime::{Store, Val};

use crate::dylink::{DylinkImport, DylinkMetadata};
use crate::error::internal;
use crate::instance::{core_value_to_wasmtime, wasmtime_val_to_core};

/// Per-store state for the dylink pair. Carries a WASI-p1
/// context so wasi-sdk PIC modules (whose libc peer exports
/// `_initialize` chains into `wasi_snapshot_preview1` imports)
/// have those imports resolved.
///
/// Constructed at
/// [`crate::runtime::WasmtimeV48Runtime::instantiate_dylink_pair`]
/// entry from the peer side's
/// [`wasmos_runtime_api::ExecutionContext::wasi`]. When both
/// sides supply a `WasiEnvironment`, the peer wins — WASI is
/// store-scoped and the peer (typically libc.so) is the side
/// that publishes wasi imports.
///
/// When neither side supplies one, a fully-sandboxed default
/// ctx is installed (no args, no env, no preopens, no stdio
/// inheritance). This keeps libc's environ / random / clock
/// metadata calls satisfied so `_initialize` can complete —
/// modules that never call any WASI import pay only the
/// construction cost.
pub(crate) struct DylinkPairState {
    pub(crate) wasi: wasmtime_wasi::p1::WasiP1Ctx,
}

/// One side of a dylink-paired instantiation. Owns:
/// * A handle to the shared `wasmtime::Store<DylinkPairState>` (via
///   `Arc<TokioMutex<...>>`; the peer instance's twin holds
///   the same Arc).
/// * The concrete `wasmtime::Instance` for THIS side of the pair.
/// * A per-instance id used for cross-instance defense-in-depth
///   (see the audit doctrine at
///   `docs/design/runtime-abstraction/security-posture.md`
///   Finding #3).
pub(crate) struct WasmtimeSharedStoreInstance {
    /// Human-readable label — the source module's name.
    pub(crate) name: String,
    /// Shared store. The peer's other-side instance holds the
    /// same `Arc`; the store lives as long as either side does.
    pub(crate) store: Arc<TokioMutex<Store<DylinkPairState>>>,
    /// The wasmtime component-model instance for this side.
    pub(crate) instance: wasmtime::Instance,
    /// Stamped monotonically; used by future cross-instance
    /// checks. Paired instances get DISTINCT ids (they're two
    /// wasmos-level instances that happen to share a store) —
    /// matches the finding #3 policy of rejecting ExportHandle
    /// cross-use. Not yet read: this instance type doesn't yet
    /// expose the `Instance` (component-model) methods that
    /// carry `ExportHandle`s across instantiations, so no cross-
    /// use check has fired yet. Kept populated so a future
    /// `get_export` / `call_export_handle` on the shared-store
    /// instance just plugs in the same check as
    /// `WasmtimeInstance`.
    #[allow(dead_code)]
    pub(crate) instance_id: u64,
    /// Phase 6.14 — per-side consumer state slot. Populated at
    /// `instantiate_dylink_pair` time from each side's
    /// `ExecutionContext::consumer_state`; consumed via
    /// [`Self::consumer_state_mut`]. `None` when the caller
    /// didn't set a consumer state on that side.
    ///
    /// Motivating workload: fiji-jit-broker's
    /// `LoadedGuestWasmos<T>` migration (Slice D) needs to
    /// carry `JitGuestState`-shaped host state alongside the
    /// dylink guest instance. Wasi is wasmos-managed so this
    /// slot carries user state only, not WASI.
    pub(crate) consumer_state: Option<Box<dyn std::any::Any + Send + 'static>>,
    /// Handle to the pair's shared linear memory. Populated at
    /// [`crate::runtime::WasmtimeV48Runtime::instantiate_dylink_pair`]
    /// time from the memory the primitive allocated as
    /// `env::memory` for both sides. Both peer and guest hold
    /// the same handle (they share the store and the memory).
    ///
    /// The well-known memory name **"memory"** on this
    /// instance's [`ModuleInstanceImpl::read_memory`] /
    /// [`ModuleInstanceImpl::write_memory`] / etc. resolves to
    /// this handle. This is necessary because wasi-sdk PIC
    /// modules IMPORT `env::memory` — they do not necessarily
    /// re-export it under any name — so an export-lookup would
    /// fail even though the memory is the module's actual
    /// linear memory. Names other than "memory" still fall
    /// through to export lookup (there's no defined shape for
    /// a dylink pair to carry additional named memories, but
    /// the fallback stays honest).
    pub(crate) shared_memory: wasmtime::Memory,
}

impl WasmtimeSharedStoreInstance {
    /// Look up a memory by name. The well-known name **"memory"**
    /// resolves to the pair's shared linear memory regardless of
    /// whether either module re-exports it (wasi-sdk PIC modules
    /// IMPORT `env::memory` and do not necessarily re-export it).
    /// Other names fall through to per-instance export lookup —
    /// keeps the semantic honest if a future module in the pair
    /// exports an additional named memory, while making "memory"
    /// always work.
    fn resolve_memory(
        &self,
        store: &mut Store<DylinkPairState>,
        name: &str,
    ) -> RuntimeResult<wasmtime::Memory> {
        if name == "memory" {
            Ok(self.shared_memory)
        } else {
            export_memory(&self.instance, store, name)
        }
    }
}

#[async_trait]
impl ModuleInstanceImpl for WasmtimeSharedStoreInstance {
    fn name(&self) -> &str {
        &self.name
    }

    fn consumer_state_mut(
        &mut self,
    ) -> Option<&mut (dyn std::any::Any + Send + 'static)> {
        self.consumer_state.as_deref_mut()
    }

    async fn call_function(
        &mut self,
        name: &str,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        let mut store = self.store.lock().await;
        let func = self
            .instance
            .get_func(&mut *store, name)
            .ok_or_else(|| {
                RuntimeError::MissingImport(MissingImportError::interface(name.to_string()))
            })?;
        let ty = func.ty(&*store);
        let params: Vec<Val> = args.iter().map(core_value_to_wasmtime).collect();
        if params.len() != ty.params().len() {
            return Err(RuntimeError::msg(format!(
                "shared-store call_function({name:?}): expected {} args, got {}",
                ty.params().len(),
                params.len()
            )));
        }
        let mut results: Vec<Val> = ty.results().map(default_val_for).collect();
        func.call_async(&mut *store, &params, &mut results)
            .await
            .map_err(|e| internal(e, Some("shared-store call_function")))?;
        results.iter().map(wasmtime_val_to_core).collect()
    }

    async fn read_memory(
        &mut self,
        name: &str,
        offset: u64,
        dest: &mut [u8],
    ) -> RuntimeResult<()> {
        let mut store = self.store.lock().await;
        let mem = self.resolve_memory(&mut *store, name)?;
        let src = mem.data(&*store);
        let start = offset as usize;
        let end = start
            .checked_add(dest.len())
            .ok_or_else(|| RuntimeError::msg("read_memory: offset+len overflow"))?;
        if end > src.len() {
            return Err(RuntimeError::msg(format!(
                "read_memory({name:?}): range {start}..{end} exceeds memory size {}",
                src.len()
            )));
        }
        dest.copy_from_slice(&src[start..end]);
        Ok(())
    }

    async fn write_memory(
        &mut self,
        name: &str,
        offset: u64,
        src: &[u8],
    ) -> RuntimeResult<()> {
        let mut store = self.store.lock().await;
        let mem = self.resolve_memory(&mut *store, name)?;
        let dest = mem.data_mut(&mut *store);
        let start = offset as usize;
        let end = start
            .checked_add(src.len())
            .ok_or_else(|| RuntimeError::msg("write_memory: offset+len overflow"))?;
        if end > dest.len() {
            return Err(RuntimeError::msg(format!(
                "write_memory({name:?}): range {start}..{end} exceeds memory size {}",
                dest.len()
            )));
        }
        dest[start..end].copy_from_slice(src);
        Ok(())
    }

    async fn memory_size(&mut self, name: &str) -> RuntimeResult<u64> {
        let mut store = self.store.lock().await;
        let mem = self.resolve_memory(&mut *store, name)?;
        Ok(mem.data_size(&*store) as u64)
    }

    async fn grow_memory(&mut self, name: &str, delta_pages: u64) -> RuntimeResult<u64> {
        let mut store = self.store.lock().await;
        let mem = self.resolve_memory(&mut *store, name)?;
        mem.grow(&mut *store, delta_pages)
            .map_err(|e| internal(e, Some("shared-store grow_memory")))
    }

    /// Borrow-scoped `MemoryView` isn't supported on shared-
    /// store instances — the returned view would need to hold
    /// the mutex guard, and the guard's async acquisition
    /// doesn't fit the sync trait signature. Consumers use
    /// `read_memory` / `write_memory` instead (both do
    /// `.lock().await` internally).
    ///
    /// Reported as [`RuntimeError::CapabilityUnavailable`] naming
    /// [`WASMOS_MEMORY_VIEW`] so callers can distinguish "this
    /// instance shape doesn't offer a zero-copy view" from the
    /// runtime-wide "this adapter has no MemoryView at all". Per
    /// ADR §7, no in-tree workload asks for a shared-store
    /// zero-copy view; the async-copy path covers the actual use
    /// (fiji-jit-broker's dylink loader).
    fn memory_view(&mut self, _name: &str) -> RuntimeResult<MemoryView<'_>> {
        Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
            WASMOS_MEMORY_VIEW,
            Vec::new(),
        )))
    }

    async fn call_indirect(
        &mut self,
        table_name: &str,
        slot: u32,
        args: &[CoreValue],
    ) -> RuntimeResult<Vec<CoreValue>> {
        let mut store = self.store.lock().await;
        let table = export_table(&self.instance, &mut *store, table_name)?;
        let val = table.get(&mut *store, slot as u64).ok_or_else(|| {
            RuntimeError::msg(format!(
                "call_indirect({table_name:?}, {slot}): out-of-bounds table slot"
            ))
        })?;
        let func = val
            .unwrap_func()
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "call_indirect({table_name:?}, {slot}): table entry is not a funcref \
                     (or is null)"
                ))
            })?;
        let func_copy = *func;
        let params: Vec<Val> = args.iter().map(core_value_to_wasmtime).collect();
        let ty = func_copy.ty(&*store);
        if params.len() != ty.params().len() {
            return Err(RuntimeError::msg(format!(
                "call_indirect({table_name:?}, {slot}): func expects {} args, got {}",
                ty.params().len(),
                params.len(),
            )));
        }
        let mut results: Vec<Val> = ty.results().map(default_val_for).collect();
        func_copy
            .call_async(&mut *store, &params, &mut results)
            .await
            .map_err(|e| internal(e, Some("shared-store call_indirect")))?;
        results.iter().map(wasmtime_val_to_core).collect()
    }

}

fn export_memory(
    instance: &wasmtime::Instance,
    store: &mut Store<DylinkPairState>,
    name: &str,
) -> RuntimeResult<wasmtime::Memory> {
    match instance.get_export(&mut *store, name) {
        Some(wasmtime::Extern::Memory(m)) => Ok(m),
        Some(_) => Err(RuntimeError::msg(format!(
            "shared-store instance: export {name:?} exists but is not a memory"
        ))),
        None => Err(RuntimeError::msg(format!(
            "shared-store instance: no exported memory named {name:?}"
        ))),
    }
}

fn export_table(
    instance: &wasmtime::Instance,
    store: &mut Store<DylinkPairState>,
    name: &str,
) -> RuntimeResult<wasmtime::Table> {
    match instance.get_export(&mut *store, name) {
        Some(wasmtime::Extern::Table(t)) => Ok(t),
        Some(_) => Err(RuntimeError::msg(format!(
            "shared-store instance: export {name:?} exists but is not a table"
        ))),
        None => Err(RuntimeError::msg(format!(
            "shared-store instance: no exported table named {name:?}"
        ))),
    }
}

fn default_val_for(vt: wasmtime::ValType) -> Val {
    match vt {
        wasmtime::ValType::I32 => Val::I32(0),
        wasmtime::ValType::I64 => Val::I64(0),
        wasmtime::ValType::F32 => Val::F32(0),
        wasmtime::ValType::F64 => Val::F64(0),
        _ => Val::I32(0),
    }
}

// ─── Shared layout planning ─────────────────────────────────────

/// Planned shared-resource sizes derived from both peer + guest
/// dylink metadata. All fields are hard-clamped to
/// [`MAX_SHARED_MEMORY_PAGES`] / [`MAX_SHARED_TABLE_ENTRIES`] so a
/// malicious dylink.0 payload can't allocate unbounded resources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SharedLayout {
    /// Initial page count for the shared linear memory.
    pub mem_pages_initial: u32,
    /// Maximum page count for the shared linear memory. Set to
    /// [`MAX_SHARED_MEMORY_PAGES`] so a guest can grow up to the
    /// hard ceiling but no further.
    pub mem_pages_max: u32,
    /// Initial slot count for the shared function table (peer
    /// entries + guest entries + one reserved null slot at index
    /// 0, honouring the wasi-sdk PIC convention).
    pub table_initial: u32,
    /// Maximum slot count. Same clamping logic as memory.
    pub table_max: u32,
    /// Byte offset within shared memory where the peer's data
    /// starts. Currently 0 (peer laid out first).
    pub peer_mem_base: u32,
    /// Byte offset within shared memory where the guest's data
    /// starts. `peer.mem_size` rounded up to `guest.mem_align`.
    pub guest_mem_base: u32,
    /// Table slot where the peer's function refs start.
    pub peer_table_base: u32,
    /// Table slot where the guest's function refs start.
    pub guest_table_base: u32,
}

/// Hard ceiling on shared-memory pages. 64 KiB / page × 4096 =
/// 256 MiB. Matches the wasmtime engine's default max_wasm_size
/// posture — a legitimate wasi-sdk PIC pair won't come close.
pub(crate) const MAX_SHARED_MEMORY_PAGES: u32 = 4096;

/// Hard ceiling on shared-table slot count. 64 Ki entries × 8
/// bytes per funcref = 512 KiB. Legitimate PIC pairs land in
/// the low hundreds; the ceiling exists to catch a corrupted
/// dylink.0 that claims a billion entries.
pub(crate) const MAX_SHARED_TABLE_ENTRIES: u32 = 65_536;

/// Wasm linear-memory page size in bytes.
pub(crate) const WASM_PAGE_SIZE: u32 = 64 * 1024;

/// Default headroom the primitive reserves ABOVE the peer +
/// guest data regions to host the wasm operand/local stack and
/// a small caller scratch band. Wasi-sdk PIC modules assume
/// `__stack_pointer` starts at (or near) the top of linear
/// memory and grows down; without headroom, the first function
/// frame allocation underflows into guest data or off the end
/// of memory. 64 KiB scratch + 512 KiB stack matches the
/// wasi-sdk default `-Wl,-z,stack-size` and covers common
/// runtime-linker workloads (libc's `_initialize`, JIT-style
/// bytecode-into-scratch consumers). Fixed at construction —
/// callers who need more can grow the memory post-instantiate
/// if they wired a mem-growth capability.
pub(crate) const DEFAULT_STACK_BYTES: u32 = 512 * 1024;
pub(crate) const DEFAULT_SCRATCH_BYTES: u32 = 64 * 1024;

impl SharedLayout {
    /// Compute a layout from parsed dylink metadata. Returns
    /// `Err` if either side claims more resources than the hard
    /// ceilings allow. Layout is deterministic: peer's mem +
    /// table entries come first, then guest's aligned up.
    pub(crate) fn plan(
        peer: &DylinkMetadata,
        guest: &DylinkMetadata,
    ) -> RuntimeResult<Self> {
        let _peer_align = align_or_min(peer.mem_info.mem_align);
        let guest_align = align_or_min(guest.mem_info.mem_align);

        // Peer laid out at offset 0. Guest begins after peer,
        // rounded up to guest alignment.
        let peer_mem_end = peer
            .mem_info
            .mem_size
            .checked_add(0)
            .ok_or_else(|| RuntimeError::msg("dylink layout: peer mem_size overflow"))?;
        let guest_mem_base = round_up_pow2(peer_mem_end, guest_align).ok_or_else(|| {
            RuntimeError::msg(format!(
                "dylink layout: aligning peer_end={peer_mem_end} to guest align={guest_align} \
                 overflowed u32"
            ))
        })?;
        let total_bytes = guest_mem_base.checked_add(guest.mem_info.mem_size).ok_or_else(
            || {
                RuntimeError::msg(format!(
                    "dylink layout: guest_base={guest_mem_base} + guest_size={} overflowed u32",
                    guest.mem_info.mem_size
                ))
            },
        )?;
        // Wasi-sdk PIC needs headroom above the data region for
        // the wasm operand/local stack (`__stack_pointer` starts
        // near the top of linear memory and grows down) plus a
        // small scratch band for caller-provided runtime work
        // (e.g. planted bytecodes for a JIT compile call).
        // Without this, the first function-frame allocation
        // underflows into guest data or off the end of memory
        // and traps at a bogus address like `0xffff_xxxx`.
        //
        // Uses fixed defaults [`DEFAULT_STACK_BYTES`] +
        // [`DEFAULT_SCRATCH_BYTES`] rather than a caller knob so
        // the compound primitive stays simple; callers who need
        // more can grow the memory post-instantiate.
        let headroom = DEFAULT_SCRATCH_BYTES
            .checked_add(DEFAULT_STACK_BYTES)
            .ok_or_else(|| {
                RuntimeError::msg("dylink layout: headroom addition overflow (should be impossible)")
            })?;
        let sized_bytes = total_bytes
            .checked_add(headroom)
            .ok_or_else(|| {
                RuntimeError::msg(format!(
                    "dylink layout: total_bytes={total_bytes} + headroom={headroom} \
                     overflowed u32"
                ))
            })?;
        let mem_pages_initial = bytes_to_pages(sized_bytes.max(WASM_PAGE_SIZE))?;

        if mem_pages_initial > MAX_SHARED_MEMORY_PAGES {
            return Err(RuntimeError::msg(format!(
                "dylink layout: required initial pages {mem_pages_initial} exceeds ceiling \
                 {MAX_SHARED_MEMORY_PAGES}. Peer/guest dylink.0 mem_info likely corrupted; \
                 refuse rather than allocate."
            )));
        }

        // Table: reserve slot 0 as null (wasi-sdk convention),
        // then peer's slots, then guest's. The math is
        // straightforward u32 addition with overflow guards.
        let peer_table_base: u32 = 1;
        let peer_table_end = peer_table_base
            .checked_add(peer.mem_info.table_size)
            .ok_or_else(|| RuntimeError::msg("dylink layout: peer table_size overflow"))?;
        let guest_table_base = peer_table_end;
        let table_initial = guest_table_base
            .checked_add(guest.mem_info.table_size)
            .ok_or_else(|| RuntimeError::msg("dylink layout: guest table_size overflow"))?;

        if table_initial > MAX_SHARED_TABLE_ENTRIES {
            return Err(RuntimeError::msg(format!(
                "dylink layout: required table slots {table_initial} exceeds ceiling \
                 {MAX_SHARED_TABLE_ENTRIES}. Peer/guest dylink.0 mem_info likely corrupted; \
                 refuse rather than allocate."
            )));
        }

        Ok(SharedLayout {
            mem_pages_initial,
            mem_pages_max: MAX_SHARED_MEMORY_PAGES,
            table_initial,
            table_max: MAX_SHARED_TABLE_ENTRIES,
            peer_mem_base: 0,
            guest_mem_base,
            peer_table_base,
            guest_table_base,
        })
    }
}

fn align_or_min(shift: u32) -> u32 {
    // dylink.0 encodes alignment as a shift: `1 << align`. A
    // value of 0 means byte alignment (`1 << 0 == 1`). Reject
    // shifts >= 32 that would overflow u32.
    if shift >= 32 {
        return 1;
    }
    1u32 << shift
}

fn round_up_pow2(value: u32, align: u32) -> Option<u32> {
    // `align` is a power of two by construction (from
    // `align_or_min`). Standard round-up-to-alignment idiom.
    if align == 0 {
        return Some(value);
    }
    let mask = align - 1;
    value.checked_add(mask).map(|v| v & !mask)
}

fn bytes_to_pages(bytes: u32) -> RuntimeResult<u32> {
    // Round up.
    let pages = (bytes as u64 + WASM_PAGE_SIZE as u64 - 1) / WASM_PAGE_SIZE as u64;
    if pages > u32::MAX as u64 {
        return Err(RuntimeError::msg(format!(
            "dylink layout: page count {pages} exceeds u32::MAX"
        )));
    }
    Ok(pages as u32)
}

// ─── Auto-import wiring ─────────────────────────────────────────

/// Standard PIC import names wasi-sdk emits. The dylink pair
/// primitive auto-wires these — the caller doesn't have to
/// supply them via `ExecutionContext.core_global_imports`.
///
/// Anything not in this set that the module still imports from
/// `env` must be supplied by the caller as a
/// `core_global_imports` descriptor entry or the linker's
/// `define_unknown_imports_as_traps` pass will trap the guest
/// on first use.
pub(crate) const PIC_MEMORY_IMPORT: (&str, &str) = ("env", "memory");
pub(crate) const PIC_TABLE_IMPORT: (&str, &str) = ("env", "__indirect_function_table");
pub(crate) const PIC_MEMORY_BASE: (&str, &str) = ("env", "__memory_base");
pub(crate) const PIC_TABLE_BASE: (&str, &str) = ("env", "__table_base");
pub(crate) const PIC_STACK_POINTER: (&str, &str) = ("env", "__stack_pointer");

/// Report whether a wasi-sdk dylink import is one the pair
/// primitive auto-wires (as opposed to one the caller must
/// supply or one the guest imports from the peer via
/// `GOT.func.*`). Currently exercised only from tests — kept
/// pub(crate) so a follow-on that grows GOT-resolution logic
/// can share the classifier without duplicating the tuple set.
#[allow(dead_code)]
pub(crate) fn is_pic_standard_import(imp: &DylinkImport) -> bool {
    matches!(
        (imp.module.as_str(), imp.name.as_str()),
        ("env", "memory")
            | ("env", "__indirect_function_table")
            | ("env", "__memory_base")
            | ("env", "__table_base")
            | ("env", "__stack_pointer")
    )
}

// ─── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dylink::DylinkMemInfo;

    fn meta(mem_size: u32, mem_align: u32, table_size: u32) -> DylinkMetadata {
        DylinkMetadata {
            mem_info: DylinkMemInfo {
                mem_size,
                mem_align,
                table_size,
                table_align: 0,
            },
            ..Default::default()
        }
    }

    #[test]
    fn layout_plan_places_peer_at_zero_and_guest_after() {
        let peer = meta(1024, 4, 8);
        let guest = meta(512, 4, 4);
        let l = SharedLayout::plan(&peer, &guest).unwrap();
        assert_eq!(l.peer_mem_base, 0);
        assert_eq!(l.guest_mem_base, 1024); // already aligned
        // one reserved null + 8 peer + 4 guest = 13 slots
        assert_eq!(l.table_initial, 13);
        assert_eq!(l.peer_table_base, 1);
        assert_eq!(l.guest_table_base, 9);
    }

    #[test]
    fn layout_plan_aligns_guest_offset_to_guest_alignment() {
        // Peer 100 bytes, guest requires 16-byte alignment (shift=4).
        let peer = meta(100, 4, 0);
        let guest = meta(64, 4, 0);
        let l = SharedLayout::plan(&peer, &guest).unwrap();
        assert_eq!(l.guest_mem_base, 112); // 100 rounded up to 16
    }

    #[test]
    fn layout_plan_reserves_headroom_when_sides_declare_zero() {
        // Both sides declare zero bytes — total_bytes = 0.
        // Layout must still allocate headroom pages so the guest
        // has stack + scratch on top of its data region. The
        // planner adds DEFAULT_STACK_BYTES (512 KiB) +
        // DEFAULT_SCRATCH_BYTES (64 KiB) = 576 KiB, which rounds
        // up to 9 wasm pages of 64 KiB each — well above the
        // one-page floor the max(WASM_PAGE_SIZE) clamp still
        // guarantees for any zero-headroom callers.
        let peer = meta(0, 0, 0);
        let guest = meta(0, 0, 0);
        let l = SharedLayout::plan(&peer, &guest).unwrap();
        let expected_pages =
            (DEFAULT_STACK_BYTES + DEFAULT_SCRATCH_BYTES).div_ceil(WASM_PAGE_SIZE);
        assert_eq!(l.mem_pages_initial, expected_pages);
        assert!(l.mem_pages_initial >= 1, "one-page floor invariant");
    }

    #[test]
    fn layout_plan_rejects_memory_over_ceiling() {
        // Ask for 512 MiB — over the 256 MiB ceiling.
        let peer = meta(512 * 1024 * 1024, 0, 0);
        let guest = meta(0, 0, 0);
        let err = SharedLayout::plan(&peer, &guest).unwrap_err();
        assert!(err.to_string().contains("exceeds ceiling"), "got {err:?}");
    }

    #[test]
    fn layout_plan_rejects_table_over_ceiling() {
        let peer = meta(0, 0, MAX_SHARED_TABLE_ENTRIES);
        let guest = meta(0, 0, 1);
        let err = SharedLayout::plan(&peer, &guest).unwrap_err();
        assert!(err.to_string().contains("exceeds ceiling"), "got {err:?}");
    }

    #[test]
    fn layout_plan_handles_u32_wrap_on_add() {
        // Peer end near u32::MAX — guest's addition overflows.
        let peer = meta(u32::MAX - 100, 0, 0);
        let guest = meta(200, 0, 0);
        let err = SharedLayout::plan(&peer, &guest).unwrap_err();
        assert!(err.to_string().contains("overflowed u32"), "got {err:?}");
    }

    #[test]
    fn align_shift_maps_to_power_of_two() {
        assert_eq!(align_or_min(0), 1);
        assert_eq!(align_or_min(2), 4);
        assert_eq!(align_or_min(4), 16);
        assert_eq!(align_or_min(31), 1u32 << 31);
        // Overflow guard.
        assert_eq!(align_or_min(32), 1);
    }

    #[test]
    fn round_up_handles_alignment_zero() {
        assert_eq!(round_up_pow2(123, 0), Some(123));
        assert_eq!(round_up_pow2(17, 8), Some(24));
        assert_eq!(round_up_pow2(16, 8), Some(16));
    }

    #[test]
    fn is_pic_standard_import_recognises_wasi_sdk_set() {
        let mem = DylinkImport {
            module: "env".into(),
            name: "memory".into(),
            flags: 0,
        };
        assert!(is_pic_standard_import(&mem));

        let got_func = DylinkImport {
            module: "GOT.func".into(),
            name: "malloc".into(),
            flags: 0,
        };
        assert!(!is_pic_standard_import(&got_func));

        let random = DylinkImport {
            module: "env".into(),
            name: "some_custom_symbol".into(),
            flags: 0,
        };
        assert!(!is_pic_standard_import(&random));
    }
}
