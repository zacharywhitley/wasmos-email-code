//! Higher-level runtime entry points.
//!
//! Both v1 (return-0-on-failure) and v2 (`out_err_ptr` diagnostic
//! slot) exports for parse, instantiate, and call — plus the ADR-0026
//! `wasmos:host/grants-introspect` grants family and the trap-recovery
//! trio.
//!
//! # v2 exports.
//!
//! The v2 family adds an `out_err_ptr` argument mirroring the host-side
//! error protocol (`u32 tag | u32 payload_len | u32 payload_ptr | u32
//! trap_subtag` — 16 bytes total). On any failure path the guest writes
//! a non-zero tag plus, when a message is available, a payload buffer
//! allocated on the dispatch scratch stack. The host frees that payload
//! via `wasmcm_free(payload_ptr, payload_len)` once it has copied the
//! bytes out.
//!
//! v1 symbols remain published for backward compatibility; they collapse
//! every failure to `0` and always operate on empty argument frames.

#![allow(
    clippy::cast_ptr_alignment,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::match_same_arms,
    clippy::items_after_statements
)]

use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use wasmcm_canonical::ComponentValue;
use wasmcm_runtime::{HostCallbackDispatch, HostProviderId, ImportedInstance, RuntimeError};

use crate::allocator::{dispatch_alloc, dispatch_free};
use crate::codec;
use crate::host_imports as h;
use crate::runtime_state::{with_state, GrantRecord, HostProviderHandle};

use super::sandwich;

/// Wall 28k: dump 16 u64 words in a window around `base`, one diag
/// record per word. Emits at signed byte offsets -64, -56, ..., -8,
/// 0, 8, ..., 56 relative to `base`. `data0` = signed offset (low
/// 32 bits are the i32 offset, high 32 = 0); `data1` = raw u64.
///
/// # Safety
///
/// `base` must be a live wasm pointer with 64 bytes of readable memory
/// on each side. Called from `wasmcm_call_export_v2` where `base =
/// args.as_ptr()` — the Rust heap chunk args lives in easily has that
/// window headroom (args is far from wasm memory address 0, and dlmalloc
/// carves adjacent chunks that keep the following window mapped too).
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
unsafe fn neighbor_dump(base: *const u8, op: u32) {
    // Fast-path: skip the 16 unaligned reads entirely when the diag
    // ring is disabled. In production this is the common case.
    if !unsafe { crate::diag::is_enabled() } {
        return;
    }
    let offsets: [i32; 16] = [
        -64, -56, -48, -40, -32, -24, -16, -8, 0, 8, 16, 24, 32, 40, 48, 56,
    ];
    for off in offsets {
        let word =
            unsafe { core::ptr::read_unaligned(base.wrapping_offset(off as isize).cast::<u64>()) };
        let off_bits = off as u32 as u64;
        unsafe { crate::diag::record(op, off_bits, word) };
    }
}

/// Wall 28m: walk dlmalloc chunks forward from `chunk_start`, one diag
/// entry per chunk, stopping when `head` size is 0 or non-INUSE
/// (mmapped-flagged), or after `max_steps` iterations. `chunk_start`
/// is the chunk pointer (i.e. `args.as_ptr() - 8`), not the user data
/// pointer.
///
/// # Safety
///
/// `chunk_start` must be a valid dlmalloc chunk pointer. The walk
/// dereferences at increasing offsets; if any chunk header is corrupt
/// enough that `head & !7` overflows or leaves the mapped region, the
/// next unaligned read will trap — that trap itself is a signal.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
unsafe fn chunk_walk_forward(chunk_start: *const u8, max_steps: u32) {
    // Fast-path: skip the walker loop entirely when diag is off.
    if !unsafe { crate::diag::is_enabled() } {
        return;
    }
    // Bounds: stay within a 4 MiB window past `chunk_start`. A corrupt
    // head that claims a bogus size larger than that stops the walk
    // rather than OOB-trapping wasm on the next read.
    let base = chunk_start as usize;
    let mut cur = chunk_start;
    let max_offset: usize = 4 * 1024 * 1024;
    for _ in 0..max_steps {
        let offset_now = (cur as usize).wrapping_sub(base);
        if offset_now > max_offset {
            break;
        }
        // Read 8 bytes: prev_foot (low 32) + head (high 32).
        let word = unsafe { core::ptr::read_unaligned(cur.cast::<u64>()) };
        let offset = offset_now as u32 as u64;
        unsafe {
            crate::diag::record(crate::diag::op::CHUNK_WALK_FORWARD, offset, word);
        }
        // Head is the high 32 bits: size + 3 flag bits.
        let head = (word >> 32) as u32;
        let size = (head & !0x7u32) as usize;
        // A "reasonable" next-chunk size: at least min_chunk_size (16)
        // and at most 1 MiB (any real chunk this walker will meet is
        // way below that; larger values point to corruption).
        if size < 16 || size > 1024 * 1024 {
            break;
        }
        cur = cur.wrapping_add(size);
    }
}

/// Wall 28n: heap-wide chunk walker that emits diag entries ONLY when
/// a chunk header looks corrupt. This lets us cross many thousands of
/// chunks without flooding the 2048-slot ring. Emits a final
/// `CHUNK_WALK_END` summary with the total chunks visited + bytes
/// traversed.
///
/// # Safety
///
/// Same contract as [`chunk_walk_forward`]. The walker terminates on
/// out-of-range `head` values (< 16 or > 64 MiB) or after crossing a
/// 128 MiB total window from `chunk_start`, whichever comes first.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
unsafe fn chunk_walk_anomalies_only(chunk_start: *const u8) {
    if !unsafe { crate::diag::is_enabled() } {
        return;
    }
    let base = chunk_start as usize;
    let mut cur = chunk_start;
    let max_offset: usize = 128 * 1024 * 1024;
    let mut visited: u32 = 0;
    loop {
        let offset_now = (cur as usize).wrapping_sub(base);
        if offset_now > max_offset {
            break;
        }
        let word = unsafe { core::ptr::read_unaligned(cur.cast::<u64>()) };
        let head = (word >> 32) as u32;
        let size = (head & !0x7u32) as usize;
        // Chunk flag semantics (dlmalloc/wasm32):
        //   PINUSE = 1<<0  — previous chunk is in-use
        //   CINUSE = 1<<1  — THIS chunk is in-use
        //   FLAG4  = 1<<2  — reserved
        // A "free" chunk has CINUSE clear. dlmalloc's top chunk is
        // always free and legitimately huge (hundreds of MiB) — the
        // remainder of the heap segment. Treating it as an anomaly
        // masks real corruption further down the walk.
        let cinuse = head & 0x2 != 0;
        // Anomaly: in-use chunks are size-bounded (~4 MiB is a generous
        // cap for real payloads in this workload). Free chunks can
        // legitimately be huge if they're the top chunk. So only in-use
        // out-of-range sizes count as anomalies.
        let is_anomaly = size < 16 || (cinuse && size > 4 * 1024 * 1024);
        if is_anomaly {
            unsafe {
                crate::diag::record(
                    crate::diag::op::CHUNK_WALK_ANOMALY,
                    offset_now as u32 as u64,
                    word,
                );
                // Wall 28n²: dump the 32 bytes of payload immediately
                // following the anomalous header — those are either
                // the free-list next/prev pointers (if dlmalloc
                // considers this chunk free) or user data (if it
                // considers it in-use). Either way the bytes are the
                // fingerprint of whoever wrote here.
                let payload_base = cur.wrapping_add(8);
                for payload_off in [0u32, 8, 16, 24] {
                    let payload_word = core::ptr::read_unaligned(
                        payload_base
                            .wrapping_add(payload_off as usize)
                            .cast::<u64>(),
                    );
                    crate::diag::record(
                        crate::diag::op::CHUNK_WALK_ANOMALY_BYTES,
                        u64::from(payload_off),
                        payload_word,
                    );
                }
            }
            break;
        }
        // Also break if the size looks truly bogus for a walker (> 64
        // MiB is a chunk we shouldn't step into, even though it might
        // be legitimate for very large allocations).
        if size > 64 * 1024 * 1024 {
            break;
        }
        visited += 1;
        cur = cur.wrapping_add(size);
    }
    unsafe {
        crate::diag::record(
            crate::diag::op::CHUNK_WALK_END,
            u64::from(visited),
            (cur as usize).wrapping_sub(base) as u32 as u64,
        );
    }
}

