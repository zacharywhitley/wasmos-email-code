# Phase B design — adversarial test-coverage review

Companion to [design-async-phase-b.md](./design-async-phase-b.md).
Missing tests grouped by category; each has a proposed test name and
the specific bug it would catch.

# Adversarial Review: Phase B Test Strategy

Below, gaps in the proposed test plan. Categories that the plan does cover adequately are called out too.

---

## 1. Round-trip coverage on real non-JSPI hosts

**Genuinely covered:** simulated-non-JSPI round-trip via `delete WebAssembly.Suspending` — this is the correct discipline (inverts `probe_node_has_jspi`) and mirrors Phase A's existing `module_loads_on_host_without_jspi`.

**Gap 1a — no test on a real pre-JSPI Node.** The plan asserts non-JSPI via `delete`, on the same Node that provides JSPI. A regression where the Asyncify path imports a JSPI-only symbol (`WebAssembly.Function`, `Suspending`, `promising`) at module-load time — outside the `if (typeof WebAssembly.Suspending === "function")` guard — passes the delete-globals test because those symbols were already resolved at parse time. It would blow up on a Node without them.
- **Bug:** `_SUSPENSION_BACKENDS.jspi = null` branch is registered inside `if (typeof WebAssembly !== "undefined" && typeof WebAssembly.Suspending === "function" && ...)` — fine — but the *selector*'s branch `instance.exports.asyncify_get_state` runs regardless. A future refactor that adds `WebAssembly.promising` in the Asyncify closure (bad reviewer catch) slips past `delete`. Deletion after evaluation of the constant-population block does not simulate a host that never had the symbol.
- **Proposed test:** `run_on_real_pre_jspi_node` (skipped unless `NODE_PRE_JSPI` env var points at a Node ≤22). File: `tests/asyncify.rs`. Spawn the emitted mjs under that binary, assert exit 0 and stdout `OK 42`.

**Gap 1b — no test that the *load-time* code path (Registry constant evaluation) tolerates `WebAssembly.Suspending` being absent at parse time.** The `delete` trick sets the sentinel to `null` because the check runs at import time, so parse-time evaluation of the constant sees it defined. A `no-WebAssembly.Suspending` build (`node --wasm-jspi=off`) or a real Safari where the identifier never existed is not the same code path.
- **Bug:** typo like `WebAssembly.Suspending.name` at populate time would blow up on real Safari but pass the deletion test.
- **Proposed test:** `registry_populates_under_globalthis_without_suspending`. File: `tests/asyncify.rs`. Use a Node script that runs the emitted mjs in a `vm.createContext({ WebAssembly: { instantiate, compile, Module, Instance, Memory, Table } })` — a WebAssembly object that never had `Suspending` or `promising`. Assert import succeeds and Asyncify path is selected.

---

## 2. State-machine edge cases

**Genuinely covered:** single-inflight reentrancy guard; simple promise rejection.

**Gap 2a — sync return from the import (non-thenable).** The driver has an explicit `if (r == null || (typeof r !== "object" && typeof r !== "function") || typeof r.then !== "function") return r;` bailout. No test exercises it.
- **Bug:** if that check regresses to `typeof r.then === "function"` without the null-guard, calling `suspend(() => 0)` throws `Cannot read properties of null (reading 'then')` — silent for the sync-import case.
- **Proposed test:** `sync_import_does_not_unwind`. File: `tests/asyncify.rs`. Fixture: WIT-flagged async import whose JS impl returns a plain value. Assert state stays Normal, no `start_unwind` fires, return value flows through.

**Gap 2b — `Promise.resolve(x)` (already-resolved thenable).** Distinct from the async-tick case in `module_runs_on_host_without_jspi`. The driver still unwinds then rewinds even though the value is already available. Ensures we don't add a "fast path" that skips unwind and corrupts state.
- **Bug:** a well-meaning optimization `if (typeof r.then === "function") { const v = tryPeek(r); if (v !== SENTINEL) return v; ...unwind }` would break the state machine because the wasm has already been told to unwind conceptually via the async-return contract.
- **Proposed test:** `already_resolved_promise_still_completes_via_unwind_rewind`. Same fixture; impl returns `Promise.resolve(42)`; assert unwind happens exactly once (spy on `asyncify_start_unwind`) and result is correct.

