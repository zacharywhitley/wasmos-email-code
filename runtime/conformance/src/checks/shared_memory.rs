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

use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use wasmos_runtime_api::capability::well_known::{
    WASMOS_SHARED_MEMORY, WASMOS_SHARED_MEMORY_IMPORTS,
};
use wasmos_runtime_api::component::ComponentSource;
use wasmos_runtime_api::shared_memory::{SharedMemoryDescriptor, WASM_PAGE_SIZE};
use wasmos_runtime_api::{
    CoreImportFn, CoreImports, CoreValue, ExecutionContext, Runtime, RuntimeError, RuntimeResult,
};

use crate::fixtures;
use crate::report::{ConformanceReport, Outcome};

/// Run every shared-memory check.
pub async fn run<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    create_and_query_shared_memory(runtime, report).await;
    clone_handle_shares_the_backing(runtime, report).await;
    invalid_descriptor_is_rejected(runtime, report).await;
    host_read_write_round_trip(runtime, report).await;
    shared_memory_import_backs_module_memory(runtime, report).await;
    girder_shape_composite_end_to_end(runtime, report).await;
}

/// The primary positive-path check: create a 2..4-page shared memory
/// and verify size queries return the right values.
async fn create_and_query_shared_memory<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_SHARED_MEMORY)
    {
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

    let outcome = match runtime
        .create_shared_memory(SharedMemoryDescriptor::new(2, 4))
        .await
    {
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
async fn clone_handle_shares_the_backing<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_SHARED_MEMORY)
    {
        report.record(
            "shared_memory.clone_handle_shares_the_backing",
            Outcome::Skipped("runtime does not declare wasmos:shared-memory".to_string()),
        );
        return;
    }

    let outcome = match runtime
        .create_shared_memory(SharedMemoryDescriptor::new(1, 2))
        .await
    {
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
        Err(e) => Outcome::Failed(format!(
            "create_shared_memory failed during clone check: {e}"
        )),
    };
    report.record("shared_memory.clone_handle_shares_the_backing", outcome);
}

/// A descriptor with `max_pages < min_pages` must not construct a
/// handle. Which error taxonomy the adapter surfaces (Internal vs
/// CapabilityUnavailable vs a runtime-specific variant) is
/// adapter-specific — the check only guards against the false-positive
/// where a broken descriptor silently produces a working handle.
async fn invalid_descriptor_is_rejected<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_SHARED_MEMORY)
    {
        report.record(
            "shared_memory.invalid_descriptor_is_rejected",
            Outcome::Skipped("runtime does not declare wasmos:shared-memory".to_string()),
        );
        return;
    }

    let outcome = match runtime
        .create_shared_memory(SharedMemoryDescriptor::new(4, 2))
        .await
    {
        Ok(_) => Outcome::Failed(
            "descriptor with max_pages (2) < min_pages (4) was accepted; the adapter must \
             reject invalid bounds"
                .to_string(),
        ),
        Err(_) => Outcome::Passed,
    };
    report.record("shared_memory.invalid_descriptor_is_rejected", outcome);
}

/// Phase 6.5.b — host-side byte read/write round-trip on a
/// [`wasmos_runtime_api::SharedMemory`] handle. Proves the adapter's
/// [`wasmos_runtime_api::SharedMemoryImpl::read`] +
/// [`wasmos_runtime_api::SharedMemoryImpl::write`] overrides are in
/// place (the trait defaults return a not-implemented error), that
/// reads see prior writes, and that out-of-bounds accesses surface
/// as errors rather than panicking or silently truncating.
async fn host_read_write_round_trip<R: Runtime>(runtime: &R, report: &mut ConformanceReport) {
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_SHARED_MEMORY)
    {
        report.record(
            "shared_memory.host_read_write_round_trip",
            Outcome::Skipped("runtime does not declare wasmos:shared-memory".to_string()),
        );
        return;
    }

    let mem = match runtime
        .create_shared_memory(SharedMemoryDescriptor::new(1, 1))
        .await
    {
        Ok(m) => m,
        Err(e) => {
            report.record(
                "shared_memory.host_read_write_round_trip",
                Outcome::Failed(format!("create_shared_memory: {e}")),
            );
            return;
        }
    };

    // 1. Empty read returns Vec::new — legal offset even at end-of-region.
    if let Err(e) = mem.read(0, 0) {
        report.record(
            "shared_memory.host_read_write_round_trip",
            Outcome::Failed(format!("empty read at offset 0 must succeed: {e}")),
        );
        return;
    }

    // 2. Write four bytes at offset 0.
    if let Err(e) = mem.write(0, &[0xDE, 0xAD, 0xBE, 0xEF]) {
        report.record(
            "shared_memory.host_read_write_round_trip",
            Outcome::Failed(format!("write four bytes: {e}")),
        );
        return;
    }

    // 3. Read them back.
    let read_back = match mem.read(0, 4) {
        Ok(v) => v,
        Err(e) => {
            report.record(
                "shared_memory.host_read_write_round_trip",
                Outcome::Failed(format!("read four bytes: {e}")),
            );
            return;
        }
    };
    if read_back != vec![0xDE, 0xAD, 0xBE, 0xEF] {
        report.record(
            "shared_memory.host_read_write_round_trip",
            Outcome::Failed(format!(
                "read-back mismatch: expected [DE AD BE EF], got {read_back:?}"
            )),
        );
        return;
    }

    // 4. Out-of-bounds write is refused, not silent.
    let size = mem.data_size_bytes();
    match mem.write(size, &[0u8]) {
        Ok(()) => {
            report.record(
                "shared_memory.host_read_write_round_trip",
                Outcome::Failed(format!(
                    "write of 1 byte at offset={size} (end of region) was accepted; \
                     bounds check must refuse it"
                )),
            );
            return;
        }
        Err(_) => {}
    }
    // 5. Out-of-bounds read is refused.
    match mem.read(size, 1) {
        Ok(_) => {
            report.record(
                "shared_memory.host_read_write_round_trip",
                Outcome::Failed(format!(
                    "read of 1 byte at offset={size} was accepted; bounds check must refuse"
                )),
            );
            return;
        }
        Err(_) => {}
    }

    report.record("shared_memory.host_read_write_round_trip", Outcome::Passed);
}