/// Parse component bytes into a registered `ComponentHandle`.
///
/// `bytes_ptr` / `bytes_len` describe a buffer in guest memory
/// (usually written there by the host via [`wasmcm_alloc`] +
/// `HostEngine::memory_write`).
///
/// Returns the component-handle on success, or `0` on failure. Detailed
/// error information is not yet plumbed back through the ABI — a
/// follow-on adds an error-out slot mirroring the host-side error
/// protocol. For M11 the coarse "success / fail" signal is enough for
/// the Endive smoke test.
///
/// # Safety
///
/// `bytes_ptr..bytes_ptr+bytes_len` must be a valid range in guest
/// memory.
#[no_mangle]
pub extern "C" fn wasmcm_parse(bytes_ptr: u32, bytes_len: u32) -> u32 {
    // SAFETY: caller warrants the range.
    let bytes = unsafe { core::slice::from_raw_parts(bytes_ptr as *const u8, bytes_len as usize) };
    // v2 reconstruction pass is transparent to non-stripped inputs.
    // The v1 wire (this coarse `wasmcm_parse` shape, no err slot)
    // silently returns 0 on any reconstruction failure — the caller
    // gets no diagnostic. New callers should use `wasmcm_parse_v2`,
    // which does surface the reconstruction message.
    let reconstructed = match wasmcm_parser::stripped::reconstruct_if_stripped(
        bytes,
        crate::precompiled_registry::lookup_bytes_by_hash,
    ) {
        Ok(v) => v,
        Err(_) => return 0,
    };
    let parsed = match wasmcm_parser::parse(&reconstructed) {
        Ok(c) => c,
        Err(_) => return 0,
    };
    // ADR-015 INV-5: with_state now RefCell-checks re-entrancy.
    with_state(|state| state.register_component(Arc::new(parsed)).0)
}

/// Instantiate a component previously returned by [`wasmcm_parse`].
///
/// Returns the instance-handle on success, `0` on failure.
///
/// # Safety
///
/// `component_handle` must be a value returned by an earlier
/// `wasmcm_parse` call on this guest.
#[no_mangle]
pub extern "C" fn wasmcm_instantiate(component_handle: u32) -> u32 {
    // ADR-015 INV-5: with_state now RefCell-checks re-entrancy.
    with_state(|state| {
        let Some(component) = state
            .components
            .get(component_handle as usize)
            .and_then(Option::as_ref)
            .cloned()
        else {
            return 0;
        };
        match state.runtime.instantiate(component.clone()) {
            Ok(inst) => state.register_instance(component, inst).0,
            Err(_) => 0,
        }
    })
}

/// Call a named component export.
///
/// `arg_frame_ptr` / `arg_frame_len` is the component-value argument
/// list encoded as a length-prefixed buffer of `ComponentValue`
/// serialisations (schema in `docs/engine-onboarding.md` §Component
/// value wire format). For M11 this entry point supports the empty
/// signature only — a follow-on wires in the full component-value
/// codec.
///
/// Returns a result-frame pointer allocated on the dispatch stack, or
/// `0` on failure or empty result. The host frees the frame via
/// [`wasmcm_free`].
///
/// # Safety
///
/// See parameter contracts above.
#[no_mangle]
pub extern "C" fn wasmcm_call_export(
    instance_handle: u32,
    name_ptr: u32,
    name_len: u32,
    _arg_frame_ptr: u32,
) -> u32 {
    // SAFETY: caller warrants the name buffer.
    let name_bytes =
        unsafe { core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize) };
    let Ok(name) = core::str::from_utf8(name_bytes) else {
        return 0;
    };

    // SAFETY: leaf export.
    unsafe {
        with_state(|state| {
            let Some((_, instance)) = state
                .instances
                .get_mut(instance_handle as usize)
                .and_then(Option::as_mut)
            else {
                return 0;
            };
            // For M11 the arg frame is not yet decoded; we only support
            // zero-arg exports. Extending this to the full component
            // value codec is the follow-on that pairs with the Endive
            // component test.
            let args: [ComponentValue; 0] = [];
            let engine_ptr: *mut _ = state.runtime.engine_mut();
            let Ok(results) = instance.call_export(&mut *engine_ptr, name, &args) else {
                // Every runtime failure collapses to "0" on the wire.
                // Detailed diagnostics land through the follow-on
                // error-out slot; for M11 the coarse signal is what
                // the smoke test needs.
                let _ = RuntimeError::MissingExport(alloc::string::String::new());
                return 0;
            };
            encode_result_frame(&results)
        })
    }
}

/// Legacy length-prefixed result-frame encoder retained for the v1
/// [`wasmcm_call_export`] shim. Every [`ComponentValue`] variant is
/// serialised as its tag byte followed by a fixed-width payload — the
/// v1 encoder punts on non-scalar payloads and returns `0` if any
/// non-scalar arm shows up. The full [`codec`] handles those in the v2
/// path.
///
/// Layout (u32 count | { u8 tag, 3 pad, u64 payload } * count).
fn encode_result_frame(results: &[ComponentValue]) -> u32 {
    if results.is_empty() {
        return 0;
    }
    let entry_size = 12; // u32 tag + u64 payload, padded to 4-byte multiple
    let total = 4 + entry_size * results.len();
    // SAFETY: dispatch scratch; host frees with wasmcm_free.
    let ptr = unsafe { dispatch_alloc(total, 8) };
    if ptr.is_null() {
        return 0;
    }
    #[allow(clippy::cast_possible_truncation)]
    unsafe {
        core::ptr::write_unaligned(ptr.cast::<u32>(), results.len() as u32);
    }
    for (i, r) in results.iter().enumerate() {
        let entry = unsafe { ptr.add(4 + i * entry_size) };
        let (tag, payload): (u8, u64) = match r {
            ComponentValue::Bool(b) => (0, u64::from(*b)),
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S8(v) => (1, u64::from(*v as u8)),
            ComponentValue::U8(v) => (2, u64::from(*v)),
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S16(v) => (3, u64::from(*v as u16)),
            ComponentValue::U16(v) => (4, u64::from(*v)),
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S32(v) => (5, u64::from(*v as u32)),
            ComponentValue::U32(v) => (6, u64::from(*v)),
            #[allow(clippy::cast_sign_loss)]
            ComponentValue::S64(v) => (7, *v as u64),
            ComponentValue::U64(v) => (8, *v),
            ComponentValue::F32(v) => (9, u64::from(v.to_bits())),
            ComponentValue::F64(v) => (10, v.to_bits()),
            ComponentValue::Char(c) => (11, u64::from(*c as u32)),
            _ => {
                // Non-scalar aggregate: bail out. This is the M11
                // follow-on scope. Release the buffer so we do not
                // leak dispatch scratch.
                unsafe { dispatch_free(ptr, total) };
                return 0;
            }
        };
        unsafe {
            core::ptr::write_unaligned(entry.cast::<u8>(), tag);
            core::ptr::write_unaligned(entry.add(4).cast::<u64>(), payload);
        }
    }
    ptr as u32
}

// v2 exports — see module docs for the shared `out_err_ptr` wire.

