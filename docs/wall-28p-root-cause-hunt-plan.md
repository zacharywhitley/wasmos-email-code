# Wall 28p root-cause hunt plan

**Status:** OPEN. Wall 28p ships as a mitigation, not a root-cause fix. This file lays out the concrete next-step plan for whoever picks up the true-cause hunt so they don't have to reinvent it.

## What Wall 28p is

Commit `f74a0fd` (`fix(runtime-guest): Wall 28p — bypass Vec::drop of args to unblock first-render trap`) and follow-up `654bebb` (`fix(runtime-guest): extract Wall 28p drop_safe helper + apply to wit_bindings sibling`). In both `wasmcm_call_export_v2` and `wit_bindings::CallableInstance::call_export`, the `Vec<ComponentValue>` decoded from the incoming args frame is dropped through `crate::drop_safe::drop_component_value_vec(v)` — a helper that:

1. Drains elements one-by-one with `Vec::pop()` (so each element's own `Drop` runs)
2. `mem::forget`s the empty Vec shell
3. Calls `alloc::alloc::dealloc(ptr, layout)` directly

Semantically equivalent to `drop(v)`. But empirically, `drop(v)` traps dlmalloc's `validate_size` assertion (`dlmalloc.rs:1207: psize <= size + max_overhead`) on the first vtkImageMapper create call in the facade-render-probe, while the explicit dealloc succeeds. All 6 iterations of the pixel-equivalence gate now run to completion; before Wall 28p they all trapped.

## What's been ruled out (walls 28g-28n)

- **Wall 28g** — scratch Vec relocation (per-fiber HeapScratch `Vec::reserve` moving the buffer under a live pointer): does not fire in the trapping session.
- **Wall 28h** — phase brackets in `RuntimeInstance::call_export_core`: every phase (lower / invoke / lift / post-return / encode-frame) completes cleanly with its EXIT event before the trap.
- **Wall 28i** — drop probes bracketing `frame`, `results`, `args`: only `drop(args)` traps. `drop(frame)` and `drop(results)` succeed 3/3 in every observed run.
- **Wall 28j** — args's own chunk header (bytes at `ptr - 8..0`): identical at call entry and at pre-drop. Not mutated.
- **Wall 28k** — 128-byte window around args: every u64 word is unchanged across three checkpoints (entry / pre-drop / post-element-drops).
- **Wall 28m** — 32-chunk forward walk from args's chunk: all chunks look valid.
- **Wall 28n** — heap-wide anomaly walk (with CINUSE filter added — see `feedback_dlmalloc_walker_cinuse` memory): occasionally finds a corrupt chunk far from args in the same run, but not consistently in the trapping call.
- Rust std source trace: `Vec::drop → drop_in_place(zero-len slice) → RawVec::drop → RawVecInner::deallocate → Global::deallocate → dealloc_nonnull → __rust_dealloc(ptr, 48, 8)`. The explicit path is `alloc::alloc::dealloc(ptr, layout) → dealloc_nonnull → __rust_dealloc(ptr, 48, 8)`. IDENTICAL arguments to `__rust_dealloc`.

## Working hypothesis

Some Rust allocation elsewhere in the interpreter's call-export path OOB-writes into a chunk whose header ends up on dlmalloc's smallbin/treebin free-list. When `drop(args)` runs, dlmalloc's `validate_size` fails on THAT chunk (not args) during bin walking. The explicit-dealloc path traverses the same free-list in a slightly different order — either because a different call frame's stack layout keeps args's chunk cold in the bin lookup, or because bypassing `drop_in_place<[T]>(zero-len)` skips a small allocation whose creation-timing shifts which chunk dlmalloc examines. The mitigation works by luck of ordering, not by fixing the actual OOB write.

## Concrete next-step plan (for the next investigator)

### Step 1 — build a wasmtime-side reproducer

The browser-JSPI-WebGPU workload is too large a domain. Reduce to a minimal wasmtime host that drives the same failing call:

1. In `wasm-cm/adapters/wasmtime-core/`, add a test that instantiates the exact runtime-guest.wasm + the exact vtk-component-with-webgpu.wasm the facade-mirror uses. Sources are at:
   - runtime-guest: `~/git/wit-js-bindgen/examples/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm`
   - component: `~/git/vtk-wasm/component/out/vtk-component-with-webgpu.wasm`
2. Register the same 21 providers the facade-mirror wires (`packages/demo-substrate/src/dicom/runtime-guest-boot.ts` shows them). For host-callback bodies that would hit WebGPU, install a **synchronous stub** — the trap doesn't need real GPU state to fire, per `project_wall_28p_mitigation`.
3. Drive `wasmcm_call_export_v2` with the argLen=58 frame captured from the trapping call (probe output at `probe14.out` seq 116 in cornerstone-wasm scratchpad has the exact `arg_frame_ptr` + bytes at entry).

Success criterion: `drop(args)` traps under wasmtime the same way it does in the browser. If it doesn't reproduce, the JSPI-suspend interleaving IS load-bearing and step 2 applies. If it does, skip to step 3.

### Step 2 — add a canary allocator (if wasmtime reproducer doesn't fire)

Wrap `std::alloc::System` with a canary tracker:

- Pre / post 32-byte canary pattern around each user allocation
- On free: verify canaries intact; if not, panic with a stack trace naming the ALLOCATION SITE (via `alloc::backtrace::Backtrace`)

Two obstacles to overcome:

1. The runtime-guest crate deliberately does NOT set `#[global_allocator]` (see the preamble in `crates/wasmcm-runtime-guest/src/lib.rs` — thiserror transitively pulls std whose default allocator conflicts as a lang-item duplicate). Path forward: introduce a thin `wasmcm-runtime-guest-debug` sibling crate that sets the global allocator + a `--features canary` gate, and have the pixel-equivalence probe boot that variant instead. The main crate keeps its current behaviour for production.
2. Canary tracking on wasm32 with a ring of thousands of allocations per call is expensive. Use a bounded LRU (last 4096 allocs) — the corrupting write is close in time to the corrupted-chunk detection.

Success criterion: canary trip fires on the OOB write, backtrace names the source function.

### Step 3 — read the actual dlmalloc bin state

If the wasmtime reproducer fires but a debugger attach on wasmtime is still opaque:

- Patch dlmalloc-0.2.13 locally: add `#[cfg(debug_assertions)] fn dump_all_bins(&self)` that walks every smallbin + treebin and prints each chunk's `(addr, prev_size, head, size, flags)`. Call it right before the panic in `validate_size` (line 1206).
- Rebuild std with the patched dlmalloc via `-Zbuild-std`. Or vendor dlmalloc-0.2.13 into the runtime-guest crate directly and set it as `#[global_allocator]` — bypasses std's copy.
- Read the dump; the anomalous chunk stands out (bogus size, wrong-magic head bits).

Success criterion: dump identifies the poisoned bin entry; correlate its address with earlier probe allocations to find the culprit.

### Step 4 — remove Wall 28p

Once the OOB write is identified and fixed, both mitigation sites can revert to `drop(v)`:

- `crates/wasmcm-runtime-guest/src/exports/entry_points.rs::wasmcm_call_export_v2` — the explicit dealloc block
- `crates/wasmcm-runtime-guest/src/wit_bindings.rs::CallableInstance::call_export` — the `drop_safe` call
- `crates/wasmcm-runtime-guest/src/drop_safe.rs` — the whole file

Verify the pixel-equivalence gate stays at "6/6 iterations complete" (though it will still show `PIXEL_MISMATCH` until the vt-wasm contrast-inversion bug is fixed — see the `project_contrast_inversion` cornerstone-wasm memory).

## References

- Instrumentation infrastructure: `crates/wasmcm-runtime-guest/src/diag.rs` (walls 28g-28p diag ops), `src/exports/entry_points.rs` (probes + walker), `src/drop_safe.rs` (the mitigation)
- Panic recovery: `src/lib.rs::install_panic_hook` (Wall 28f)
- cornerstone-wasm memories: `project_wall_28p_mitigation`, `feedback_dlmalloc_walker_cinuse`, `project_contrast_inversion`
- Commits: `4406a1c` (28g-28n instrumentation), `4e39071` (28n²-28p refinements), `f74a0fd` (28p fix), `654bebb` (drop_safe helper), `dbefb4a` (workspace fmt)