**Gap 2c — multiple consecutive suspends in one export call.** The `while (getState() === State.Unwinding)` loop is exercised only if an export triggers ≥2 unwinds in a single JS-facing call. The proposed round-trip fixture (`99-jspi-async-import.wasm`) has one async import called once.
- **Bug:** if `stop_unwind` is called inside the wrong branch, or `start_rewind` and `stop_rewind` diverge, only a 2-await fixture catches it. The Rewinding→Normal→Unwinding transition asserts each loop iteration returns state to Normal before the next unwind starts.
- **Proposed test:** `two_suspends_in_one_export_complete_in_order`. File: `tests/asyncify.rs`. New fixture `tests/fixtures/wat/99-asyncify-two-suspends.wat` — export calls import twice, sums results. Assert result and that loop iterates twice (spy).

**Gap 2d — `memory.grow` mid-suspend.** Plan flags it as a risk under "Risks / open questions" but adds no test.
- **Bug:** if the driver caches the `DataView` instead of the `view()` closure, or if any marshaling in `src/marshal.rs` caches a typed-array view across a suspension, the awaited value's `setUint32` targets a detached buffer → `TypeError: Cannot perform %TypedArray%.prototype.set on a detached ArrayBuffer`.
- **Proposed test:** `memory_grow_during_suspend_does_not_detach_descriptor`. File: `tests/asyncify.rs`. Fixture whose async import calls back into `_instance.exports.memory.grow(1)` before resolving. Assert clean completion.

**Gap 2e — post-rejection state cleanup.** Plan's `import_rejection_propagates_to_caller` claims "subsequent successful call works" — but that only proves top-level state; it does not prove `asyncify_stop_unwind()` was actually called on the reject path. The design's own "belt-and-braces" note flags this as a distinct concern.
- **Bug:** the plan's driver code as written does NOT call `asyncify_stop_unwind()` on the reject path (only mentioned as a TODO comment "add it in implementation"). If forgotten, `getState() === Unwinding` persists → next `assertNone()` throws `bad state 1`. The "subsequent successful call works" assertion catches this — but only if that follow-up call actually happens. Weaken/tighten:
- **Proposed test:** `state_is_normal_after_import_rejection`. Add an explicit assertion via a debug hook exposing `asyncify_get_state()` after the rejection settles, before making any second call.

**Gap 2f — nested reentrancy across different exports on the same instance.** The single-inflight guard is `pending !== undefined`. Two different JS callers calling exports A and B simultaneously trigger the guard, but is the *error message* correct? And more insidiously, calling export A synchronously (no await) from an import wrapper of export B (script-level user error, but possible via `Promise.then`).
- **Bug:** without an integration test, a change to the guard message that's silently correct-shaped but wrong-worded slips through — and worse, a bug that lets two exports both call `start_unwind` on the same descriptor corrupts the spill area, producing a delayed trap much later.
- **Proposed test:** `concurrent_exports_on_same_instance_throw`. File: `tests/asyncify.rs`. Fire two `_driver.invoke(exp)(...)` calls without awaiting the first; assert the second synchronously throws with `single-inflight` in the message.

**Gap 2g — descriptor overflow (stack too deep).** Plan flags the 16 KB default and its "trap as unreachable" surface but adds no test.
- **Bug:** a user who sets `asyncify_stack_size = 128` (deliberately small) or a component with a deep call graph gets `RuntimeError: unreachable` with no attribution to Asyncify. If the emitted driver added a try/catch that re-raises with a hint (as it should), that hint should be tested.
- **Proposed test:** `stack_overflow_traps_with_diagnostic`. File: `tests/asyncify.rs`. Fixture with a deep call graph; `EmitOptions::asyncify_stack_size = 64`; assert the thrown error mentions the descriptor / stack size, not just "unreachable."