/// Write a fully-formed error into the caller's `out_err_ptr` slot.
/// The slot is a fixed 16-byte layout (`u32 tag | u32 payload_len |
/// u32 payload_ptr | u32 trap_subtag`).
///
/// `tag` is one of the [`h::HOST_ERR_*`] constants. `msg` (may be empty)
/// is copied into a dispatch-scratch buffer whose lifetime spans until
/// the host calls [`wasmcm_free`] on `(payload_ptr, payload_len)`.
/// `trap_subtag` is only meaningful when `tag == HOST_ERR_TRAP`.
///
/// Silently no-ops if `out_err_ptr == 0` — callers that pass a null
/// slot have opted out of detailed diagnostics.
pub(super) fn write_err(out_err_ptr: u32, tag: u32, msg: &str, trap_subtag: u32) {
    if out_err_ptr == 0 {
        return;
    }
    let (payload_ptr, payload_len) = if msg.is_empty() {
        (0u32, 0u32)
    } else {
        // SAFETY: dispatch_alloc with 1-byte alignment; the host frees
        // via wasmcm_free(payload_ptr, payload_len).
        let bytes = msg.as_bytes();
        let ptr = unsafe { dispatch_alloc(bytes.len(), 1) };
        if ptr.is_null() {
            (0u32, 0u32)
        } else {
            // SAFETY: buffer just allocated at `bytes.len()`.
            unsafe {
                core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            }
            #[allow(clippy::cast_possible_truncation)]
            (ptr as u32, bytes.len() as u32)
        }
    };
    // SAFETY: caller warrants a 16-byte writable region at out_err_ptr.
    unsafe {
        let slot = out_err_ptr as *mut u8;
        core::ptr::write_unaligned(slot.cast::<u32>(), tag);
        core::ptr::write_unaligned(slot.add(4).cast::<u32>(), payload_len);
        core::ptr::write_unaligned(slot.add(8).cast::<u32>(), payload_ptr);
        core::ptr::write_unaligned(slot.add(12).cast::<u32>(), trap_subtag);
    }
}

/// Map a [`RuntimeError`] to a `(host_err_tag, message, trap_subtag)`
/// triple for [`write_err`]. Kept next to the v2 exports so the shape
/// stays in one place.
pub(super) fn err_of_runtime(e: &RuntimeError) -> (u32, String, u32) {
    match e {
        RuntimeError::Engine(inner) => match inner {
            wasmcm_host_api::Error::Malformed(s) => (h::HOST_ERR_MALFORMED, s.clone(), 0),
            wasmcm_host_api::Error::Invalid(s) => (h::HOST_ERR_INVALID, s.clone(), 0),
            wasmcm_host_api::Error::Unlinkable(s) => (h::HOST_ERR_UNLINKABLE, s.clone(), 0),
            wasmcm_host_api::Error::Uninstantiable(s) => {
                (h::HOST_ERR_UNINSTANTIABLE, s.clone(), 0)
            }
            wasmcm_host_api::Error::Compile(s) => (h::HOST_ERR_COMPILE, s.clone(), 0),
            wasmcm_host_api::Error::Trap(code) => {
                // Diagnostic uplift: prefix every trap message with the
                // Rust Debug of the TrapCode variant, so a browser-side
                // consumer that only sees a garbled/empty message still
                // learns which arm fired. Cheap to add; regression-safe.
                let variant_tag = alloc::format!("[TrapCode::{code:?}] ");
                let (sub, msg) = match code {
                    wasmcm_host_api::TrapCode::Unreachable => (
                        h::HOST_TRAP_UNREACHABLE,
                        "guest wasm hit an unreachable instruction (no site info)".to_string(),
                    ),
                    wasmcm_host_api::TrapCode::MemoryOutOfBounds => {
                        (h::HOST_TRAP_MEMORY_OUT_OF_BOUNDS, String::new())
                    }
                    wasmcm_host_api::TrapCode::TableOutOfBounds => {
                        (h::HOST_TRAP_TABLE_OUT_OF_BOUNDS, String::new())
                    }
                    wasmcm_host_api::TrapCode::IndirectCallTypeMismatch => {
                        (h::HOST_TRAP_INDIRECT_CALL_TYPE_MISMATCH, String::new())
                    }
                    wasmcm_host_api::TrapCode::IntegerDivideByZero => {
                        (h::HOST_TRAP_INTEGER_DIVIDE_BY_ZERO, String::new())
                    }
                    wasmcm_host_api::TrapCode::IntegerOverflow => {
                        (h::HOST_TRAP_INTEGER_OVERFLOW, String::new())
                    }
                    wasmcm_host_api::TrapCode::InvalidConversionToInteger => {
                        (h::HOST_TRAP_INVALID_CONVERSION_TO_INTEGER, String::new())
                    }
                    wasmcm_host_api::TrapCode::NullReference => {
                        (h::HOST_TRAP_NULL_REFERENCE, String::new())
                    }
                    wasmcm_host_api::TrapCode::CastFailure => {
                        (h::HOST_TRAP_CAST_FAILURE, String::new())
                    }
                    wasmcm_host_api::TrapCode::StackOverflow => {
                        (h::HOST_TRAP_STACK_OVERFLOW, String::new())
                    }
                    wasmcm_host_api::TrapCode::Interrupted => {
                        (h::HOST_TRAP_INTERRUPTED, String::new())
                    }
                    wasmcm_host_api::TrapCode::Other(s) => (h::HOST_TRAP_OTHER, s.clone()),
                };
                (h::HOST_ERR_TRAP, alloc::format!("{variant_tag}{msg}"), sub)
            }
            wasmcm_host_api::Error::UnsupportedFeature(s) => {
                (h::HOST_ERR_UNSUPPORTED, s.clone(), 0)
            }
            wasmcm_host_api::Error::InvalidHandle => {
                (h::HOST_ERR_INVALID_HANDLE, String::new(), 0)
            }
            wasmcm_host_api::Error::Io(s) => (h::HOST_ERR_IO, s.clone(), 0),
        },
        RuntimeError::Canonical(_)
        | RuntimeError::MissingExport(_)
        | RuntimeError::NotALift(_)
        | RuntimeError::TypeMismatch { .. }
        | RuntimeError::PostReturnDebtViolation(_)
        | RuntimeError::MissingPostReturn { .. }
        | RuntimeError::Resource(_)
        | RuntimeError::Unsupported(_)
        | RuntimeError::UnknownResourceType { .. }
        | RuntimeError::UnknownResourceId { .. }
        | RuntimeError::UnsatisfiedImport { .. }
        | RuntimeError::ImportedExportMissing { .. }
        // ADR-015 D-2 landings — the three reentrancy arms surface here
        // as INVALID with the full `Display` payload so a host debugger
        // sees the specific ReentrancyKind / operation-name diagnostic.
        // Promoting to a dedicated wire tag is orthogonal (waits on the
        // v3 host_err_tag namespace); the current wire keeps ABI stable.
        | RuntimeError::Reentrancy(_)
        | RuntimeError::ReentryIntoInstance { .. }
        | RuntimeError::CallerMediatedCallRequired { .. } => {
            (h::HOST_ERR_INVALID, alloc::format!("{e}"), 0)
        }
    }
}

/// Parse component bytes into a registered `ComponentHandle`.
///
/// v2 variant of [`wasmcm_parse`] — reports parse failures through
/// `out_err_ptr` using the same wire format as the host-side error
/// slot.
///
/// # v2-stripped components
///
/// If the incoming bytes carry the `wasmcm-decomposed-v1` marker
/// custom section (see [`wasmcm_parser::stripped`]), this entry point
/// transparently reconstructs the full component using the
/// precompiled registry's byte-side lookup
/// ([`crate::precompiled_registry::lookup_bytes_by_hash`]) BEFORE
/// handing the bytes to [`wasmcm_parser::parse`]. Non-stripped
/// components take a single passthrough allocation and proceed
/// unchanged.
///
/// Any hash referenced by the marker section but not registered via
/// [`wasmcm_provide_precompiled_module_with_bytes`] surfaces as an
/// `HOST_ERR_MALFORMED` with the hex hash embedded in the message.
///
/// # Safety
///
/// See [`wasmcm_parse`]. `out_err_ptr` must point at a writable 16-byte
/// region in guest memory (or be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_parse_v2(bytes_ptr: u32, bytes_len: u32, out_err_ptr: u32) -> u32 {
    // SAFETY: caller warrants the range.
    let bytes = unsafe { core::slice::from_raw_parts(bytes_ptr as *const u8, bytes_len as usize) };
    // v2 reconstruction pass. On non-stripped inputs this returns a
    // fresh Vec that is a byte-copy of the input; the extra allocation
    // is one-time-per-parse and dwarfed by the parser's own IR
    // building. Splicing an owned Vec (rather than borrowing) means the
    // downstream `wasmcm_parser::parse` sees a stable byte-slice with a
    // lifetime that outlives this function's scope.
    let reconstructed = match wasmcm_parser::stripped::reconstruct_if_stripped(
        bytes,
        crate::precompiled_registry::lookup_bytes_by_hash,
    ) {
        Ok(v) => v,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_MALFORMED, &msg, 0);
            return 0;
        }
    };
    let parsed = match wasmcm_parser::parse(&reconstructed) {
        Ok(c) => c,
        Err(e) => {
            write_err(
                out_err_ptr,
                h::HOST_ERR_MALFORMED,
                &alloc::format!("{e}"),
                0,
            );
            return 0;
        }
    };
    // ADR-015 INV-5: with_state itself now RefCell-checks for
    // re-entrancy; leaf-export claim still holds and the runtime
    // borrow-tracker upholds it.
    with_state(|state| state.register_component(Arc::new(parsed)).0)
}

