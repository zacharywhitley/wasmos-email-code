//! `shared_memory.*` checks — the `wasmos:shared-memory` capability
//! (Phase 8e / ADR-0029 §12).
//!
//! When declared, the runtime supports the round trip:
//!
//! 1. `Runtime::create_shared_memory(descriptor)` returns an opaque
//!    [`SharedMemory`] handle without error.
//! 2. The handle reports `size_pages() == descriptor.min_pages`.
//! 3. The handle reports `data_size_bytes() == min_pages *
//!    WASM_PAGE_SIZE`.
//! 4. `handle.clone_handle()` returns a second handle pointing at the
//!    same allocation (same `as_any()` pointer).
//! 5. `create_shared_memory(desc)` with `desc.max_pages <
//!    desc.min_pages` returns an error, not a valid handle.
//!
//! When NOT declared, adapters may either return
//! `CapabilityUnavailable` (the default trait body does exactly this)
//! or panic. The check skips on adapters that don't declare — same
//! shape as Phase 8a-d capability checks.
//!
//! [`SharedMemory`]: wasmos_runtime_api::shared_memory::SharedMemory

use wasmos_runtime_api::capability::well_known::WASMOS_SHARED_MEMORY;
use wasmos_runtime_api::shared_memory::{SharedMemoryDescriptor, WASM_PAGE_SIZE};
use wasmos_runtime_api::Runtime;

use crate::report::{ConformanceReport, Outcome};

/// Run every shared-memory check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    create_and_query_shared_memory(runtime, report).await;
    clone_handle_shares_the_backing(runtime, report).await;
    invalid_descriptor_is_rejected(runtime, report).await;
}

/// The primary positive-path check: create a 2..4-page shared memory
/// and verify size queries return the right values.
async fn create_and_query_shared_memory<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    if !runtime.metadata().capabilities().contains(&WASMOS_SHARED_MEMORY) {
        report.record(
            "shared_memory.create_and_query_shared_memory",
            Outcome::Skipped(
                "runtime does not declare wasmos:shared-memory — the check is contingent on the \
                 capability being declared"
                    .to_string(),
            ),
        );
        return;
    }

    let outcome = match runtime.create_shared_memory(SharedMemoryDescriptor::new(2, 4)).await {
        Ok(handle) => {
            if handle.size_pages() != 2 {
                Outcome::Failed(format!(
                    "size_pages() = {}, expected 2 (initial size must equal min_pages)",
                    handle.size_pages()
                ))
            } else if handle.data_size_bytes() != 2 * WASM_PAGE_SIZE {
                Outcome::Failed(format!(
                    "data_size_bytes() = {}, expected {} (min_pages * WASM_PAGE_SIZE)",
                    handle.data_size_bytes(),
                    2 * WASM_PAGE_SIZE,
                ))
            } else {
                Outcome::Passed
            }
        }
        Err(e) => Outcome::Failed(format!(
            "runtime declares wasmos:shared-memory but create_shared_memory failed: {e}"
        )),
    };
    report.record("shared_memory.create_and_query_shared_memory", outcome);
}

/// `clone_handle` must return a second handle pointing at the same
/// allocation. Girder relies on this: one shared region, N guest
/// handles, all sharing the underlying memory.
async fn clone_handle_shares_the_backing<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    if !runtime.metadata().capabilities().contains(&WASMOS_SHARED_MEMORY) {
        report.record(
            "shared_memory.clone_handle_shares_the_backing",
            Outcome::Skipped(
                "runtime does not declare wasmos:shared-memory".to_string(),
            ),
        );
        return;
    }

    let outcome = match runtime.create_shared_memory(SharedMemoryDescriptor::new(1, 2)).await {
        Ok(h1) => {
            let h2 = h1.clone_handle();
            let p1 = h1.as_any() as *const _ as *const ();
            let p2 = h2.as_any() as *const _ as *const ();
            if p1 != p2 {
                Outcome::Failed(
                    "clone_handle returned a handle pointing at a different allocation \
                     (the two as_any() pointers differ)"
                        .to_string(),
                )
            } else if h1.size_pages() != h2.size_pages() {
                Outcome::Failed(format!(
                    "cloned handles report different sizes: {} vs {}",
                    h1.size_pages(),
                    h2.size_pages(),
                ))
            } else {
                Outcome::Passed
            }
        }
        Err(e) => {
            Outcome::Failed(format!("create_shared_memory failed during clone check: {e}"))
        }
    };
    report.record("shared_memory.clone_handle_shares_the_backing", outcome);
}

/// A descriptor with `max_pages < min_pages` must not construct a
/// handle. Which error taxonomy the adapter surfaces (Internal vs
/// CapabilityUnavailable vs a runtime-specific variant) is
/// adapter-specific — the check only guards against the false-positive
/// where a broken descriptor silently produces a working handle.
async fn invalid_descriptor_is_rejected<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    if !runtime.metadata().capabilities().contains(&WASMOS_SHARED_MEMORY) {
        report.record(
            "shared_memory.invalid_descriptor_is_rejected",
            Outcome::Skipped(
                "runtime does not declare wasmos:shared-memory".to_string(),
            ),
        );
        return;
    }

    let outcome = match runtime.create_shared_memory(SharedMemoryDescriptor::new(4, 2)).await {
        Ok(_) => Outcome::Failed(
            "descriptor with max_pages (2) < min_pages (4) was accepted; the adapter must \
             reject invalid bounds"
                .to_string(),
        ),
        Err(_) => Outcome::Passed,
    };
    report.record("shared_memory.invalid_descriptor_is_rejected", outcome);
}
