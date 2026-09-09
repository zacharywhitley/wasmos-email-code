//! Wall 28p mitigation — a Vec drop path that bypasses the trap
//! `wasmcm_call_export_v2`'s return-path `drop(args)` hits.
//!
//! # Background
//!
//! In the return path of [`crate::exports::wasmcm_call_export_v2`],
//! dropping the decoded `Vec<ComponentValue>` for args (via the
//! ordinary `drop(args)`) deterministically trips dlmalloc's
//! `validate_size` assertion at line 1207 with `psize <= size +
//! max_overhead` under the facade-render-probe workload — even though
//! args's own chunk header + a 128-byte window around it are provably
//! intact when the trap fires. See the walls 28g-28p investigation
//! notes for the full evidence chain.
//!
//! Empirically, calling `alloc::alloc::dealloc(ptr, layout)` directly
//! with `mem::forget(args)` — same ptr, same layout the Vec's Drop
//! path would use — succeeds where `drop(args)` traps. Wall 28p ships
//! this as the fix in `wasmcm_call_export_v2`. This module extracts
//! the same pattern as a helper so sibling call-export dispatchers
//! (currently `crate::wit_bindings::CallableInstance::call_export`)
//! don't need to reproduce the eight lines by hand.
//!
//! # Why per-element pop before the shell drop
//!
//! Elements of `Vec<ComponentValue>` own their own heap allocations
//! (strings, list<u8> payloads, nested records). If we
//! `mem::forget(vec)` before dropping the elements, those inner
//! allocations leak. Popping element-by-element with `Vec::pop`
//! forces each element's own `Drop` impl to run in isolation — those
//! individual drops have NOT been observed to trap.

use alloc::vec::Vec;
use wasmcm_canonical::ComponentValue;

/// Drop a `Vec<ComponentValue>` in a way that avoids the Wall 28p
/// `Vec::drop` trap. Semantically equivalent to `drop(v)` — every
/// element's `Drop` runs and the backing storage is freed — but the
/// backing-storage free is done via a direct `alloc::alloc::dealloc`
/// call rather than through Vec's own Drop machinery.
///
/// Safe: no `unsafe` in the public signature. The internal
/// `mem::forget` + `alloc::dealloc` pair is sound because we compute
/// the exact `Layout` `Vec` would have used (`size_of::<T>() * cap`,
/// `align_of::<T>()`) and pass it to the same global allocator.
pub fn drop_component_value_vec(mut v: Vec<ComponentValue>) {
    // Phase 1: drain elements individually. Each element's own Drop
    // impl (String, inner Vec, nested Record's Vec, ...) runs here.
    // These per-element drops have not been observed to trap; only
    // the outer Vec's shell drop does.
    while let Some(elem) = v.pop() {
        drop(elem);
    }
    // Phase 2: free the backing storage directly, bypassing
    // Vec::Drop → RawVec::Drop.
    let cv_size = core::mem::size_of::<ComponentValue>();
    let cv_align = core::mem::align_of::<ComponentValue>();
    let cap = v.capacity();
    let ptr = v.as_mut_ptr() as *mut u8;
    core::mem::forget(v);
    if cap > 0 {
        // SAFETY: `Layout::from_size_align_unchecked` is called with
        // (size_of::<T>() * cap, align_of::<T>()) — the exact layout
        // `Layout::array::<T>(cap)` would compute for a Vec::<T> with
        // this capacity. `alloc::dealloc` receives the pointer + layout
        // pair that matches the original allocation done by the Vec
        // (via `Global::allocate`, which uses the same global
        // allocator). No aliasing because we just consumed `v`.
        let layout = unsafe {
            core::alloc::Layout::from_size_align_unchecked(cv_size * cap, cv_align)
        };
        unsafe { alloc::alloc::dealloc(ptr, layout) };
    }
}