/// Instantiate a component previously returned by [`wasmcm_parse`] or
/// [`wasmcm_parse_v2`]. v2 variant of [`wasmcm_instantiate`].
///
/// # Safety
///
/// See [`wasmcm_instantiate`]. `out_err_ptr` mirrors [`wasmcm_parse_v2`].
#[no_mangle]
pub extern "C" fn wasmcm_instantiate_v2(component_handle: u32, out_err_ptr: u32) -> u32 {
    // ADR-015 INV-5: with_state upholds the leaf-export claim internally.
    with_state(|state| {
        let Some(component) = state
            .components
            .get(component_handle as usize)
            .and_then(Option::as_ref)
            .cloned()
        else {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID_HANDLE,
                "component handle out of range",
                0,
            );
            return 0;
        };
        match state.runtime.instantiate(component.clone()) {
            Ok(inst) => state.register_instance(component, inst).0,
            Err(e) => {
                let (tag, msg, sub) = err_of_runtime(&e);
                write_err(out_err_ptr, tag, &msg, sub);
                0
            }
        }
    })
}

/// ADR-0026 (wasmos) §Rollout F.6a — instantiate a parsed
/// component and attach a per-instance grant table populated from
/// a router-produced grants frame (v1 layout, matching
/// `wasmcm_cm_host::encode_translated_caps_frame`).
///
/// Wire layout of the grants frame:
///
/// ```text
///   u32 LE: count (0 permits an empty grants table)
///   for each grant:
///     u32 LE: len(name) | UTF-8 name bytes
///     u32 LE: len(body) | opaque router bytes
/// ```
///
/// `grants_frame_len == 0` is treated as `count == 0` — the
/// instance is registered via
/// [`crate::runtime_state::RuntimeState::register_instance_with_grants`]
/// with an empty vector (distinguishable from the pre-F.6a
/// [`wasmcm_instantiate_v2`] path, whose grants slot lands as
/// `None`).
///
/// Grants storage is deliberately opaque to `wasmcm-runtime` at
/// F.6a: the guest-facing WIT surface that lets a workload
/// enumerate its own grants is deferred to **F.6b** (a new
/// `wasmos:host/grants-introspect` interface routed through the
/// host-callback dispatch chain). Today the records land, sit in
/// the parallel `instance_grants` vec, and are inspectable only
/// by host-side testing via
/// [`crate::runtime_state::RuntimeState::grants_for`].
///
/// # Errors
///
/// - `HOST_ERR_INVALID_HANDLE` — component handle out of range.
/// - `HOST_ERR_INVALID` — grants frame malformed (short count
///   header, truncated row, name not valid UTF-8).
///
/// # Safety
///
/// The grants frame range must be a valid guest-memory span. Same
/// caller warranty as [`wasmcm_instantiate_with_imports_v2`].
#[no_mangle]
pub extern "C" fn wasmcm_instantiate_with_grants_v1(
    component_handle: u32,
    grants_frame_ptr: u32,
    grants_frame_len: u32,
    out_err_ptr: u32,
) -> u32 {
    let grants = match decode_grants_frame(grants_frame_ptr, grants_frame_len) {
        Ok(g) => g,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, msg, 0);
            return 0;
        }
    };
    with_state(|state| {
        let Some(component) = state
            .components
            .get(component_handle as usize)
            .and_then(Option::as_ref)
            .cloned()
        else {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID_HANDLE,
                "component handle out of range",
                0,
            );
            return 0;
        };
        match state.runtime.instantiate(component.clone()) {
            Ok(inst) => {
                state
                    .register_instance_with_grants(component, inst, grants)
                    .0
            }
            Err(e) => {
                let (tag, msg, sub) = err_of_runtime(&e);
                write_err(out_err_ptr, tag, &msg, sub);
                0
            }
        }
    })
}

/// wasmos ADR-0026 §F.6e step 4 (2026-08-12) — combined
/// grants+imports instantiate. Union of
/// [`wasmcm_instantiate_with_grants_v1`] (F.6a) and
/// [`wasmcm_instantiate_with_imports_v2`]: decodes both frames,
/// resolves the host-provider entries the imports frame names,
/// instantiates the component with the resulting import map, and
/// registers the resulting instance with its grants slot
/// populated.
///
/// Enables the F.6e WasmCm-lane path where a workload's
/// `wasmcm:host/grants-introspect@0.1.0` import routes through a
/// host-side provider (wasmos `WasmosGrantsIntrospectProvider`)
/// while the same workload's `grants` slot on the runtime-guest
/// state is populated for F.6d readback.
///
/// Either frame may be empty (`_len == 0`), matching the
/// behaviour of the two parent exports. All-empty degrades to
/// [`wasmcm_instantiate_v2`] exactly (no grants attached, no
/// import routing).
///
/// # Errors
/// - `HOST_ERR_INVALID_HANDLE` — component handle out of range,
///   or imports frame references an unknown provider handle.
/// - `HOST_ERR_INVALID` — grants or imports frame is malformed
///   (per the respective decoder's diagnostic).
/// - Runtime errors surfaced by
///   `wasmcm_runtime::Runtime::instantiate_with_imports`.
///
/// # Safety
/// Both frame ranges must be valid guest-memory spans; every
/// embedded `name_ptr` / `name_len` slice in the imports frame
/// must be too. `out_err_ptr` mirrors the standard error slot.
#[no_mangle]
pub extern "C" fn wasmcm_instantiate_with_grants_and_imports_v1(
    component_handle: u32,
    grants_frame_ptr: u32,
    grants_frame_len: u32,
    imports_frame_ptr: u32,
    imports_frame_len: u32,
    out_err_ptr: u32,
) -> u32 {
    // Decode both frames up front — a malformed frame surfaces as
    // a clean HOST_ERR_INVALID before touching the runtime.
    let grants = match decode_grants_frame(grants_frame_ptr, grants_frame_len) {
        Ok(g) => g,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, msg, 0);
            return 0;
        }
    };
    let imports = match sandwich::decode_imports_frame(imports_frame_ptr, imports_frame_len) {
        Ok(v) => v,
        Err(msg) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, msg, 0);
            return 0;
        }
    };

    // Follow `wasmcm_instantiate_with_imports_v2`'s three-phase
    // pattern for re-entry safety under JSPI: prep + resolve under
    // one `with_state` borrow → instantiate outside any borrow →
    // register under a brief re-borrow.
    struct Prepared {
        component: Arc<wasmcm_ir::Component>,
        resolved: Vec<(String, u32, u32, Option<wasmcm_runtime::HostCallbackMemory>)>,
        runtime_ptr: *mut wasmcm_runtime::Runtime<crate::host_engine::HostEngineWasm>,
    }

    let prep_result: Result<Prepared, (u32, String, u32)> = with_state(|state| {
        let Some(component) = state
            .components
            .get(component_handle as usize)
            .and_then(Option::as_ref)
            .cloned()
        else {
            return Err((
                h::HOST_ERR_INVALID_HANDLE,
                String::from("component handle out of range"),
                0,
            ));
        };
        let mut resolved: Vec<(String, u32, u32, Option<wasmcm_runtime::HostCallbackMemory>)> =
            Vec::with_capacity(imports.len());
        for row in &imports {
            let Some(entry) = state.host_provider(HostProviderHandle(row.provider_handle)) else {
                let msg = alloc::format!(
                    "imports frame references unknown host provider handle {} for '{}'",
                    row.provider_handle,
                    row.name,
                );
                return Err((h::HOST_ERR_INVALID_HANDLE, msg, 0));
            };
            resolved.push((
                row.name.to_string(),
                row.provider_handle,
                entry.num_funcs,
                entry.memory,
            ));
        }
        let runtime_ptr: *mut _ = &mut state.runtime;
        Ok(Prepared {
            component,
            resolved,
            runtime_ptr,
        })
    });
    let Prepared {
        component,
        resolved,
        runtime_ptr,
    } = match prep_result {
        Ok(p) => p,
        Err((tag, msg, sub)) => {
            write_err(out_err_ptr, tag, &msg, sub);
            return 0;
        }
    };

    // Build import map — mirror of _v2's construction.
    let mut import_map: BTreeMap<String, ImportedInstance<'_>> = BTreeMap::new();
    for (name, provider_handle, num_funcs, provider_memory) in resolved {
        let dispatch: HostCallbackDispatch = alloc::sync::Arc::new(move |func_idx, args| {
            sandwich::host_callback_dispatch(provider_handle, func_idx, args)
        });
        import_map.insert(
            name,
            ImportedInstance::HostCallback {
                provider_id: HostProviderId(provider_handle),
                num_funcs,
                dispatch,
                memory: provider_memory,
            },
        );
    }

    // Phase 2: no with_state borrow live — safe against JSPI
    // re-entry through host-callback constructor code.
    // SAFETY: runtime_ptr remains valid across the borrow gap as
    // long as GLOBAL.inner isn't cleared. Same discipline _v2 uses.
    let instantiate_result =
        unsafe { (*runtime_ptr).instantiate_with_imports(component.clone(), import_map) };

    match instantiate_result {
        Ok(inst) => with_state(|state| {
            state
                .register_instance_with_grants(component, inst, grants)
                .0
        }),
        Err(e) => {
            let (tag, msg, sub) = err_of_runtime(&e);
            write_err(out_err_ptr, tag, &msg, sub);
            0
        }
    }
}