**Gap 2h — wasm64.** Plan documents both wasm32 and wasm64 layouts, then the driver only writes 4-byte fields. No test exercises wasm64 at all.
- **Bug:** the driver's `setUint32(DATA_ADDR + 0, DATA_ADDR + 16, true)` writes 4 bytes; under wasm64 the field is 8 bytes at `DATA_ADDR + 0`. A wasm64 component silently zeros the upper 4 bytes of `current_ptr`, then the descriptor works accidentally as long as pointers stay < 2^32 — until they don't, and then random memory corruption.
- **Proposed test:** `wasm64_descriptor_layout_matches_asyncify_contract`. Even if we skip round-trip (no wasm64 CM guests today), a shape assertion: emitting against a wasm64 fixture uses `setBigUint64` (or the driver refuses with a clear "wasm64 not yet supported" error).

**Gap 2i — synchronous callers of an async export.** JS callers who call `_driver.invoke(exp)(...)` and do not `await` — the `invoke` wrapper is `async`, so they receive a Promise. If they synchronously read `.exports.mem.buffer` immediately after, it's a live instance; but if the caller assumes sync semantics, they read stale return values.
- **Bug:** integration users porting from JSPI expect sync semantics on wasm-Function returns. Under Asyncify, ALL invoke-wrapped exports become async — a behavior change worth documenting *and testing*.
- **Proposed test:** `invoke_returns_promise_even_if_no_unwind_occurred`. Assert `_driver.invoke(exp)` returns a Promise even when no import suspends (sync fast path).

---

## 3. Allow-list correctness

**Genuinely covered (shallow):** one-to-one match against a WIT matcher on one fixture.

**Gap 3a — under-instrumentation must trap loudly.** The whole safety story rests on "if an import is not in the allow-list, calling it can silently corrupt." No test asserts that if a caller *omits* a spec, calling the omitted import surfaces a diagnostic, not silent corruption.
- **Bug:** user writes `--async-imports fetch` but the WIT interface exposes `fetch` and `stream-fetch`; the second is called; Asyncify allow-list omits it; it returns a Promise; the ABI silently marshals `undefined`.
- **Proposed test:** `unlisted_async_import_returning_promise_throws`. File: `tests/asyncify.rs`. Fixture with 2 imports, matcher covers 1, JS impl for the other returns a Promise. Assert the current JSPI Phase A error message pattern (or an Asyncify-specific one) fires. If no diagnostic exists, this test failing is the trigger to add one.

**Gap 3b — no test for the WIT→core-name mapping's core module-name variation.** Plan flags the `env` vs `$root` case as a design concern; nothing tests it. The Wiring's `resolve_core_import_to_wit` is a new helper; single fixture won't exercise the reverse mapping robustly.
- **Bug:** a hand-authored fixture (like the existing `99-jspi-async-import.wat` which uses `"env"`) with a wildcard matcher spec `--async-imports 'log'` fails to emit an allow-list entry because the reverse mapping normalizes `env.log` → `$root.log`, whichever side of the fence the helper falls on. The Binaryen transform never instruments the import, first call traps.
- **Proposed test:** `onlylist_maps_env_and_root_freestanding_imports_identically`. File: `tests/asyncify.rs`. Two fixtures: `99-jspi-async-import.wat` (uses `env`) and a `$root`-flavored twin (jco-decomposed). Same matcher. Assert both produce non-empty allow-lists whose entries actually appear in the module's import section.

**Gap 3c — resource-method imports.** Existing `shape_adopt_inflect_ort_jspi_wraps_session_run` covers the JSPI shape for `[method]session.run`. No Asyncify test.
- **Bug:** the mangled name `[method]session.run` contains a `.` — Binaryen uses `.` as the `mod.field` separator in `asyncify-imports@`. If the allow-list emits `iface-ns.[method]session.run`, Binaryen may parse the `.` inside the method name and drop instrumentation on the method.
- **Proposed test:** `onlylist_handles_resource_method_names_with_dots`. Fixture: adopt-inflect-ort or a smaller resource-method one. Emit Asyncify; wasmparser the module; assert the resource method itself has the Asyncify local-var prologue (or, via probe, that calling it under a non-JSPI driver actually unwinds).