/// Phase 6.5.b — the load-bearing check for the shared-memory-import
/// wiring. Proves that:
///
///   1. `ExecutionContext::with_shared_memory_import(mod, name, mem)`
///      installs the memory as the module's imported memory at
///      instantiate time (guest instantiation succeeds; without the
///      wiring the linker would trap-stub the import at first use).
///   2. Bytes the host wrote via `mem.write` before instantiation are
///      visible to the guest via its `load` export — proves the guest
///      sees the same allocation, not a copy.
///   3. Bytes the guest writes via its `store` export are visible to
///      the host via `mem.read` — proves the region is genuinely
///      shared, not a snapshot at instantiate.
///
/// Uses [`fixtures::shared_memory_import_module`] — a WAT module
/// with `import "env" "mem" (memory 1 1 shared)` + `load` / `store`
/// byte exports.
async fn shared_memory_import_backs_module_memory<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // Gates on the finer WASMOS_SHARED_MEMORY_IMPORTS capability
    // (Session 4 split): this check passes a host-allocated shared
    // memory to the guest as an imported memory at instantiate
    // time. Adapters that support host-side allocation +
    // read/write but not the wire-as-guest-import path (WAMR)
    // declare WASMOS_SHARED_MEMORY without the -imports variant
    // and skip here.
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_SHARED_MEMORY_IMPORTS)
    {
        report.record(
            "shared_memory.shared_memory_import_backs_module_memory",
            Outcome::Skipped(
                "runtime does not declare wasmos:shared-memory-imports — the check passes a \
                 host-allocated SharedMemory to a guest at instantiate time"
                    .to_string(),
            ),
        );
        return;
    }

    // Descriptor uses matching min == max (== 1 page) because the
    // fixture WAT declares `(memory 1 1 shared)`; wasm-threads
    // validation refuses a memory whose declared bounds don't match
    // the runtime-provided memory's bounds.
    let mem = match runtime
        .create_shared_memory(SharedMemoryDescriptor::new(1, 1))
        .await
    {
        Ok(m) => m,
        Err(e) => {
            report.record(
                "shared_memory.shared_memory_import_backs_module_memory",
                Outcome::Failed(format!("create_shared_memory: {e}")),
            );
            return;
        }
    };

    // Host writes bytes BEFORE the guest is instantiated — the guest
    // must observe these via its `load` export, proving the region
    // is shared not copied.
    if let Err(e) = mem.write(0, &[42, 100]) {
        report.record(
            "shared_memory.shared_memory_import_backs_module_memory",
            Outcome::Failed(format!("host pre-write: {e}")),
        );
        return;
    }

    let source = ComponentSource::Bytes {
        bytes: fixtures::shared_memory_import_module(),
        name: Some("shared-memory-import".into()),
    };
    let module = match runtime.compile_module(source, Default::default()).await {
        Ok(m) => m,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "shared_memory.shared_memory_import_backs_module_memory",
                Outcome::Skipped("no core-module support".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "shared_memory.shared_memory_import_backs_module_memory",
                Outcome::Failed(format!("compile_module: {e}")),
            );
            return;
        }
    };

    // Clone the handle so we keep our own reference for post-instantiate
    // reads — the one passed via context is consumed into the linker.
    let host_view = mem.clone_handle();
    let ctx = ExecutionContext::new().with_shared_memory_import("env", "mem", mem);
    let mut instance = match runtime.instantiate_module(&module, ctx).await {
        Ok(i) => i,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "shared_memory.shared_memory_import_backs_module_memory",
                Outcome::Skipped("no instantiate_module".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "shared_memory.shared_memory_import_backs_module_memory",
                Outcome::Failed(format!("instantiate_module: {e}")),
            );
            return;
        }
    };

    // (2) Guest sees host-written bytes.
    match instance.call_function("load", &[CoreValue::I32(0)]).await {
        Ok(v) => match v.as_slice() {
            [CoreValue::I32(42)] => {}
            other => {
                report.record(
                    "shared_memory.shared_memory_import_backs_module_memory",
                    Outcome::Failed(format!(
                        "guest load(0) expected [I32(42)], got {other:?} — the memory \
                         handle did not back the module's import"
                    )),
                );
                return;
            }
        },
        Err(e) => {
            report.record(
                "shared_memory.shared_memory_import_backs_module_memory",
                Outcome::Failed(format!("guest load(0) failed: {e}")),
            );
            return;
        }
    };
    match instance.call_function("load", &[CoreValue::I32(1)]).await {
        Ok(v) => match v.as_slice() {
            [CoreValue::I32(100)] => {}
            other => {
                report.record(
                    "shared_memory.shared_memory_import_backs_module_memory",
                    Outcome::Failed(format!("guest load(1) expected [I32(100)], got {other:?}")),
                );
                return;
            }
        },
        Err(e) => {
            report.record(
                "shared_memory.shared_memory_import_backs_module_memory",
                Outcome::Failed(format!("guest load(1) failed: {e}")),
            );
            return;
        }
    };

    // (3) Guest writes byte 99 at offset 2 via its `store` export;
    // host must observe it.
    if let Err(e) = instance
        .call_function("store", &[CoreValue::I32(2), CoreValue::I32(99)])
        .await
    {
        report.record(
            "shared_memory.shared_memory_import_backs_module_memory",
            Outcome::Failed(format!("guest store(2, 99) failed: {e}")),
        );
        return;
    }
    match host_view.read(2, 1) {
        Ok(v) if v == vec![99] => {}
        Ok(other) => {
            report.record(
                "shared_memory.shared_memory_import_backs_module_memory",
                Outcome::Failed(format!(
                    "host read after guest store: expected [99], got {other:?} — the region \
                     is not shared between guest + host"
                )),
            );
            return;
        }
        Err(e) => {
            report.record(
                "shared_memory.shared_memory_import_backs_module_memory",
                Outcome::Failed(format!("host post-write read failed: {e}")),
            );
            return;
        }
    }

    let _ = WASM_PAGE_SIZE; // silence the unused-import warning if we ever drop the reference below
    report.record(
        "shared_memory.shared_memory_import_backs_module_memory",
        Outcome::Passed,
    );
}