/// Decode the v1 grants frame produced by
/// `wasmcm_cm_host::encode_translated_caps_frame`. Returns a
/// diagnostic string on any malformation so
/// [`wasmcm_instantiate_with_grants_v1`] can surface it as
/// `HOST_ERR_INVALID`.
fn decode_grants_frame(ptr: u32, len: u32) -> Result<Vec<GrantRecord>, &'static str> {
    if len == 0 {
        return Ok(Vec::new());
    }
    if len < 4 {
        return Err("grants frame too short for count header");
    }
    // SAFETY: caller warrants the buffer range.
    let bytes = unsafe { core::slice::from_raw_parts(ptr as *const u8, len as usize) };
    let count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let mut out = Vec::with_capacity(count as usize);
    let mut off: usize = 4;
    for _ in 0..count {
        // name length + bytes
        if off + 4 > bytes.len() {
            return Err("grants frame truncated at name length");
        }
        let name_len =
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                as usize;
        off += 4;
        if off + name_len > bytes.len() {
            return Err("grants frame truncated at name bytes");
        }
        let name = core::str::from_utf8(&bytes[off..off + name_len])
            .map_err(|_| "grants frame name is not valid utf-8")?
            .to_string();
        off += name_len;
        // body length + bytes
        if off + 4 > bytes.len() {
            return Err("grants frame truncated at body length");
        }
        let body_len =
            u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
                as usize;
        off += 4;
        if off + body_len > bytes.len() {
            return Err("grants frame truncated at body bytes");
        }
        let body = bytes[off..off + body_len].to_vec();
        off += body_len;
        out.push(GrantRecord { name, body });
    }
    Ok(out)
}

/// ADR-0026 (wasmos) §Rollout F.6d — read back the per-instance
/// grants table populated by [`wasmcm_instantiate_with_grants_v1`].
/// Enables host-side verification of the F.6a wire round-trip +
/// lets an outer runtime (wasmos-runtime) mirror the runtime-guest
/// view into its own InstanceRecord grants list without re-deriving
/// from the caller's original `caps` list.
///
/// Wire layout of the returned frame is identical to the input
/// frame [`wasmcm_instantiate_with_grants_v1`] consumes (matches
/// `wasmcm_cm_host::encode_translated_caps_frame`):
///
/// ```text
///   u32 LE: count
///   for each grant:
///     u32 LE: len(name) | UTF-8 name bytes
///     u32 LE: len(body) | opaque router bytes
/// ```
///
/// Returns a pointer to a freshly-allocated frame; the host reads
/// the count header, decodes the frame, then calls
/// [`wasmcm_free`] with `(ptr, frame_bytes)` where `frame_bytes`
/// is the returned `out_len` value. On error (stale handle, or
/// the instance was created via a pre-F.6a path with `None`
/// grants), returns `0` and sets `out_err_ptr` to the standard
/// 16-byte err struct.
///
/// # Errors
///
/// - `HOST_ERR_INVALID_HANDLE` — instance handle out of range OR
///   the instance was created via a pre-F.6a path (grants slot
///   is `None`, distinct from "instantiated with an empty grants
///   frame" which returns a 4-byte `[0,0,0,0]` empty-count frame).
///
/// # Safety
///
/// `out_len_ptr` must reference a writable 4-byte region; the
/// export writes the frame's total byte length there. `out_err_ptr`
/// must reference a writable 16-byte region (or be zero to opt out
/// of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_read_grants_v1(
    instance_handle: u32,
    out_len_ptr: u32,
    out_err_ptr: u32,
) -> u32 {
    with_state(|state| {
        let Some(grants) = state
            .instance_grants
            .get(instance_handle as usize)
            .and_then(Option::as_ref)
        else {
            write_err(
                out_err_ptr,
                h::HOST_ERR_INVALID_HANDLE,
                "instance handle out of range or created without a grants frame",
                0,
            );
            return 0;
        };

        // Encode the frame — exact layout mirror of
        // `wasmcm_cm_host::encode_translated_caps_frame`.
        let approx = 4 + grants
            .iter()
            .map(|g| 4 + g.name.len() + 4 + g.body.len())
            .sum::<usize>();
        let mut frame = Vec::with_capacity(approx);
        #[allow(clippy::cast_possible_truncation)]
        let count = grants.len() as u32;
        frame.extend_from_slice(&count.to_le_bytes());
        for g in grants {
            #[allow(clippy::cast_possible_truncation)]
            let name_len = g.name.len() as u32;
            frame.extend_from_slice(&name_len.to_le_bytes());
            frame.extend_from_slice(g.name.as_bytes());
            #[allow(clippy::cast_possible_truncation)]
            let body_len = g.body.len() as u32;
            frame.extend_from_slice(&body_len.to_le_bytes());
            frame.extend_from_slice(&g.body);
        }

        // Publish frame length to out_len_ptr + return the pointer.
        #[allow(clippy::cast_possible_truncation)]
        let frame_len = frame.len() as u32;
        // SAFETY: caller warrants a writable 4-byte region at out_len_ptr.
        unsafe {
            core::ptr::write_unaligned(out_len_ptr as *mut u32, frame_len);
        }
        // Allocate the return buffer + copy the frame in. The host
        // will free it via wasmcm_free(ptr, frame_len).
        // SAFETY: dispatch_alloc is safe to call with valid size/align.
        let ptr = unsafe { dispatch_alloc(frame_len as usize, 4) };
        if ptr.is_null() {
            write_err(
                out_err_ptr,
                h::HOST_ERR_IO,
                "wasmcm_read_grants_v1: alloc failed",
                0,
            );
            return 0;
        }
        // SAFETY: dispatch_alloc returned a valid frame_len-sized region.
        unsafe {
            core::ptr::copy_nonoverlapping(frame.as_ptr(), ptr, frame_len as usize);
        }
        ptr as u32
    })
}