**Gap 3d — component with multiple core modules.** No fixture with >1 core module in the plan's tests. The onlylist derivation iterates all `tree.core_modules`; a single-core fixture doesn't exercise cross-module merging.
- **Bug:** allow-list entries from module 1 are passed to module 2's transform, poisoning it with imports that don't exist there; or vice-versa (missing entries for module 2).
- **Proposed test:** `onlylist_partitions_per_core_module`. Fixture: adapter-wasm-cm or similar with an adapter + main. Assert `transform_bytes` is called per-module with its own allow-list.

**Gap 3e — wildcard interface expansion.** Plan promises `--async-imports 'wasmos:host/http@0.1.0'` expands to concrete `mod.fn` entries. Not tested at the Asyncify layer (only the AsyncImports matcher's unit test).
- **Bug:** wildcard expansion loses fidelity — first function only, empty result on empty interface, etc.
- **Proposed test:** `wildcard_ns_expands_to_all_matched_imports`.

---

## 4. Role coverage

**Genuinely covered:** Consumer + Transpile shape.

**Gap 4a — Implementer role has zero Asyncify test.** Plan proposes the `memoryProvider.driver` contract extension — a new hard contract seam — with no test.
- **Bug:** Implementer emit path uses `memoryProvider.driver` before it is populated (the two-phase wiring the design promises); or Implementer callers who omit `.driver` under `--async-fallback=asyncify` get `Cannot read properties of undefined (reading 'suspend')` instead of the promised clear error.
- **Proposed test:** `implementer_requires_driver_on_memory_provider` (shape) + `implementer_round_trip_via_driver` (gated). File: `tests/asyncify.rs`.

**Gap 4b — RuntimeGuest bailout is not tested.** Plan proposes `unreachable!("Role::RuntimeGuest does not participate in --async-fallback yet")`. `unreachable!` panics — is that intentional, vs a proper `anyhow::bail!` with a caller-visible message? No test.
- **Bug:** users combining `--role runtime-guest --async-fallback=asyncify` get a Rust panic ("internal error: entered unreachable code") instead of a diagnostic. CLI UX regression.
- **Proposed test:** `runtime_guest_role_with_asyncify_errors_cleanly`. File: `tests/asyncify.rs` or `tests/cli.rs`. Assert the error is an `Err(_)` with the promised message, not a panic.

**Gap 4c — deferred-start (`emit_deferred_starts`) under Asyncify.** The plan changes L5257-5260 to `_driver.invoke(_startFn)`. Existing test `shape_reactor_init_promising_wrap_under_jspi` verifies the JSPI shape. No test for Asyncify shape.
- **Bug:** `_driver` is not yet initialized at the deferred-start site (start runs during instantiate, before the `_driver = ...` line executes). A regression could initialize `_driver` too late and the reactor start silently invokes the raw `_startFn`, losing async semantics.
- **Proposed test:** `shape_reactor_init_uses_driver_invoke_under_asyncify` + round-trip.

---

## 5. `--async-fallback=dual` coverage

**Genuinely covered (partial):** `module_runs_on_real_jspi_when_asyncify_also_available` asserts JSPI wins.

**Gap 5a — no test for the reverse direction (Dual on non-JSPI host).** The only Dual test is JSPI-wins. If the Asyncify-blob compile path is broken (wrong ident, off-by-one in blob emission, cross-referenced base64), only a non-JSPI-side test catches it.
- **Bug:** `emit_module_byte_blobs` under `Dual` emits the second blob but the compile-loop key formatting is wrong (`_module_bytes_0_asyncify` vs `_module_bytes_asyncify_0`), producing `ReferenceError` under Dual+non-JSPI.
- **Proposed test:** `dual_mode_falls_back_to_asyncify_on_non_jspi_host`. File: `tests/asyncify.rs`. Emit Dual; run under the `delete WebAssembly.Suspending` shim; assert Asyncify-transformed module is loaded and round-trips.

**Gap 5b — no byte-level assertion that Dual emits BOTH blobs.** `module_runs_on_real_jspi_when_asyncify_also_available` only checks the compiled Module's export list, which is silent about whether the source .mjs shipped both blobs or just the JSPI one (with the Asyncify path being dead code).
- **Bug:** an "optimization" that skips emitting the Asyncify blob when JSPI is available at emit time defeats Dual's whole purpose — output is now JSPI-only, breaking cross-host distribution.
- **Proposed test:** `dual_mode_emits_both_module_variants_in_mjs`. Shape only. Assert both `_module_bytes_0` and `_module_bytes_0_asyncify` idents appear in emitted text.

**Gap 5c — `_selectSuspensionBackend(null)` pre-compile behavior.** The design admits this is subtle: JSPI's `isAvailable(_)` returns true unconditionally, Asyncify's requires an instance. Pre-compile probe must return `"jspi"` or `"none"`; a bug that returns `"asyncify"` at pre-compile is a compile-loop crash.
- **Bug:** if `isAvailable` is later refactored to take `instance` and check truthy, `null` passes and Asyncify is selected pre-compile, `_module_bytes_0_asyncify` is compiled — but on a truly Asyncify-only host under Dual, this branch's `bindInstance` may then find `_backend` already set to `"asyncify"` and skip the JSPI-preferred check.
- **Proposed test:** `dual_pre_compile_probe_never_returns_asyncify_without_instance`. Unit-test the selector helper directly (extract as a testable JS module, or spawn Node to exercise it).

**Gap 5d — Dual + non-transpile role warning.** Plan promises a CLI warning; no test.
- **Bug:** silent no-op or CLI panic; users get no signal that their build is degraded to Asyncify.
- **Proposed test:** `dual_with_consumer_role_prints_warning`. File: `tests/cli.rs`. Assert stderr contains the promised warning.

---

## 6. `wasm-opt` failure paths

**Not covered at all** in the plan's test list.

**Gap 6a — feature-off + `--async-fallback=asyncify` produces the promised build-hint error.** The `anyhow::bail!` message is the user's only signal to `rebuild with --features asyncify`. A typo or feature-gate drift breaks this quietly.
- **Bug:** message reads "the asyncify feature is required" instead of "rebuild with `cargo install wit-js-bindgen --features asyncify`". Real-world users hit a dead-end.
- **Proposed test:** `feature_off_asyncify_flag_errors_with_build_hint`. File: `tests/cli.rs`. `#[cfg(not(feature = "asyncify"))]`; assert stderr contains the exact hint substring.

**Gap 6b — `WIT_JS_BINDGEN_WASM_OPT=/bad/path` errors clearly.**
- **Bug:** the shell-out escape hatch fails with `No such file or directory (os error 2)` from `Command::spawn`, no attribution to the env var.
- **Proposed test:** `env_var_wasm_opt_bad_path_errors_with_var_name`.

**Gap 6c — `WIT_JS_BINDGEN_WASM_OPT` path to a working binary round-trips.** Zero tests exercise the escape hatch end-to-end; a regression that swaps arg order or forgets `--pass-arg` in shell-out mode is invisible until CI runs on a machine without the crate.
- **Proposed test:** `env_var_wasm_opt_shell_out_produces_same_bytes_as_crate`. Gated on both `wasm-opt` on PATH and `--features asyncify`; assert byte-equal output.

**Gap 6d — `cabi_realloc` not exported at bindInstance time.** Plan promises a clear runtime error. No test.
- **Bug:** the driver's `ex.cabi_realloc(0, 0, 8, ...)` fails with `TypeError: ex.cabi_realloc is not a function`, not the promised "Asyncify requires the module to export cabi_realloc; recompile with wit-component or supply an allocator" message.
- **Proposed test:** `bind_instance_missing_cabi_realloc_throws_diagnostic`. Fixture: minimal wat with no `cabi_realloc` export.

**Gap 6e — double-Asyncify (idempotency).** Users may accidentally feed an already-Asyncified module through the pipeline.
- **Bug:** wasm-opt may or may not tolerate this; behaviour undefined. Should error clearly.
- **Proposed test:** `transform_bytes_on_already_asyncified_module_errors`. Optional but cheap.

---

## 7. Precedence regression

**Genuinely covered (partial):** `module_runs_on_real_jspi_when_asyncify_also_available` — JSPI wins.

**Gap 7a — no test that Asyncify path is never even *probed* when JSPI is chosen.** Precedence today is stable because `emit_jspi_guard` fires load-time. Under the new selector, both `isAvailable` calls fire. A future refactor that reorders them (or introduces `Promise.race` on availability probes) can silently flip precedence.
- **Bug:** `_SUSPENSION_BACKENDS` object-literal declaration reorders keys → `Object.keys` iteration flips → a "smart" selector picks Asyncify first on a dual-capable Node → +10-30% overhead in prod, silent.
- **Proposed test:** `precedence_jspi_over_asyncify_locked_by_selector_source`. Grep the emitted `_selectSuspensionBackend` body for the ordered `if (jspi...) return "jspi"; if (asyncify...) return "asyncify"` shape *literally*. Textual, not functional — but catches the regression the functional test misses when the fixture happens to lack `asyncify_get_state`.

**Gap 7b — no test that on host with NEITHER, the module throws the correct message pre-instantiate.** The plan renames `emit_jspi_guard` → `emit_suspension_guard` and changes wording under Asyncify mode. The migration section updates the JSPI-mode message, but the Asyncify-mode message (`"--async-imports needs JSPI or Asyncify driver; neither available"`) is not tested to actually fire.
- **Bug:** the guard is emitted but the condition uses `!== "none"` instead of `=== "none"`; the module loads successfully on a no-backend host and traps deep inside the first call.
- **Proposed test:** `no_backend_available_throws_at_load_with_expected_message`. Simulate by deleting `WebAssembly.Suspending` AND compiling a module without `asyncify_*` exports.

---

## 8. Snapshot updates

**Genuinely accounted for (in prose):** the `None`-default preserves snapshots.

**Gap 8a — no snapshot fixture for the new Asyncify emit shape.** Zero snapshots under `tests/expected/` exercise `--async-imports`; adding an Asyncify variant would give reviewers a byte-level view of the new emit and catch driver-code drift.
- **Bug:** a whitespace / formatting drift in `JS_ASYNCIFY_DRIVER` between PRs 2 and 3 is invisible in Rust integration tests.
- **Proposed test:** add `tests/expected/9X-jspi-asyncify/` snapshot dir with `--async-imports=async-double --async-fallback=asyncify` on `99-jspi-async-import.wasm`, and register it in `tests/snapshots.rs`.

**Gap 8b — no snapshot for `--async-fallback=dual`.** Same reasoning; Dual is the most complex layout and the byte layout of the two-blob emit is exactly what should be snapshotted.
- **Proposed test:** `tests/expected/9X-jspi-dual/` snapshot.

**Gap 8c — snapshot for the renamed guard's text under `AsyncFallback::None`.** The rename `emit_jspi_guard` → `emit_suspension_guard` claims to be byte-identical under `None`. Without a snapshot to lock it, an accidental branch that changes the wording only under `None` is invisible until users file bugs.
- **Proposed test:** add a snapshot for a `--async-imports=... --async-fallback=none` transpile to lock the current message verbatim.

---

## 9. Cross-browser

**Not covered.** The plan is explicit that all round-trip tests run under Node, using `delete WebAssembly.Suspending` to simulate the target Safari/Firefox/Workers host.

**Gap 9a — no real Firefox/Safari test.** The whole *point* of Phase B is to run on hosts without JSPI. Every proposed test simulates the target host on Node.
- **Bug:** `WebAssembly.Function` semantics differ across engines (V8 has it as `WebAssembly.Function`, some early SM builds under a different name); the JSPI backend's `instanceof WebAssembly.Function` check may throw ReferenceError on a host without JSPI (correctly caught by the `typeof === "function"` guard), but the *interaction* — a partial JSPI implementation with `Suspending` but no `Function` constructor — is untested.
- **Proposed test:** `browser_matrix_asyncify_round_trip`. File: `tests/asyncify-browser.rs` (new). Use `wasm-bindgen-test` / `web-driver` / Playwright headless; gate on env var `WIT_JS_BINDGEN_BROWSER=firefox|safari|chromium`; skip cleanly otherwise. Even one gated test in CI on Firefox Nightly is worth more than 20 simulated ones.

**Gap 9b — no Workers / SpiderMonkey shell coverage.** Cloudflare Workers is called out in the problem recap as the motivating host. No test targets it.
- **Bug:** Workers' `WebAssembly.compile` is streaming-only; the `_backend` pre-compile probe pattern requires sync inspection of `WebAssembly.Suspending`. If Workers throws on the `typeof WebAssembly.Suspending === "function"` check itself (which they don't, but a shim might), the module fails to load.
- **Proposed test:** `run_under_workerd`. Gate on `workerd` binary on PATH; run the emitted mjs under `workerd dev`; assert success.

