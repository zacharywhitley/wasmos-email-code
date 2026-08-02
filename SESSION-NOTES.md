# Phase 1 Session Notes

State of the WasmOS–Elena Reactive UI Integration.

**Session 2 update (2026-08-02):** wasm-cm gained a tier-B task-id-
keyed context store on `AsyncTaskTable` (branch `m12c-follow-up`,
commit `cf5080a`). The browser spike no longer traps at
`assert!(!state.is_null())` in `wit-bindgen-rt-0.44/src/async_support.rs:389`.
Mount now enters wit-bindgen-rt's `FutureState::callback` cleanly and
fails deeper in its `poll()` path — a different wall, described in
"Current wall" below. See §"What landed in session 2".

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

## Current wall (session 2)

Tier-B closed the null-context assert. Mount now enters wit-bindgen-rt
0.44's `FutureState::callback` (via `pub unsafe fn callback` at
`async_support.rs:385`) with a valid state pointer. The callback then
routes into `self.poll()` and panics with `unreachable` inside the
`FutureState::callback → poll` path — best guess is
`waitable_set.as_ref().unwrap()` at `async_support.rs:211` firing
because wasm-cm's M12c dispatch loop returned `Poll::Pending` with no
waitable-set registered. This is a scheduler-primitives wall (M12e
territory), NOT another context-preservation bug.

Trap surfaces as:

```
[JS hostCall] fh=36 callable threw: RuntimeError: unreachable
  at wasmos_ui_test_components.wasm._RNvCs...rust_panic
  ...
  at wit_bindgen::rt::async_support::callback  (wasm-function[224])
  at [async-lift]wasmos:ui/reactive-view@0.1.0#mount  (wasm-function[104])
```

## Historical wall (session 1) — resolved

wit-bindgen-rt 0.44's `async_support::callback` hit an
`assert!(!state.is_null())` at `async_support.rs:389` when driven
through wasm-cm's runtime-guest.wasm under JSPI, because the async-
lift's callback observed a null in `context.get(0)` where wit-bindgen-
rt expected the `FutureState *` stashed by `context.set(0)` earlier
in the same mount body. Resolved by tier-B in wasm-cm commit `cf5080a`
(task-id-keyed context store on `AsyncTaskTable`).

## Why session 1 didn't fix the null-context assert

The bug was in wit-bindgen-rt from wasm-cm's perspective, but the fix
turned out to live on the wasm-cm side (tier-B, session 2). Under
native wasmtime (rust-cm reproducer at
`~/git/wasm-cm/hosts/rust-cm/tests/counter_browser_repro.rs`), mount
completes synchronously — the callback path is never exercised. The
JSPI yield path only triggers when a runtime-guest host import gets
JSPI-wrapped, which happens in the browser but not in wasmtime.
Session 1's bisection (6 shape fixtures + one yielding-body fixture)
confirmed wasm-cm's runtime dispatch was correct for shape marshalling
but did not exercise the callback-re-entry context invariant that
tier-B closed.

## What landed in session 2

- **wasm-cm branch `m12c-follow-up`, commit `cf5080a`**
  (`feat(runtime): tier-B task-id-keyed context store on AsyncTaskTable`)
  — 2 files, +354/-29. Full wasmcm-runtime test suite green.
  Documented in `docs/m12c-call-export-async-lift.md` §15.8.

- **`~/git/wit-js-bindgen/examples/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm`**
  — replaced with the tier-B build (raw core, ~1.48MB). Backup at
  `wasmcm_runtime_guest.wasm.pre-tier-b.bak` (session 1 build).
  UNCOMMITTED in wit-js-bindgen; rebuild via `cd ~/git/wasm-cm &&
  just build-runtime-guest` and copy the target to the same path.

- **elena-wasm**: initial import + commit + push to
  `github.com/tegmentum/elena-wasm` (private). Path-fix commit for the
  ~/git/ relocation (spike.mjs and packages/browser/package.json's
  link: target).

## What landed in session 1 (`~/git/wasm-cm/` branch `m12c-follow-up`)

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

## Remaining walls to a working browser demo (session 2)

1. **wit-bindgen-rt 0.44 `FutureState::poll` waitable-set unwrap**
   (new wall after tier-B). Counter's mount body creates a stream via
   `wit_stream::new::<PatchSet>()` and returns; wit-bindgen 0.60
   wraps that in an async task-machine. The initial `start_task`
   invokes the callback inline, which polls the FuturesUnordered.
   The poll returns `Poll::Pending` (waker not set → not a yield
   path), which triggers `waitable_set.as_ref().unwrap()` at
   `async_support.rs:211`. Options:
   - **1a.** Make counter mount body task-return synchronously (drop
     stream creation until inside a subscribe_patches call — most
     narrow shape, might be enough for Phase 1).
   - **1b.** Wire wasm-cm to give the guest a valid waitable-set
     handle on the initial async lift so `Poll::Pending` returns
     `CALLBACK_CODE_WAIT | (handle << 4)` cleanly. M12e-territory.
   - **1c.** Sync-WIT downgrade — drop `async` from the WIT and
     switch to `poll-patch: func() -> option<patch-set>`. Ships
     Phase 1 in ~2h; loses the async surface.

2. **Step 7** (example wiring + Playwright test) — blocked on (1).

3. **`packages/protocol/src/generated/`** — regenerated on any WIT
   change via `just gen-protocol`. Currently checked in and up to
   date with the merged single-interface WIT.

## Next-session starting points

- Run `node packages/browser/src/spike.mjs` to see the current wait-
  set unwrap wall.
- `just check` + `pnpm -r build` for regression baseline.
- `cd ~/git/wasm-cm && git checkout m12c-follow-up && cargo test -p
  wasmcm-runtime` — full crate test suite green, our upstream
  contributions (M12c/M12d + tier-B).
- If choosing option 1a (narrow mount): remove `wit_stream::new::<PatchSet>()`
  from `crates/wasmos-ui-test-components/src/lib.rs`'s `mount` body;
  do stream creation inside `subscribe_patches` instead. `cargo build
  --target wasm32-unknown-unknown --release -p wasmos-ui-test-components`
  then re-run spike.
- If choosing option 1c (sync-WIT downgrade): drop `async` from
  `wit/deps/wasmos-ui/reactive-view.wit`, replace `stream<patch-set>`
  with `poll-patch: func() -> option<patch-set>`, rebuild counter,
  regenerate bindings via `just gen-protocol`, verify spike.

## Task list at close (session 2)

24 tasks tracked (session 1 + tier-B follow-up). All completed except:
- #5 (end-to-end verification) — BLOCKED on the new wait-set unwrap
  wall (see "Remaining walls" #1). Tier-B closed the null-context
  half of the original block.
- #17 (JS host task-id preservation) — deleted as falsified by task
  #14's audit.
- #19–#24 (tier-B track) — completed in session 2.

## Alternative path considered ~10 times but not taken

Sync-WIT downgrade — dropping `async` and `stream` from the WIT to fit
wasm-cm's current milestone-complete surface. Would ship Phase 1 in
~2 hours with a fully working end-to-end demo. Deferred each time in
favor of pushing on the async path. The upstream contributions to
wasm-cm (M12c/M12d in session 1 + tier-B in session 2) remain valid
whichever path resumes next session.