/// Call a named component export, honouring the full argument codec
/// and reporting failures through `out_err_ptr`.
///
/// `arg_frame_ptr` / `arg_frame_len` is a [`codec::encode_frame`]
/// buffer of [`ComponentValue`] arguments. When `arg_frame_len == 0`
/// the codec treats the arguments as empty (matching the M11 v1
/// behaviour of the legacy [`wasmcm_call_export`]).
///
/// Returns a result frame pointer on success. The buffer begins with a
/// `u32 total_bytes_including_header` header — the host reads it,
/// consumes the frame via [`codec::decode_frame`], then calls
/// [`wasmcm_free`] with `(ptr, total_bytes)`. `0` is returned when the
/// export has no results (zero-length return list) *and* no error was
/// raised — the host checks `out_err_ptr` to disambiguate.
///
/// # Safety
///
/// See [`wasmcm_call_export`]. `out_err_ptr` must reference a writable
/// 16-byte region (or be zero to opt out of diagnostics).
#[no_mangle]
pub extern "C" fn wasmcm_call_export_v2(
    instance_handle: u32,
    name_ptr: u32,
    name_len: u32,
    arg_frame_ptr: u32,
    arg_frame_len: u32,
    out_err_ptr: u32,
) -> u32 {
    // Wall 28e diag: record entry with the fiber's scratch handle.
    // SAFETY: single-threaded wasm; no-op when diag disabled.
    unsafe {
        crate::diag::record(
            crate::diag::op::CALL_EXPORT_ENTER,
            u64::from(instance_handle),
            u64::from(arg_frame_len),
        );
        // Wall 28p reproducer support: burst-dump the first 128 bytes
        // (16 u64 words) of the arg frame so a post-mortem can
        // transcribe the exact bytes that produced a trap into the
        // wasmtime-side reproducer's TRAPPING_CALL_ARG_FRAME constant.
        // Guarded on diag::is_enabled() so production builds skip the
        // read pair entirely; only fires when arg_frame_len > 0.
        if arg_frame_len > 0 && crate::diag::is_enabled() {
            let cap = core::cmp::min(arg_frame_len as usize, 128);
            let words = cap / 8;
            let base = arg_frame_ptr as *const u8;
            for w in 0..words {
                let off = w * 8;
                // SAFETY: caller warrants arg_frame_ptr..+arg_frame_len
                // is a valid readable range; `off + 8 <= cap <= arg_frame_len`.
                let word = core::ptr::read_unaligned(base.add(off).cast::<u64>());
                crate::diag::record(
                    crate::diag::op::CALL_EXPORT_ARG_BYTE,
                    off as u64,
                    word,
                );
            }
        }
    }
    // Wall 28b: the JS loader (`wasmcm-runtime-guest-loader.mjs`
    // `#callExportAsync` / `#callExportSync`) has already called
    // `wasmcm_scratch_enter_call` before invoking us — the ACTIVE
    // scratch is already this fiber's dedicated heap-backed region.
    // Its paired `wasmcm_scratch_exit_call` fires after we return, so
    // we don't manage the region lifecycle here; we just allocate
    // return-frame bytes into whatever region is active.
    // SAFETY: caller warrants the name buffer.
    let name_bytes =
        unsafe { core::slice::from_raw_parts(name_ptr as *const u8, name_len as usize) };
    let Ok(name) = core::str::from_utf8(name_bytes) else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID,
            "export name is not valid utf-8",
            0,
        );
        unsafe {
            crate::diag::record(
                crate::diag::op::CALL_EXPORT_EXIT_ERR,
                u64::from(instance_handle),
                u64::from(h::HOST_ERR_INVALID),
            );
        }
        return 0;
    };

    // SAFETY: caller warrants the arg buffer range.
    let arg_bytes = if arg_frame_len == 0 {
        &[][..]
    } else {
        unsafe { core::slice::from_raw_parts(arg_frame_ptr as *const u8, arg_frame_len as usize) }
    };
    let mut args = match codec::decode_frame(arg_bytes) {
        Ok(a) => a,
        Err(e) => {
            write_err(out_err_ptr, h::HOST_ERR_INVALID, &e.to_string(), 0);
            unsafe {
                crate::diag::record(
                    crate::diag::op::CALL_EXPORT_EXIT_ERR,
                    u64::from(instance_handle),
                    u64::from(h::HOST_ERR_INVALID),
                );
            }
            return 0;
        }
    };

    // Wall 28i²: pin `args`'s fat pointer + capacity at entry so a
    // pre-drop comparison can detect any mutation of the Vec's meta.
    let args_entry_ptr = args.as_ptr() as usize as u32;
    #[allow(clippy::cast_possible_truncation)]
    let args_entry_meta = (args.capacity() as u32 as u64) | ((args.len() as u32 as u64) << 32);
    unsafe {
        crate::diag::record(
            crate::diag::op::ARGS_META_ENTRY,
            u64::from(args_entry_ptr),
            args_entry_meta,
        );
    }
    // Wall 28j: raw 16-byte read immediately preceding args.as_ptr().
    // See diag op ARGS_CHUNK_HEADER_ENTRY docs — this catches dlmalloc
    // chunk-header corruption at its source. SAFETY: single-threaded
    // wasm; args.as_ptr() is a live heap alloc, so ptr-8 and ptr-16
    // are always inside the wasm linear memory (Rust heap starts far
    // past address 16). The unaligned read tolerates ComponentValue
    // enum's 8-byte alignment.
    if !args.is_empty() && unsafe { crate::diag::is_enabled() } {
        let base = args.as_ptr() as *const u8;
        let hdr = unsafe { core::ptr::read_unaligned(base.wrapping_sub(8).cast::<u64>()) };
        let prev_tail = unsafe { core::ptr::read_unaligned(base.wrapping_sub(16).cast::<u64>()) };
        unsafe {
            crate::diag::record(crate::diag::op::ARGS_CHUNK_HEADER_ENTRY, hdr, prev_tail);
        }
        // Wall 28k: dump the 16 u64 words in the neighborhood of args.
        // 8 words before ([-64,-8]) + 8 words after (payload + next
        // chunk hdr [0..56]). data0 = signed byte offset (i32 in low
        // 32 bits), data1 = the raw u64. See NEIGHBOR_WORD_ENTRY doc.
        unsafe {
            neighbor_dump(base, crate::diag::op::NEIGHBOR_WORD_ENTRY);
        }
        // Wall 28o checkpoint 1: DISABLED — walker is heavy (22k+
        // chunks per walk) and doing this 4× per call has been
        // pushing renderDefault past its timeout. Keep the code
        // reachable so a future investigator can flip it on with the
        // (currently commented) recorder + walker call.
        // let _ = chunk_walk_anomalies_only;
    }

    // Wall 27 (JSPI re-entry safety): the `instance.call_export` below
    // can suspend the outer stack via JSPI (e.g., a host-callback
    // dispatched inside the guest awaits ONNX inference). While
    // suspended, JS can fire ANOTHER entry-point call that also reaches
    // `with_state` — and the RefCell inside `GLOBAL` traps on the
    // re-entrant `try_borrow_mut`. We therefore extract the raw
    // pointers we need to the runtime + instance under a *brief*
    // `with_state` borrow, drop that borrow, and only then invoke
    // `call_export`. See docs/wall-27-investigation.md for the full
    // trace of the re-entry.
    //
    // SAFETY of the raw-pointer handoff: on wasm32-unknown-unknown the
    // interpreter is single-threaded. The pointers stay valid as long
    // as no re-entering `with_state` closure mutates
    // `state.instances` (a push could reallocate the Vec, invalidating
    // `instance_ptr`) or reassigns `GLOBAL.inner` to `None` (which no
    // code path does). The re-entering callers observed on the adopt
    // pipeline route through the leaf `host_func_registry` (see
    // `wasmcm_dispatch_host_func`) and never touch `state.instances`.
    let lookup = with_state(|state| {
        let Some((_, instance)) = state
            .instances
            .get_mut(instance_handle as usize)
            .and_then(Option::as_mut)
        else {
            return None;
        };
        let instance_ptr: *mut wasmcm_runtime::RuntimeInstance = instance;
        let engine_ptr: *mut _ = state.runtime.engine_mut();
        Some((instance_ptr, engine_ptr))
    });
    let Some((instance_ptr, engine_ptr)) = lookup else {
        write_err(
            out_err_ptr,
            h::HOST_ERR_INVALID_HANDLE,
            "instance handle out of range",
            0,
        );
        unsafe {
            crate::diag::record(
                crate::diag::op::CALL_EXPORT_EXIT_ERR,
                u64::from(instance_handle),
                u64::from(h::HOST_ERR_INVALID_HANDLE),
            );
        }
        return 0;
    };
    // Wall 28e diag: record the raw pointers captured for the
    // Wall 27 dance. If these dangle across a suspend, that's the
    // bug we're hunting.
    unsafe {
        crate::diag::record(
            crate::diag::op::RAW_PTR_CAPTURE,
            instance_ptr as usize as u64,
            10, // tag: instance_ptr
        );
        crate::diag::record(
            crate::diag::op::RAW_PTR_CAPTURE,
            engine_ptr as usize as u64,
            11, // tag: engine_ptr
        );
    }

    // SAFETY: with_state borrow has been dropped; the raw pointers
    // remain valid per the invariant documented above. `call_export`
    // may suspend via JSPI without deadlocking / trapping the guest.
    //
    // Note: call_export can call our WebAssembly.Suspending host imports,
    // which invoke `scratch_get_active` before awaiting and
    // `scratch_set_active(saved)` after resuming — so `dispatch_alloc`
    // stays bound to THIS fiber's region across any suspend/resume
    // interleaving with other fibers.
    let results = unsafe {
        match (*instance_ptr).call_export(&mut *engine_ptr, name, &args) {
            Ok(r) => r,
            Err(e) => {
                let (tag, msg, sub) = err_of_runtime(&e);
                let prefixed = if msg.is_empty() {
                    alloc::format!("in call_export('{name}')")
                } else {
                    alloc::format!("in call_export('{name}'): {msg}")
                };
                write_err(out_err_ptr, tag, &prefixed, sub);
                crate::diag::record(
                    crate::diag::op::CALL_EXPORT_EXIT_ERR,
                    u64::from(instance_handle),
                    u64::from(tag),
                );
                return 0;
            }
        }
    };
    // Wall 28o checkpoint 2: heap-wide anomaly walk AFTER call_export
    // returned Ok. Compared to checkpoint 1, any NEW anomaly means the
    // corrupting OOB write happened DURING the call — pinning the
    // window to code inside `RuntimeInstance::call_export`.
    // Wall 28o checkpoint 2: DISABLED (see checkpoint 1 note).
    if results.is_empty() {
        unsafe {
            crate::diag::record(
                crate::diag::op::CALL_EXPORT_EXIT_OK,
                u64::from(instance_handle),
                0,
            );
        }
        return 0;
    }
    // Encode into a Vec, then copy into this fiber's scratch region.
    // The host reads the frame from that pointer and then calls
    // `wasmcm_free(ptr, len)` — the allocator's per-fiber lookup routes
    // that free back to THIS region even if another fiber has since
    // become the active one. When the region's cursor rewinds to 0 AND
    // it is retired (by scratch_exit_call below), the allocator drops
    // it so the Vec's backing memory returns to the global allocator.
    // Wall 28h: bracket the encode_frame + scratch copy so a post-mortem
    // can distinguish "trap inside encode" from "trap on frame's drop
    // after we returned". The frame Vec here is a routine dlmalloc heap
    // allocation; its chunk header is what dlmalloc's validate_size trips
    // on when a neighbour Vec earlier in the call clobbered the boundary.
    unsafe {
        crate::diag::record(
            crate::diag::op::ENCODE_FRAME_ENTER,
            u64::from(instance_handle),
            results.len() as u64,
        );
    }
    let frame = codec::encode_frame(&results);
    let ptr = unsafe { dispatch_alloc(frame.len(), 4) };
    if ptr.is_null() {
        write_err(
            out_err_ptr,
            h::HOST_ERR_IO,
            "dispatch scratch exhausted encoding result frame",
            0,
        );
        unsafe {
            crate::diag::record(
                crate::diag::op::CALL_EXPORT_EXIT_ERR,
                u64::from(instance_handle),
                u64::from(h::HOST_ERR_IO),
            );
        }
        return 0;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(frame.as_ptr(), ptr, frame.len());
    }
    unsafe {
        crate::diag::record(
            crate::diag::op::ENCODE_FRAME_EXIT,
            u64::from(instance_handle),
            frame.len() as u64,
        );
    }
    // Wall 28o checkpoint 3: DISABLED (see checkpoint 1 note).
    // Region lifecycle is managed by the JS loader — it will call
    // `wasmcm_scratch_exit_call(handle)` after we return.
    unsafe {
        crate::diag::record(
            crate::diag::op::CALL_EXPORT_EXIT_OK,
            u64::from(instance_handle),
            ptr as usize as u64,
        );
    }
    // Wall 28i: explicit ordered drops of the three heap Vecs so a
    // post-mortem pins which one's `free` trips `dlmalloc::validate_size`.
    // Without these, Rust's implicit-drop-on-return runs the same
    // sequence in reverse-declaration order but no diag entries land
    // between them — meaning any trap looks like "somewhere in the
    // return path". The `_ret` bind pushes the return-value computation
    // ahead of the drops (Rust drops before returning normally); we
    // read `ptr` into `_ret`, drop each Vec with a diag bracket, then
    // return `_ret`.
    #[allow(clippy::cast_possible_truncation)]
    let _ret = ptr as u32;
    unsafe { crate::diag::record(crate::diag::op::DROP_PROBE_PRE_FRAME, 0, 0) };
    drop(frame);
    unsafe { crate::diag::record(crate::diag::op::DROP_PROBE_POST_FRAME, 0, 0) };
    drop(results);
    unsafe { crate::diag::record(crate::diag::op::DROP_PROBE_POST_RESULTS, 0, 0) };
    // Wall 28i²: instead of `drop(args)`, drain per-element with
    // bracket probes. Trap → we see WHICH element index's inner drop
    // trips `validate_size`. See diag op comments 124-129.
    let args_meta_ptr = args.as_ptr() as usize as u32;
    #[allow(clippy::cast_possible_truncation)]
    let args_meta = (args.capacity() as u32 as u64) | ((args.len() as u32 as u64) << 32);
    unsafe {
        crate::diag::record(
            crate::diag::op::ARGS_META_PRE_DROP,
            u64::from(args_meta_ptr),
            args_meta,
        );
        // Compile-time size + calculated dealloc layout — critical for
        // reasoning about dlmalloc's `validate_size` when the chunk
        // header we snapshot matches but the assertion still trips.
        let cv_size = core::mem::size_of::<ComponentValue>() as u64;
        let cv_align = core::mem::align_of::<ComponentValue>() as u64;
        let dealloc_size = cv_size * (args.capacity() as u64);
        crate::diag::record(
            crate::diag::op::ARGS_META_PRE_DROP,
            (cv_size << 32) | cv_align,
            dealloc_size,
        );
    }
    // Wall 28j: paired reading at pre-drop time. If either u64 changed
    // from ARGS_CHUNK_HEADER_ENTRY, we've caught the corrupting write.
    if !args.is_empty() && unsafe { crate::diag::is_enabled() } {
        let base = args.as_ptr() as *const u8;
        let hdr = unsafe { core::ptr::read_unaligned(base.wrapping_sub(8).cast::<u64>()) };
        let prev_tail = unsafe { core::ptr::read_unaligned(base.wrapping_sub(16).cast::<u64>()) };
        unsafe {
            crate::diag::record(crate::diag::op::ARGS_CHUNK_HEADER_PRE_DROP, hdr, prev_tail);
        }
        // Wall 28k: paired neighborhood dump. Diff with the ENTRY dump
        // pinpoints exactly which 8-byte window changed.
        unsafe {
            neighbor_dump(base, crate::diag::op::NEIGHBOR_WORD_PRE_DROP);
        }
    }
    // Per-element pop drain is REQUIRED for correctness (Wall 28p's
    // dealloc-shell path leaks inner Vec/String allocations if we
    // don't drop elements first). The diag brackets around each pop
    // are cheap (fast bail when disabled) so we don't gate them.
    #[allow(clippy::cast_possible_truncation)]
    while let Some(elem) = args.pop() {
        let remaining = args.len() as u64;
        unsafe { crate::diag::record(crate::diag::op::ARG_ELEM_MID, remaining, 0) };
        drop(elem);
        unsafe { crate::diag::record(crate::diag::op::ARG_ELEM_POST, remaining, 0) };
    }
    // Wall 28k²: snapshot AFTER element drops, BEFORE shell drop. If
    // an element's drop wrote to args's chunk header (aliased UAF),
    // diff vs NEIGHBOR_WORD_PRE_DROP catches it here — the shell drop
    // is what's about to fail, so this is our last chance to see the
    // corruption in flight. Guarded by capacity — an empty (never-
    // allocated) `args` has a `NonNull::dangling()` pointer and reading
    // -64 from it would land near address 0 and OOB-trap.
    if args.capacity() > 0 {
        let base = args_meta_ptr as *const u8;
        unsafe {
            neighbor_dump(base, crate::diag::op::NEIGHBOR_WORD_POST_ELEMS);
            // Wall 28m: forward chunk-graph walk from args's chunk.
            // Follows `next = current + (head & !7)` up to 32 steps.
            chunk_walk_forward(base.wrapping_sub(8), 32);
            // Wall 28o checkpoint 4: DISABLED — see checkpoint 1 note.
            let _ = chunk_walk_anomalies_only;
        }
    }
    unsafe { crate::diag::record(crate::diag::op::ARGS_SHELL_PRE, 0, 0) };
    // Wall 28p (INTERIM MITIGATION): bypass Vec::drop and call
    // alloc::dealloc explicitly. Empirically this succeeds where
    // drop(args) trips dlmalloc validate_size — one clean end-to-end
    // render vs deterministic panic. Kept as the shipping path while
    // the underlying difference between Vec::drop's dealloc call and
    // this direct call is investigated. Elements were already popped
    // and dropped above, so no drop_in_place work is being skipped.
    {
        let cv_size = core::mem::size_of::<ComponentValue>();
        let cv_align = core::mem::align_of::<ComponentValue>();
        let cap = args.capacity();
        let ptr = args.as_mut_ptr() as *mut u8;
        core::mem::forget(args);
        if cap > 0 {
            let layout =
                unsafe { core::alloc::Layout::from_size_align_unchecked(cv_size * cap, cv_align) };
            unsafe {
                crate::diag::record(
                    crate::diag::op::EXPLICIT_DEALLOC_ARGS,
                    ptr as usize as u64,
                    ((cv_size * cap) as u32 as u64) | ((cv_align as u32 as u64) << 32),
                );
                alloc::alloc::dealloc(ptr, layout);
                crate::diag::record(crate::diag::op::EXPLICIT_DEALLOC_DONE, 0, 0);
            }
        }
    }
    unsafe { crate::diag::record(crate::diag::op::ARGS_SHELL_POST, 0, 0) };
    unsafe { crate::diag::record(crate::diag::op::DROP_PROBE_POST_ARGS, 0, 0) };
    _ret
}

