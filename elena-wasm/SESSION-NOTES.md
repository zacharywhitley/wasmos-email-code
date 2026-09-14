# Phase 1 Session Notes

State of the WasmOS–Elena Reactive UI Integration.

## Status (2026-08-02) — end-to-end working

`node packages/sdk/src/spike.mjs` runs the counter through its
full lifecycle:

```
[spike] mountView OK — viewId=counter-1
[spike] metadata: id=counter-1 applicationInstance=wasmos-ui-test-components/counter version=0 placement=browser
[spike] snapshot: version=0 rootId=counter:root nodeCount=5
[spike] initial counter value: '42'
[spike] command(increment by 3) accepted — commandId=cnt-counter-1-1
[spike] counter value after increment: '45' (version 1)
[spike] detach OK
[spike] shutdown OK
```

## What ships

`PLAN.md` §13 steps 1–6 complete and green:

- **Step 1–3** (WIT, workspace scaffold, protocol codegen).
- **Step 4** — `crates/wasmos-ui-test-components/` builds the
  `counter.component.wasm` (async `mount`/`command`,
  `stream<PatchSet>`, `own<view-session>`).
- **Step 5** — `crates/wasmos-ui-provider/` (metadata factory) and
  `crates/wasmos-ui-runtime/` (session actor + builder). Uses
  wasmtime's "run_concurrent for session lifetime" model.
- **Step 6** — three JS packages:
  - `@wasmos/dom-patcher` (two-phase apply, focus-preserving move,
    security allow-list, rAF batching).
  - `@wasmos/elena` (`WasmOSView` mixin composing on Elena's
    lifecycle, delegated events, patch pump under AbortController).
  - `@wasmos/sdk` (boots `@tegmentum/wasmos-browser`'s
    runtime-guest, hand-coded wasm-cm value-frame codec, full
    `WasmOSHandle` / `ViewConnection` surface). Formerly
    `@wasmos/browser`; renamed per D-003 — this is the WasmOS
    JS SDK.

**Step 7** (browser example + Playwright test) — not yet started.

## The mount wall (sessions 3–13, resolved 2026-08-02)

For many sessions the browser spike trapped on `mount`. Root cause
was pinned in session 11 and fixed in session 13.

**Root cause.** The wit-bindgen 0.60 codegen wraps guest-exported
resources in a `shim-component` — a nested component that imports
the resource type via `(import "import-type-view-session" (type
(sub resource)))` and re-exports methods with self-args typed
against that imported handle. Pre-fix, wasm-cm's runtime treated
the nested's `SharedResourceRegistry` as fully independent of the
outer's. The nested's `build_resource_id_index` minted a fresh
synthetic imported-scope `ResourceId(u32::MAX, N)` for the shim's
imported-type slots. Meanwhile the guest's `resource.new` — routed
through the OUTER's registry (its core module lives there) — wrote
the rep to a table under the outer's real `ResourceId`. Host-
facing method lifts through the shim looked up an empty table and
handed the guest a raw handle instead of the boxed pointer,
producing `SELF=0x1` (unpacked handle) rather than the
`Box::into_raw` pointer.

**Fix.** wasm-cm commit `55ac6fc`
(`fix(runtime): share parent registry with nested shim-components`)
introduces `ParentInstantiationContext`. When a nested component
is instantiated:
- The nested reuses the parent's `SharedResourceRegistry` via
  `Arc::clone` (shared tables + owner) instead of building its own.
- `build_resource_id_index` maps each shim-imported resource
  `TypeIdx` to the outer's real `ResourceId` (looked up through
  the shim's import ordinal → outer TypeIdx → outer's
  `type_idx_to_id`).
- The nested's freshly-computed `type_idx_to_id` and any new
  tables merge into the shared registry.

Paired changes in `wit-js-bindgen`:
- `371dc9b` — revert of `34544ce` (Suspending wrap on callback
  bindings; broke scalar sync returns).
- `bd388e6` — loader.mjs bypasses `WebAssembly.promising` for
  `dispatch-host-callback` under JSPI (scalar canon ops don't
  suspend; the wrap coerced their i32 returns to NaN → 0).
- `7850a7e` — rebuilt runtime-guest wasm.

All 73 wasm-cm runtime tests still pass. Downstream: the elena-wasm
spike now runs mount → metadata → snapshot → command(increment) →
snapshot → detach → shutdown with real values.

## Session upstream contributions to wasm-cm (still valid)

Earlier sessions (1–2) delivered these to `m12c-follow-up`, all
regression-clean under wasmtime:

- **M12c async-lift** — `call_export_async_core` dispatch loop
  (design doc + implementation), `wasmcm_call_export_v2` diagnostic
  uplift.
- **§15.7** — per-Runtime `Arc<Mutex<AsyncTaskTable>>` (option A).
- **M12d tier A** — guest-side stream.write trampoline.
- **Tier-B** — task-id-keyed context store (commit `cf5080a`).
- **M12e-alpha** — callback-return decode + per-instance wake
  queue (`06dffb4`).
- **Runtime-guest JSPI** — Wall-27 re-entry safety split, begin_task
  depth counter (`a421e30`).
- **Diagnostic infra** — JSPI-safe TRACE ring + `wasmcm_trace_dump`
  export (`ed812ae`). The trace ring was the diagnostic
  breakthrough that pinned the shim-registry root cause.

## Known sharpness in the fix

The `type_idx_to_id` merge into the shared registry silently
overwrites on numeric TypeIdx collision. The counter is safe
(outer TypeIdxes ≤ 56, shim TypeIdxes ≥ 172), but a future
component could collide. Real remedy: key `type_idx_to_id` by
`(component_id, type_idx)`, or keep it per-instance while sharing
only `tables`. Flagged in the fix's code comment.

The fix has only been exercised against the wit-bindgen 0.60
single-shim pattern. Multi-shim `wac` compositions and aliased-
through-instance-export imports haven't been tested.

## Where the WIT stands

`wit/deps/wasmos-ui/reactive-view.wit` — single interface (types +
provider merged). Merge was forced by wasm-cm's cross-interface
type-projection inliner limitation (found during step-6 spike).
Any future split back into `types` + `reactive-view-provider`
blocks on the wasm-cm inliner fix.

`packages/protocol/src/generated/` is checked in and up to date;
regenerate via `just gen-protocol` on any WIT change.

## Repro / verification

- `cd ~/git/elena-wasm && just build-counter && node
  packages/sdk/src/spike.mjs` — full end-to-end.
- `cd ~/git/wasm-cm && git checkout m12c-follow-up && cargo test
  -p wasmcm-runtime` — 73 tests green.
