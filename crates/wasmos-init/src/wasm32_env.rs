// wasm32 cdylib needs a panic handler + a global allocator. On host
// targets Rust's std handler + allocator apply automatically. On
// wasm32 we ship a tiny hand-rolled bump allocator so Phase 1 stays
// dependency-clean; a real deployment can swap `#[global_allocator]`
// for dlmalloc/lol_alloc later.

use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

const HEAP_SIZE: usize = 256 * 1024; // 256 KiB — comfortable for Phase-1 bootstrap.

#[repr(align(16))]
struct Heap(UnsafeCell<[u8; HEAP_SIZE]>);
// Bootstrap is single-threaded per §2 of ADR-0006.
unsafe impl Sync for Heap {}

static HEAP: Heap = Heap(UnsafeCell::new([0u8; HEAP_SIZE]));
static mut OFFSET: usize = 0;

struct BumpAlloc;

unsafe impl GlobalAlloc for BumpAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let base = HEAP.0.get() as *mut u8;
        let start = OFFSET;
        let aligned = (start + layout.align() - 1) & !(layout.align() - 1);
        let end = aligned + layout.size();
        if end > HEAP_SIZE {
            return core::ptr::null_mut();
        }
        OFFSET = end;
        base.add(aligned)
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {
        // Bump allocator: bootstrap runs to completion or aborts;
        // memory is reclaimed by exiting the guest.
    }
}

#[global_allocator]
static ALLOCATOR: BumpAlloc = BumpAlloc;

/// Rewind the bump allocator to a clean state and zero the region it
/// handed out. Called at the end of `wizer_initialize` so Wizer's
/// linear-memory snapshot doesn't ship the transient bootstrap
/// allocations as new data segments. The zero-fill matters because
/// Wizer records the post-init memory image byte-for-byte; zeroed
/// pages compress into wasm's "elide the zero data" shape that
/// wasm-opt (post-wizer pass) collapses out. See
/// `docs/design/wasmos-delivery.md` §12.4.2 for the size-budget
/// rationale.
///
/// # Safety
///
/// Caller must ensure no live references point into the region
/// `HEAP[..OFFSET]` — i.e. every value allocated on the bump heap
/// since the last reset has been dropped. The `POST_BOOT` cell is
/// deliberately kept out of the bump heap (it lives in the module's
/// data section) so it survives this reset unharmed.
#[cfg(feature = "wizer")]
pub(crate) unsafe fn reset_bump_heap() {
    let used = OFFSET;
    if used > 0 {
        let base = HEAP.0.get().cast::<u8>();
        core::ptr::write_bytes(base, 0, used);
    }
    OFFSET = 0;
}