/// Trap-recovery: reset every guest-side transient per-call state on
/// this runtime so a host can retry after catching a hard trap.
///
/// # Background
///
/// [`wasmcm_call_export_v2`], [`wasmcm_dispatch_host_func`], and every
/// other export that pushes a scope onto the runtime's transient
/// state (reentry guard entry, dispatch-scratch bump, ...) relies on
/// RAII / LIFO-free discipline to unwind that scope on normal return.
/// On the `wasm32-unknown-unknown` target a wasm trap or a Rust panic
/// (both lower to `unreachable`) unwinds the wasm stack WITHOUT
/// running Rust destructors, and without executing the paired
/// `wasmcm_free`/`dispatch_free` pops. Every one of those transient
/// scopes then stays "held" forever, and subsequent calls see stale
/// state:
///
/// * The reentrancy guard's active set retains the owner of the
///   trapped call — the next `call_export` on that instance fails
///   with `RuntimeError::ReentryIntoInstance` (surfaces as guest err
///   tag=2 "reentry into instance #N rejected").
/// * The dispatch-scratch bump watermark stays wherever the last
///   `cabi_import_realloc` / `write_err` / value-frame encoder
///   pushed it. Subsequent allocations start above the used region,
///   burning through the arena, and eventually a
///   dispatch-scratch-write reads a NEIGHBOUR field that a prior
///   aborted call left as a stale pointer + length — the host sees
///   this as "value frame truncated: need N got M" garbage return-
///   frame decode.
///
/// # Usage
///
/// The host's `callExport` / `dispatchHostCallback` wrapper should
/// wrap the raw call in a `try/catch`; on any caught error, invoke
/// this extern with the same `instance_handle` before rethrowing so
/// the next call can proceed. Recovery is safe in that scope: a
/// rejected promise from the promising-wrapped export means the wasm
/// stack unwound (trap / abort — the transient state definitely
/// leaked); a soft error returned via `out_err_ptr` returned
/// normally through Rust `?` (the state already unwound, so this
/// call is a no-op on each individual scope).
///
/// The `instance_handle` is used only for the reentry-guard clear —
/// the dispatch-scratch reset is process-wide, since the scratch
/// stack is a single module-scoped `static` shared by every export.
/// Passing a bogus handle (or `0`) still resets the scratch and
/// still returns cleanly; only the reentry-guard clear is skipped.
///
/// Returns a bitmask summarising what was cleared:
///
/// * bit 0 (`1`) — reentry-guard entry for this instance was cleared.
/// * bit 1 (`2`) — additional reentry-guard entries were also
///   cleared (deep-trap case where an outer→delegate→callback chain
///   leaked more than one).
/// * bit 2 (`4`) — the dispatch-scratch cursor was pushed forward by
///   some aborted call and has now been reset to zero.
///
/// A return of `0` means the runtime was already clean — no leaked
/// state. Safe to ignore the return value; the bitmask exists for
/// tests + host telemetry that want to observe whether recovery
/// actually fired.
///
/// # When NOT to call this
///
/// Never call this while a legitimate `call_export` is JSPI-parked
/// on the wasm stack — the parked frame still holds pointers into
/// the dispatch scratch and its resume would use them. Recovery
/// callers rely on JS-side try/catch to distinguish: a rejected
/// promise means the wasm stack unwound (trap / abort — safe to
/// reset), a resolved promise means the parked frame returned
/// normally (nothing to reset).
///
/// # Safety
///
/// Trivial: reads only the handle and mutates the guard's active set
/// (under its own internal lock) plus the module-scoped scratch
/// cursor. No user-supplied pointers dereferenced.
#[no_mangle]
pub extern "C" fn wasmcm_reset_after_trap(instance_handle: u32) -> u32 {
    // Bit 0/1: reentry guard reset. Try the per-instance clear first —
    // when the caller knows the instance, this is the minimum-blast-
    // radius option and avoids stripping owners for other in-flight
    // instances the caller doesn't know about. If additional owners
    // were left over from a deep trap that unwound multiple frames,
    // record that in bit 1.
    let mut bits = with_state(|state| {
        let mut acc: u32 = 0;
        if let Some((_, instance)) = state
            .instances
            .get(instance_handle as usize)
            .and_then(Option::as_ref)
        {
            if instance.force_release_reentry_entry_for_recovery() {
                acc |= 1;
            }
        }
        // Sweep any residual entries (from a deeper unwind). Bit 1
        // fires only if the per-instance clear above did NOT already
        // account for them.
        let extra = state
            .runtime
            .force_release_all_reentry_entries_for_recovery();
        if extra > 0 {
            acc |= 2;
        }
        acc
    });

    // Bit 2: dispatch-scratch reset. Independent of the instance
    // handle — the scratch is process-wide.
    // SAFETY: single-threaded target; the reset writes a static usize.
    let reclaimed = unsafe { crate::allocator::dispatch_reset() };
    if reclaimed > 0 {
        bits |= 4;
    }

    bits
}

/// Legacy alias for [`wasmcm_reset_after_trap`].
///
/// Kept so hosts pinned to the earlier extern name continue to work
/// without a wire-level change. The extended reset behaviour applies
/// through this entry point too — every host benefits from the
/// broader recovery, and the old name is source-compat.
///
/// Prefer [`wasmcm_reset_after_trap`] in new code — its return
/// bitmask carries strictly more information than the old
/// "0 vs 1" boolean.
///
/// # Safety
///
/// See [`wasmcm_reset_after_trap`].
#[no_mangle]
pub extern "C" fn wasmcm_reentry_release_after_trap(instance_handle: u32) -> u32 {
    // Preserve the historical return contract: 0 or 1, gated on
    // whether THIS instance's reentry entry was released. New
    // callers get the extra recovery for free (scratch reset + deep
    // sweep still happen) but the boolean shape they read from the
    // return is unchanged.
    let bits = wasmcm_reset_after_trap(instance_handle);
    u32::from((bits & 1) != 0)
}
