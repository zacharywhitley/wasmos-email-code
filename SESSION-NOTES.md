# Phase 1 Session Notes

State of the WasmOS–Elena Reactive UI Integration at the end of the
first implementation session.

## What ships

**Steps 1–3** of `PLAN.md` §13 (WIT, workspace scaffold, protocol
codegen) are complete and green.

**Step 4** (counter guest): `crates/wasmos-ui-test-components/` builds a
componentized `counter.component.wasm` per the design fork's spec.
Async `mount`/`command`, `stream<PatchSet>`, `own<view-session>`.

**Step 5** (Rust runtime): `crates/wasmos-ui-provider/` (metadata
factory, 180 LOC, 2 tests) and `crates/wasmos-ui-runtime/` (1191 LOC
across 7 files: bindings, error, resolver, capability, audit, session
actor, runtime + builder). Uses the "run_concurrent for session
lifetime" model per the wasmtime-mechanics fork. Regression clean via
`cargo check --workspace`.

**Step 6** (JS packages): all three built and typecheck clean.
- `@wasmos/dom-patcher` (1150 LOC, 6 files): two-phase apply, focus-
  preserving move, security allow-list, rAF batching, discriminated-
  union `PatchResult`.
- `@wasmos/elena` (388 LOC, 4 files): `WasmOSView` mixin composing on
  Elena's lifecycle, `render() → nothing`, delegated events, patch
  pump under AbortController.
- `@wasmos/browser` (1842 LOC, 8 files): boots
  `@tegmentum/wasmos-browser`'s runtime-guest, hand-coded wasm-cm
  value-frame codec (534 LOC codec + 642 LOC per-WIT-type encoders),
  full `WasmOSHandle` / `ViewConnection` surface.

**Step 7** (example + Playwright): NOT started.

## What doesn't ship

The `packages/browser/src/spike.mjs` end-to-end smoke test traps on
`mount` under browser execution. Everything else in the stack is
verified; this is the sole blocker to a runnable Phase 1 demo.

## The blocker in one sentence

wit-bindgen-rt 0.44's `async_support::callback` hits an
`assert!(!state.is_null())` at `~/.cargo/registry/.../wit-bindgen-rt-
0.44.0/src/async_support.rs:389` when driven through wasm-cm's
runtime-guest.wasm under JSPI, because the async-lift's callback
observes a null in `context.get(0)` where wit-bindgen-rt expects
the `FutureState *` stashed by `context.set(0)` earlier in the same
mount body.

## Why we didn't fix it

The bug is in wit-bindgen-rt, a codebase we haven't touched. Under
native wasmtime (rust-cm reproducer at
`~/git/wasm-cm/hosts/rust-cm/tests/counter_browser_repro.rs`), mount
completes synchronously — the callback path is never exercised. The
JSPI yield path only triggers when a runtime-guest host import gets
JSPI-wrapped, which happens in the browser but not in wasmtime.

wasm-cm's own maintainers documented (`docs/holdout-1-async-cm-
scoping.md` and ADR-011) that runtime-guest's async-callback path
has known holdouts. Two independent fixture bisections this session
(6 shape-covering fixtures + one yielding-body fixture) confirmed
wasm-cm's runtime dispatch is correct for the shapes we exercise.

## What landed upstream (`~/git/wasm-cm/` branch `m12c-follow-up`)

Commit `436ef14`: 15 files, +3284/-113. Regression: 32 test binaries
green. Genuine value for the M12c/M12d async path under native
wasmtime, independent of the browser situation:

- `call_export_async_core` dispatch loop (design doc + implementation).
- Per-Runtime `Arc<Mutex<AsyncTaskTable>>` (§15.7 option A).
- `AsyncTaskTable::reset_for_new_task`.
- `synthesize_stream_write_trampoline` — guest-side u8 memory copy.
- `wasmcm_call_export_v2` diagnostic uplift (surfaces swallowed
  `resolve_canon_opts` errors).
- Runtime-guest engine: Wall 27 JSPI re-entry safety split.
- `hosts/rust-cm` `instantiate_component_with_imports` (v3 wire).
- `hosts/rust` `dispatch_m12c_callback` — real callback routing.
- Value-frame codec on `hosts/rust` for the counter's mount shape.
- Fixture crate `m12c-async-lift-fixture/` with 8 async fns covering
  scalar/aggregate/Result/stream/own/Result-of-own/counter shape.
- End-to-end reproducer at `hosts/rust-cm/tests/counter_browser_repro.rs`
  that boots runtime-guest.wasm and drives our counter through it —
  mount SUCCEEDS under wasmtime.

## Where the WIT stands

`wit/deps/wasmos-ui/reactive-view.wit` — single interface (types +
provider merged). Merge was forced by wasm-cm's cross-interface type-
projection inliner limitation (found during step-6 spike). Any future
split back into `types` + `reactive-view-provider` blocks on the
wasm-cm inliner fix.

## Remaining walls to a working browser demo

1. **wit-bindgen-rt 0.44 async_support** — needs a fix at
   `async_support.rs:389` that tolerates a null context slot under
   JSPI-driven callback dispatch. Options: vendor-patch (~10 LOC,
   fragile), upstream to Bytecode Alliance (months), or a wasm-cm-
   side task-id-keyed context store (per M12c holdout doc's Tier-B
   note, ~80-150 LOC).

2. **Step 7** (example wiring + Playwright test) — blocked on (1).

3. **`packages/protocol/src/generated/`** — regenerated on any WIT
   change via `just gen-protocol`. Currently checked in and up to
   date with the merged single-interface WIT.

## Next-session starting points

- Run `node packages/browser/src/spike.mjs` to see current state.
- `just check` + `pnpm -r build` for regression baseline.
- `cd ~/git/wasm-cm && git checkout m12c-follow-up && cargo test -p
  wasmcm-runtime` — 32 test binaries green, our upstream contributions.
- If choosing sync-WIT downgrade path: drop `async` from
  `wit/deps/wasmos-ui/reactive-view.wit`, replace `stream<patch-set>`
  with `poll-patch: func() -> option<patch-set>`, rebuild counter,
  regenerate bindings via `just gen-protocol`, verify spike.

## Task list at close

18 tasks tracked. All completed except:
- #5 (end-to-end verification) — BLOCKED on wit-bindgen-rt fix.
- #17 (JS host task-id preservation) — falsified by task #14's audit
  (task-id isn't the actual issue).

## Alternative path considered ~10 times but not taken

Sync-WIT downgrade — dropping `async` and `stream` from the WIT to fit
wasm-cm's current milestone-complete surface. Would ship Phase 1 in
~2 hours with a fully working end-to-end demo. Deferred each time in
favor of pushing on the async path. The upstream contributions to
wasm-cm remain valid whichever path resumes next session.