/// Phase 6.5.c — the composite girder-shape check. Exercises Phase
/// 6.5 (core-module direct call), Phase 6.5.a (host-fn imports), and
/// Phase 6.5.b (shared-memory imports) TOGETHER on a single
/// instantiation to catch regressions where each primitive works in
/// isolation but they interact badly.
///
/// Girder's real workload maps onto this shape:
///   * shared memory = TVM data region
///   * imported host fn = host service call (log, allocation, callback)
///   * exported entry point = the guest job
///
/// The fixture module ([`fixtures::girder_shape_composite_module`])
/// exports `process(val: i32) -> i32` that:
///
///   1. Writes the low byte of `val` at shared-memory offset 0.
///   2. Calls `env.notify(0, 1)` — the host-fn import.
///   3. Returns `val * 2` — the direct-call return path.
///
/// The check verifies all three primitive paths after one call:
///   (a) `process(21)` returned `[I32(42)]` — direct call worked.
///   (b) Host read shared-memory offset 0 → sees `21` — guest wrote
///       into the same shared region the host holds a handle to.
///   (c) The `env.notify` capture recorded exactly one `(0, 1)` call
///       — the host fn was really invoked by the guest during the
///       same call frame that wrote to shared memory.
///
/// A regression that broke ANY of the three primitives (or their
/// interaction — e.g. the linker installing the shared memory
/// clobbers the func import) would fail this check.
async fn girder_shape_composite_end_to_end<R: Runtime>(
    runtime: &R,
    report: &mut ConformanceReport,
) {
    // Same gate as `shared_memory_import_backs_module_memory` —
    // this composite check depends on the wire-as-guest-import
    // half of the shared-memory primitive.
    if !runtime
        .metadata()
        .capabilities()
        .contains(&WASMOS_SHARED_MEMORY_IMPORTS)
    {
        report.record(
            "shared_memory.girder_shape_composite_end_to_end",
            Outcome::Skipped(
                "runtime does not declare wasmos:shared-memory-imports — the composite check \
                 passes a host-allocated shared memory to the guest as an import"
                    .to_string(),
            ),
        );
        return;
    }

    // Capture-side of the env.notify import: every call appends
    // (offset, len) into a Vec so the check can inspect the log
    // after the guest returns.
    #[derive(Clone, Default)]
    struct NotifyCapture {
        calls: Arc<Mutex<Vec<(i32, i32)>>>,
    }
    #[async_trait]
    impl CoreImportFn for NotifyCapture {
        async fn call(
            &self,
            _ctx: &mut wasmos_runtime_api::CoreImportContext<'_>,
            args: Vec<CoreValue>,
        ) -> RuntimeResult<Vec<CoreValue>> {
            match args.as_slice() {
                [CoreValue::I32(offset), CoreValue::I32(len)] => {
                    self.calls.lock().unwrap().push((*offset, *len));
                    Ok(vec![])
                }
                other => Err(RuntimeError::msg(format!(
                    "notify: expected [I32(_), I32(_)], got {other:?}"
                ))),
            }
        }
    }

    let mem = match runtime
        .create_shared_memory(SharedMemoryDescriptor::new(1, 1))
        .await
    {
        Ok(m) => m,
        Err(e) => {
            report.record(
                "shared_memory.girder_shape_composite_end_to_end",
                Outcome::Failed(format!("create_shared_memory: {e}")),
            );
            return;
        }
    };

    let source = ComponentSource::Bytes {
        bytes: fixtures::girder_shape_composite_module(),
        name: Some("girder-shape-composite".into()),
    };
    let module = match runtime.compile_module(source, Default::default()).await {
        Ok(m) => m,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "shared_memory.girder_shape_composite_end_to_end",
                Outcome::Skipped("no core-module support".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "shared_memory.girder_shape_composite_end_to_end",
                Outcome::Failed(format!("compile_module: {e}")),
            );
            return;
        }
    };

    let capture = NotifyCapture::default();
    let capture_view = capture.clone(); // for post-run inspection
    let host_view = mem.clone_handle(); // for post-run byte read

    let ctx = ExecutionContext::new()
        .with_shared_memory_import("env", "mem", mem)
        .with_core_imports(CoreImports::new().register("env", "notify", Arc::new(capture)));
    let mut instance = match runtime.instantiate_module(&module, ctx).await {
        Ok(i) => i,
        Err(RuntimeError::CapabilityUnavailable(_)) => {
            report.record(
                "shared_memory.girder_shape_composite_end_to_end",
                Outcome::Skipped("no instantiate_module".to_string()),
            );
            return;
        }
        Err(e) => {
            report.record(
                "shared_memory.girder_shape_composite_end_to_end",
                Outcome::Failed(format!("instantiate_module: {e}")),
            );
            return;
        }
    };

    // (a) direct-call return path.
    let ret = match instance
        .call_function("process", &[CoreValue::I32(21)])
        .await
    {
        Ok(v) => v,
        Err(e) => {
            report.record(
                "shared_memory.girder_shape_composite_end_to_end",
                Outcome::Failed(format!("process(21) failed: {e}")),
            );
            return;
        }
    };
    match ret.as_slice() {
        [CoreValue::I32(42)] => {}
        other => {
            report.record(
                "shared_memory.girder_shape_composite_end_to_end",
                Outcome::Failed(format!(
                    "process(21) expected [I32(42)] (val * 2), got {other:?} — direct call \
                     return path regressed"
                )),
            );
            return;
        }
    }

    // (b) shared-memory guest→host visibility. Guest wrote low byte
    // of 21 at offset 0; host must observe.
    match host_view.read(0, 1) {
        Ok(v) if v == vec![21] => {}
        Ok(other) => {
            report.record(
                "shared_memory.girder_shape_composite_end_to_end",
                Outcome::Failed(format!(
                    "host read at offset 0: expected [21], got {other:?} — shared-memory \
                     import did not back the module's memory, OR the direct-call path \
                     did not execute the guest's i32.store8"
                )),
            );
            return;
        }
        Err(e) => {
            report.record(
                "shared_memory.girder_shape_composite_end_to_end",
                Outcome::Failed(format!("host read after process: {e}")),
            );
            return;
        }
    }

    // (c) host-fn import invocation record.
    let calls = capture_view.calls.lock().unwrap().clone();
    if calls != vec![(0i32, 1i32)] {
        report.record(
            "shared_memory.girder_shape_composite_end_to_end",
            Outcome::Failed(format!(
                "env.notify call log: expected [(0, 1)] (one call from guest with \
                 offset=0, len=1), got {calls:?} — the core-fn import was NOT invoked \
                 by the guest during the composite call"
            )),
        );
        return;
    }

    report.record(
        "shared_memory.girder_shape_composite_end_to_end",
        Outcome::Passed,
    );
}