**Gap 9c — timing / microtask-ordering assumption.** The driver's `await p` between `stop_unwind` and `start_rewind` yields the microtask queue. Browsers differ in how promise chain resolution interleaves with I/O — a real-browser test surfaces stalls that Node's monotonic microtask ordering hides.
- **Bug:** on Firefox, `await Promise.resolve()` inside `invoke` yields differently than on V8; a subtle race with `pending`-clearing (if a change ever removed the sync `pending = undefined; try { value = await p } catch`) manifests as intermittent hangs.
- **Test:** no cheap fix; falls out of Gap 9a's browser matrix.

---

## Summary

| Category | Coverage in plan | Missing tests |
|---|---|---|
| 1. Real-host round-trip | simulated only | 2 (real pre-JSPI Node, no-Suspending-at-parse) |
| 2. State-machine edges | 2 (single-inflight, rejection) | 8 (sync/immediately-resolved/two-suspend/grow/state-after-reject/concurrent-exports/overflow/wasm64/sync-caller) |
| 3. Allow-list | 1 shallow | 5 (under-instrumentation trap, env/$root, resource-method dot, multi-core, wildcard) |
| 4. Roles | Consumer + Transpile | 3 (Implementer × 2, RuntimeGuest bailout, deferred-start Asyncify shape) |
| 5. Dual mode | 1 (JSPI wins) | 4 (non-JSPI round-trip, both-blobs shape, pre-compile probe, non-transpile warning) |
| 6. wasm-opt failure | none | 5 (feature-off hint, bad env-var path, env-var round-trip, missing cabi_realloc, double-Asyncify) |
| 7. Precedence | 1 (JSPI wins) | 2 (selector source-order lock, no-backend guard fires) |
| 8. Snapshots | prose only | 3 (Asyncify snapshot, Dual snapshot, guard-text snapshot under None) |
| 9. Cross-browser | none | 3 (Firefox/Safari, Workers, microtask timing) |

**Single-biggest structural gap:** the plan validates the JS-side driver and the wasm-side transform separately, but never validates the WIT→core-name mapping end-to-end with a fixture that would break silently under a mapping bug — the one class of bug that produces silent corruption instead of a clear trap. Gap 3a (unlisted async import returning Promise) and Gap 3b (env vs $root) are the highest-value additions.

**Second-biggest:** cross-browser (Gap 9a) is the whole justification for the feature and receives zero coverage.