# Phase B design — adversarial correctness review

Companion to [design-async-phase-b.md](./design-async-phase-b.md).
Findings that must be resolved before or during implementation.

Based on reading the actual tree (`src/marshal.rs:1-331`, `src/emit/js.rs:1-1486`, `src/emit/transpile.rs:140-3600, 4820-5268`, `src/emit/async_imports.rs`, `src/emit/mod.rs`, and the JSPI fixture), here is the adversarial review.

---

## 1. Correctness of the driver algorithm

**1.1 (CORRECTNESS-BLOCKER) The reentrancy guard is a state check, but during `await p` the state is `None`.**

Quoted: `"Enforced synchronously by the `pending !== undefined` check on `suspend()` entry and the `assertNone()` in `invoke()`."`

In `invoke()` the sequence is:
```
ex.asyncify_stop_unwind();      // state → None
const p = pending; pending = undefined;   // clear the flag
try { value = await p; } ...
```
While `await p` is pending, state is `None` **and** `pending === undefined`. A promise `.then` / event / microtask that fires during that window and re-enters an exported wasm function will pass `assertNone()`, call `exportFn`, and unwind into the shared `DATA_ADDR` descriptor — clobbering the outer suspend's spilled frames. When the outer `await` resolves and calls `asyncify_start_rewind(DATA_ADDR)`, the descriptor points at garbage.

**Symptom:** silent stack corruption / `RuntimeError: unreachable`, only under real cross-callback interleaving. The plan explicitly claims the guard prevents this — it does not.

**Fix:** a JS-side `inFlight = true` flag set in `invoke` before `stop_unwind` and cleared only after `start_rewind` completes AND the loop returns. Check that flag in both `invoke` (throw) and `suspend` (throw).

**1.2 (CORRECTNESS-BLOCKER) On abort, the descriptor's `current_ptr` is never reset.**

Quoted: `"Belt-and-braces: on the reject path also call asyncify_stop_unwind() if getState() === Unwinding at throw time. asyncify-wasm skips this because its normal path always reaches stop_unwind via the export wrapper's finally; our explicit call keeps the instance re-enterable after an aborted call."`

But `stop_unwind` only resets **state**, not the descriptor. Asyncify writes `current_ptr` in-place inside the descriptor while unwinding. On rejection the code aborts before `start_rewind` runs — meaning `current_ptr` is left where the unwind stopped. Every subsequent `start_unwind(DATA_ADDR)` continues writing from that stale offset (asyncify reads `current_ptr` from the descriptor at start; it does NOT reset it) and hits `end_ptr` prematurely.

**Symptom:** N calls after an abort, `RuntimeError: unreachable` on a call that fits fine on a fresh instance. Hard to reproduce because it depends on how deep the aborted call had unwound.

**Fix:** on the catch path, rewrite the descriptor: `view().setUint32(DATA_ADDR + 0, DATA_ADDR + 16, true);` before returning. Same for `wasm64` (see 1.5).

**1.3 (CORRECTNESS-BLOCKER) JSPI `invoke` silently drops `WebAssembly.promising` when `WebAssembly.Function` is undefined.**

Quoted:
```js
invoke: (exportFn) =>
    (typeof WebAssembly.Function === "function"
     && exportFn instanceof WebAssembly.Function)
        ? WebAssembly.promising(exportFn)
        : exportFn,
```

`WebAssembly.Function` is not part of the JSPI spec — it's a separate JS-API type that some engines expose and others don't. `WebAssembly.promising(exportFn)` accepts a raw wasm export whether or not the constructor is exposed. When the check is false the export is returned unwrapped, so the JS caller gets whatever the raw export returns — for a JSPI-suspending export that's a `WebAssembly.SuspendError`, not the awaited value.

**Symptom:** on a JSPI host that omits `WebAssembly.Function`, every suspending export throws `SuspendError` when called from the top-level driver. Silent regression of the Phase A wrap.

**Fix:** call `WebAssembly.promising(exportFn)` unconditionally when the arg looks like a raw core export (function whose `.constructor === Function` is false, or just try/catch and fall back).

**1.4 (CORRECTNESS-BLOCKER for composed comps) Single driver bound to primary; other core instances can't drive Asyncify.**

Quoted: `"Every wrap-site call goes through a driver captured at bindInstance time … The Asyncify branch captures ex, the descriptor pointer, and the single-inflight cell."` and: `"Emit site: right after WebAssembly.instantiate(...) returns in each of the four roles"`.

In transpile mode the wiring is `wiring.total_ci` core instances. Each core instance produced by `wasm-opt --asyncify` gets its **own** `asyncify_get_state` / `asyncify_start_unwind` exports and needs its own scratch region. If a component-level async import is canon-lowered into a **non-primary** core instance's imports (very common for wac-plugged and multi-adapter compositions), that instance's unwind is not driven by the primary-bound `_driver`. `ex.asyncify_get_state()` (from the primary instance's exports) will read `0` even while the sibling instance is unwinding — the loop in `invoke` never enters.

**Symptom:** any composed component whose lifted export lives on a different core instance than the async-import consumer traps with `SuspendError` (JSPI missing) or returns garbage (Asyncify: unwind starts, JS never rewinds).

**Fix:** the driver must be per-core-instance. `bindInstance` gets called once per core instance that carries asyncify exports; the wrap sites need to know which instance's driver to use. This means the emitter has to track, per import site, which core instance ultimately owns the suspend-capable frame. Non-trivial rework.

**1.5 (CORRECTNESS-BLOCKER) The driver's descriptor writes are wasm32-only despite the table promising wasm64 support.**

Quoted table:
```
wasm64:    [ ptr+0 : i64 current_ptr ]
           [ ptr+8 : i64 end_ptr ]
```

And the driver:
```js
const DATA_ADDR  = ex.cabi_realloc(0, 0, 8, 16 + STACK_SIZE);
view().setUint32(DATA_ADDR + 0, DATA_ADDR + 16, true);
view().setUint32(DATA_ADDR + 4, DATA_ADDR + 16 + STACK_SIZE, true);
```

For wasm64 those fields are `i64`, not `i32`, so under wasm64 `setUint32(DATA_ADDR + 4, ...)` writes into the high half of `current_ptr`, and `end_ptr` is never initialised. Also `cabi_realloc` on wasm64 has i64 params, so passing plain JS numbers may work only up to 2^53. Also `asyncify_get_state()` return type is `i32` per the plan, which is fine — but `start_unwind(ptr)` and `start_rewind(ptr)` take `i64` on wasm64, requiring a BigInt from JS. The plan claims wasm64 support without any of this.

**Symptom:** any wasm64 module immediately traps on `start_unwind` (bad descriptor) or `LinkError` at call site (wrong arg type).

**Fix:** either drop wasm64 support from the table + explicitly reject wasm64 modules at emit time, or bring the driver to two shapes.

**1.6 (DESIGN) The `errored` cell is dead code.**

Quoted:
```js
} catch (e) {
    errored = undefined; value = undefined;
    throw e;
}
```
`errored` is set to `undefined` on the reject path. The `if (errored !== undefined)` branch in `suspend` is unreachable. Either propagate `e` into wasm at the rewind site (set `errored = e`, throw during `stop_rewind` handling) or delete the cell. As-is it's a comprehension trap and hides the design decision — if a reviewer reads only the `suspend` branch they'll assume errors propagate wasm-side.

**1.7 (CORRECTNESS) `bindInstance` assumes `ex.memory` and `ex.cabi_realloc` are always exported.**

Quoted: `"call cabi_realloc(0, 0, 4, 16 + STACK_SIZE) once at instance-bind, and keep the pointer … Every wit-component core module already exports cabi_realloc"`. Later the plan admits `cabi_realloc` may be absent and adds a check. But `ex.memory` isn't checked at all: `const memory = ex.memory; ... new DataView(memory.buffer)` throws `TypeError` when the primary uses a non-default memory name (`linear_memory`, or any custom export). Also the plan's example uses align `8` for `cabi_realloc`, but the doc paragraph two above says `align = 4` — inconsistency.

**Fix:** thread the memory export name (`memory_export_name` from `detect_primary`) into `bindInstance` instead of hardcoding `ex.memory`, and check both before use.

---

## 2. Allow-list derivation errors

**2.1 (INTEGRATION-BLOCKER) `wiring.resolve_core_import_to_wit` does not exist and is non-trivial to derive.**

Quoted: `"Resolve (imp_mod, imp_field) back to a WIT-side (iface_ns, fn_name) via the wiring's canon-lower chain."` and: `"wiring.resolve_core_import_to_wit is new."`

The wiring today tracks provenance **outward** (given a scope-local core-func-index, find the canon-lower's `comp_func_provenance`, which maps to `CompFuncProv::Import { import_index }` → `tree.imports[import_index].name`). But the plan needs the **inverse**: given a core module's raw `(import_module_name, import_field_name)` (which is what Binaryen wants), find the corresponding WIT-declared import.

The only way to bridge is:
1. For each `CoreInstanceWiring::Instantiate { args }` in `wiring.emission_order`, take each `InstantiateArg { name: imp_mod, core_instance_index: src }`.
2. Find `src`'s `CoreInstanceWiring::FromExports { entries }` (or another Instantiate).
3. For each `FromExportsEntry { name: imp_field, index }` on the FromExports bag, look up `scope.core_func_provenance[index]`.
4. If it's `CoreFuncProv::Lower { component_func_index }`, follow `scope.comp_func_provenance[component_func_index]` to `CompFuncProv::Import`, then look up `tree.imports[import_index].name` → that's the WIT name.

This chain has to be walked per (scope, module). The plan's `parse_core_imports(&m.bytes)` merely re-parses the module's own import section — the module's import names are the `imp_mod` values (e.g. `"env"`), which the WIT-side matcher can't match without walking to step 4. The plan hand-waves the entire walk into one non-existent helper.

**Symptom:** in the jspi fixture, the WIT-side matcher hits `("$root", "async-double")` but the core import is `("env", "async-double")`. Without the walk, `onlylist_from_wiring` produces an empty list, Asyncify instruments **nothing**, and the runtime traps because the JS impl returns a Promise into an unwritable wasm frame.

**2.2 (DESIGN) `FromExports` bags and multi-hop aliases aren't in `parse_core_imports`.**

Quoted: `"parse_core_imports(&m.bytes)? — same primitive already used by extract_wiring around L866+"`. That primitive doesn't exist as a shared function; `extract_wiring` uses `wasmparser::Parser::new(0).parse_all(bytes)` recursively. Fine to add, but the description hides that this only sees the direct core module's imports — it won't see composite-lowered imports that reach the module through a `FromExports` bag whose entries were themselves aliases of another core instance's exports (the primary path for wac-plug composed cores).

**2.3 (CORRECTNESS) Wildcard-iface matcher may over-emit for non-canon-lowered imports.**

Quoted: `"Import not present in this core module. matches may hit a spec the fixture doesn't actually import. The onlylist loop only emits entries for imports it finds in the module's import section, so a fixture-drift matcher is a no-op."`

The complementary failure mode is not covered: a core module can import a name (`env.async-double`) that the WIT matcher doesn't match because the resolver failed to walk from `env.async-double` back to `$root/async-double`. The plan documents fail-soft on the wrong direction.

**2.4 (DESIGN) The fixture's `env` module name isn't the only observed shape.**

Quoted: `"the core import module-name is either "$root" or the component's chosen ns (hand-authored fixtures use "env")"`. Real-world jco-decomposed output uses various shapes: `"[export]local:demo/iface"`, mangled shim module names, `"$imports"`, and adapter-injected names like `"wasi_snapshot_preview1"`. The plan needs an explicit enumeration or a note that it exhaustively walks provenance and does NOT rely on lexical conventions.

---

## 3. Wasm-opt integration mistakes

**3.1 (BUILD-BLOCKER) `OptimizationOptions::set_pass_arg` — API name likely wrong.**

Quoted:
```rust
o.set_pass_arg("asyncify-imports", &async_imports.join(","));
```

`wasm-opt` (crate) exposes `add_pass_arg(&mut self, name: &str, value: &str)`. `set_pass_arg` isn't a method. Compile fails. Also `Pass::Asyncify` needs `Feature::All` or similar toolchain-side settings — the plan omits `.enable_feature(Feature::Multivalue)` etc. that Asyncify sometimes needs.

**3.2 (CORRECTNESS) Order-of-passes is wrong.**

Quoted: `"We always run -O2 after the transform"` — but the code is:
```rust
let mut o = OptimizationOptions::new_opt_level_2();
o.add_pass(Pass::Asyncify);
```
`new_opt_level_2()` seeds the default -O2 pipeline. `add_pass(Pass::Asyncify)` appends Asyncify **after** the -O2 passes. So it's opt2 → asyncify. Kripken's recommended order is opt → asyncify → opt (the second opt eliminates Asyncify's dead branches). This composition runs Asyncify last, so the "+10-30 %" figure the plan quotes doesn't apply — expect Emscripten-scale +50-70 %.

**Fix:** two-shot: run `-O3` alone into a temp buffer, then a second `wasm_opt` invocation with only Asyncify + `-O2`.

**3.3 (CORRECTNESS) `asyncify-imports@` semantics ≠ "instrumentation is suppressed everywhere it isn't reachable."**

Quoted: `"only listed imports are assumed to unwind; every other import is treated as synchronous, and instrumentation is suppressed everywhere it isn't reachable from a listed import."`

This conflates two Binaryen concepts. `--pass-arg=asyncify-imports@list` restricts **which imports can unwind** — but Binaryen still instruments any function reachable **from** listed imports **or** via indirect calls, because without `--asyncify-ignore-indirect` every `call_indirect` is a suspected async caller. In a component-model guest with resource drops through function tables, that's essentially the whole program. The claim of "narrow instrumentation → +10-30 %" is not what this flag combination produces.

The behaviour is closer to Emscripten's blanket case unless `--asyncify-ignore-indirect` is enabled or the guest is small.

**3.4 (DESIGN) `dep:wasm-opt` `default-features = false` claim.**

Quoted: `"default-features = false drops the crate's dwarf feature — we do not need LLVM DWARF sourcemap rewriting"`. The `wasm-opt` crate's default features do not obviously include an on-by-default `dwarf` feature keyed on the name; the crate historically requires a `dwarf` feature to enable DWARF, not to disable it. And `default-features = false` on this crate likely disables `parallel` (rayon-based) and other things that ARE needed. Worth checking the crate's actual Cargo.toml before shipping this snippet.

**3.5 (CORRECTNESS) Roundtrip through NamedTempFile discards on-close.**

Quoted:
```rust
let mut inp = NamedTempFile::new()?; std::io::Write::write_all(&mut inp, bytes)?;
let outp = NamedTempFile::new()?;
o.run(inp.path(), outp.path())?;
Ok(std::fs::read(outp.path())?)
```

`inp.write_all` doesn't `flush` — data may sit in the OS buffer and the wasm-opt invocation reads an empty / truncated file. Need `inp.flush()?` (or a `let _ = inp.as_file_mut().flush();`). Symptom is intermittent: works locally, fails on slow disks / CI.

Also: `Cargo`-side, `NamedTempFile` on Windows keeps the file open with an exclusive share mode by default, so `wasm-opt` fails to open it. Need `NamedTempFile::new_in(&std::env::temp_dir())?` plus `into_temp_path()` + drop before invoking wasm-opt.

**3.6 (INTEGRATION) Escape hatch spec is contradicted by its own error message.**

Quoted the error message when the feature is off: `"rebuild with cargo install wit-js-bindgen --features asyncify (or set WIT_JS_BINDGEN_WASM_OPT=path/to/wasm-opt to shell out)"`. But `WIT_JS_BINDGEN_WASM_OPT` is only read inside `transform_bytes`, which is `#[cfg(feature = "asyncify")]` — with the feature off, the env var path is never reachable. The user can set the env var and still hit the "requires the asyncify cargo feature" error. Move the env-var check to run **before** the feature gate.

---

## 4. Role-integration gaps

**4.1 (INTEGRATION-BLOCKER) `--async-fallback=dual` file layout has a chicken-and-egg.**

Quoted: `"const _backend = _selectSuspensionBackend(/*probe*/null);"` and the compile loop:
```js
_mods.set(<key>, await WebAssembly.compile(
    _backend === "asyncify" ? _module_bytes_N_asyncify : _module_bytes_N));
```

But `_selectSuspensionBackend(null)` calls `_SUSPENSION_BACKENDS.asyncify.isAvailable(null)`, whose body is `typeof instance.exports.asyncify_get_state === "function"` — `null.exports` throws `TypeError` immediately. Even if it soft-fails, the plan admits it returns `"none"` when JSPI is absent, so a non-JSPI host compiles the **non-asyncified** blob and then can't fall back later.

The plan's hand-wave: `"the module then falls through to "asyncify" on the *first* instantiate when it can probe the exports"` — but the fall-through would require recompiling with a different blob, which we've already decided against. The design is unimplementable as written.

**Fix:** `Dual` selection is a JSPI-only probe (`typeof WebAssembly.Suspending === "function"`); Asyncify is the fallback when JSPI is absent, so `isAvailable` for Asyncify at pre-compile time is "true if I have the asyncified blob and JSPI is absent." No instance probe needed.

**4.2 (INTEGRATION) `emit_deferred_starts` needs a driver per instance, but only has one.**

Quoted: `"L5199-5268 (emit_deferred_starts): replace the two-branch jspi ? WebAssembly.promising(_startFn) : _startFn (L5257-5260) with a single _driver.invoke(_startFn)."`

`_startFn` lives on `_instances[global]` — potentially a non-primary core instance. `_driver.invoke` (Asyncify) uses `ex.asyncify_get_state` **from the primary instance**, not from `_instances[global]`. If the non-primary is the one that actually asyncify-transformed and calls the async import, `_driver.invoke` runs the export once and returns without ever entering the unwind loop. Same root cause as 1.4.

**4.3 (INTEGRATION) `memoryProvider.driver` extension not typed as optional.**

Quoted: `"memoryProvider gains the driver: … NEW: required when async_fallback != None"`. Existing implementer-role fixtures don't supply `.driver`. If a user has `--async-fallback=asyncify` on their consumer/implementer emit and passes a memoryProvider without `.driver`, calls into suspend-wrapped imports crash on `_mp.driver.suspend`. The plan says "required when async_fallback != None" — but there's no proposal to add the runtime check. Should be an explicit `if (!_mp.driver) throw new Error("createImportBag: memoryProvider.driver is required when --async-fallback=<x>")` at the top of `createImportBag`.

**4.4 (INTEGRATION) RuntimeGuest role's `unreachable!` fires at the wrong site.**

Quoted: `"unreachable!("Role::RuntimeGuest does not participate in --async-fallback yet") at whatever code path first consults ctx.options.async_fallback in this file"`. But `runtime_guest.rs` may never consult it (Phase B doesn't wire it there). If nothing consults, `unreachable!` never fires and the flag silently no-ops — the bad path the plan wanted to avoid. Reject at CLI parse in `main.rs` instead: `if role == RuntimeGuest && async_fallback != None { bail!(...) }`.

**4.5 (INTEGRATION) Consumer's loosened `instantiate(module | Uint8Array | Response | Promise<...>)` is a source-compat break.**

Quoted: `"L578 (emit_instantiate signature): loosen the first parameter's accepted shape from Module | Promise<Module> to Module | Promise<Module> | Uint8Array | ArrayBuffer | Response."` The `_resolveModule` guard at `marshal.rs:80-84` rejects anything that isn't `WebAssembly.Module` or a `Promise`. Existing callers written against that guarantee (defensive `if (!(module instanceof WebAssembly.Module))` at their site) are now inconsistent with the emitted `.mjs`. Also `Response` requires `WebAssembly.compileStreaming` which pulls in `fetch`-shape assumptions — not a browser/node blanket win.

Suggest: keep `Module | Promise<Module>` as the sole accepted shape, and provide a **separate** `instantiate.fromBytes(...)` export. Documented at type boundary, no accidental behaviour change.

---

## 5. Reentrancy / lifetime bugs

**5.1 (CORRECTNESS) `pending` slot leaked on abort.**

Quoted:
```js
} catch (e) {
    errored = undefined; value = undefined;
    throw e;
}
```
Missing: `pending = undefined;` is not re-established on the catch path (it was cleared before await, so it's already undefined — OK). But `value` is set to `undefined` and never used since we throw. Fine. However — the `try` block covers `value = await p;` — if `p` was already cleared into `undefined` in a bizarre reentrancy race where a second call cleared it before the await, the double-cleanup papers over the underlying reentrancy bug. Belongs bundled with 1.1.

**5.2 (DESIGN) Instance-bound closures survive instance GC only as long as the driver.**

Quoted: `"The registry entries are module-scope but the returned handle is per-instance"`. If a caller re-instantiates via `WebAssembly.instantiate` a second time within the same module load (a legitimate pattern for parallel workers), each call creates its own `_driver`. But `_wasmImports[ns][fn]` closures created for the FIRST instantiate close over the FIRST `_driver.suspend`. If the second instantiate reuses the same `_wasmImports` reference (the emitter today builds `_wasmImports` inside `instantiate()` — good, per-call — but wiring across `_scopeMem` / `_scopeRealloc` module-scope globals will collide across concurrent instantiations). The plan's driver is per-instance but the emitter's globals aren't. Real interaction warning.

**5.3 (LIFETIME) 16 KB pinned per instance for every emit — including instances that never suspend.**

Quoted: `"cabi_realloc invocation cost. Our 16 KB allocation runs once per instance-bind. If a caller repeatedly instantiates … that is 16 KB of guest memory pinned per instance. Document."` This is worse than documented: the allocation runs unconditionally in `bindInstance` at Asyncify path selection, even if this specific instance never calls a suspending export. In a serverless per-request instantiation pattern with hot instances, that's 16 KB * N. Should be lazy: allocate on first `suspend` invocation, not at bind time.

---

## 6. JSPI/Asyncify co-existence

**6.1 (CORRECTNESS-BLOCKER) JSPI first, Asyncify second — but Asyncify's blob mutation ran anyway.**

Quoted: `"Precedence: JSPI first, Asyncify second, none last. JSPI is faster and lower-overhead (no -O2 + wasm-opt --asyncify bloat), so a host that can do both … picks JSPI. The Asyncify variant simply doesn't have its asyncify_* exports called; the +10-30 % module size is dead weight but nothing breaks."`

Not quite. Asyncify's transform inserts `call_indirect` guards and state-check branches into **every** transformed function — even when `asyncify_get_state()` always returns 0 at runtime, the runtime cost of the added checks is paid on every call. And when JSPI kicks in, `WebAssembly.Suspending` on top of Asyncify-instrumented imports means:
- The suspending wrapper returns a Promise, which JSPI unwinds via the promise-integration mechanism.
- But the Asyncify-instrumented caller expects the import to either return a value or invoke `start_unwind`. It gets neither — the JSPI stack switch is invisible to Asyncify.
- On the JSPI resume, the Asyncify-instrumented code re-enters the same function, and its Asyncify state check (`get_state() === 0`) sees Normal — it does not know a suspend happened. Depending on how Asyncify laid out the function body, that may work by accident (the state guard falls through) or trap.

Basically Asyncify-transformed code running under JSPI is unsupported combinatorial behaviour; the plan's claim "nothing breaks" is speculative. Recommend testing this explicitly (the `module_runs_on_real_jspi_when_asyncify_also_available` test does test — but only when `Dual` mode picks JSPI-native blob. In `Asyncify` mode on a JSPI host, we run Asyncified bytes under JSPI, which is the untested combination).

**6.2 (DESIGN) Explicit selector precedence collides with per-instance driver.**

If `_backend` is chosen once at module load (Dual mode) but `bindInstance` is per-instance, the two disagree on backend when JSPI availability changes between instantiates (never happens in practice, but the design has two ostensibly authoritative selectors). Pick one.

---

## 7. Wrong assumptions about the Phase A seam

**7.1 (SCOPING) None of the claimed Phase A identifiers exist in the tree.**

Verified via reading:
- `src/marshal.rs` ends at line 331 with `_translateHandle`; no `_SUSPENSION_BACKENDS`, no `_suspend`, no `_invoke`, no `_selectSuspensionBackend`.
- `src/emit/mod.rs`: `EmitOptions` has only `async_imports` and `auto_alias_wasi` (lines 30-42). No `AsyncFallback`, `asyncify_stack_size`, `asyncify_ignore_indirect`.
- `src/emit/js.rs:67-79`: `emit_jspi_guard` throws at load time — that's the entire Phase A JSPI surface.
- `src/emit/js.rs:1480-1486`: `suspending_wrap(jspi)` returns literal `("new WebAssembly.Suspending(", ")")` — no driver indirection.
- `src/main.rs`: no `--async-fallback` flag, no `warn_if_fallback_unimplemented`.

The plan notes this at the top under "Reality check up front," but the PR-1 scope in the sequencing section then becomes enormous: introducing `AsyncFallback`, `JS_SUSPENSION_REGISTRY`, `--async-fallback`, migrating every existing Suspending call site, renaming `emit_jspi_guard`, updating every test fixture and every `EmitOptions` literal, and shipping the JSPI-only registry backend. That's not "Phase A landed for real"; that's Phase A + backend registry + JS glue. The plan's `Sequencing` PR-1 is at least 3 PRs' worth.

**7.2 (SCOPING) `EmitOptions::default()` back-compat claim is fragile.**

Quoted: `"EmitOptions implements Default, so any downstream caller using struct-update syntax (EmitOptions { async_imports, ..Default::default() }) picks up the new fields without a source break."` Only if the callers currently use `..Default::default()`. `src/main.rs:178-181` and `224-227` don't (they list every field explicitly). Same for `tests/jspi.rs`. Struct-literal callers **will** hit a compile error, which is fine but contradicts the "backward-compatible" framing.

**7.3 (SCOPING) `warn_if_fallback_unimplemented` / `emit_async_fallback_notice` / `--async-fallback` don't exist.**

Quoted references to `warn_if_fallback_unimplemented` (multiple occurrences) and `emit_async_fallback_notice`. Neither is in the tree. Fine to add, but the plan reads as if they need to be removed as part of PR 4; there's nothing to remove.

---

## Prioritized summary

Correctness blockers (runtime bugs):
- 1.1 reentrancy guard leaks during `await`
- 1.2 aborted-suspend descriptor pointer never reset
- 1.3 JSPI invoke silently drops `promising` wrap when `WebAssembly.Function` missing
- 1.4 driver bound to single instance in composed components
- 1.5 wasm64 descriptor layout is wasm32-only
- 6.1 Asyncify-transformed code under JSPI is untested combinatorial behaviour

Integration blockers (build failures / unimplementable):
- 2.1 `wiring.resolve_core_import_to_wit` doesn't exist and requires real work
- 3.1 wasm-opt crate API name likely wrong (`set_pass_arg` vs `add_pass_arg`)
- 3.2 pass order is opt2 → asyncify (wanted: opt → asyncify → opt)
- 4.1 Dual-mode compile-loop can't select the right blob pre-instantiate

Design issues (future rework):
- 1.6 dead `errored` cell
- 1.7 `ex.memory` / `ex.cabi_realloc` unchecked
- 2.3, 2.4 core-import-name convention assumptions
- 3.3 `asyncify-imports@` semantics ≠ what plan claims
- 3.5 tempfile flush + Windows open-handle
- 4.3 `memoryProvider.driver` not guarded at runtime
- 4.4 RuntimeGuest unreachable at wrong site
- 4.5 loosened `instantiate` param shape is a compat break
- 5.2 module-scope globals collide across concurrent instantiate calls
- 5.3 16 KB pin at bind-time is not lazy
- 7.1 PR-1 scope is 3+ PRs, not "Phase A for real"
- 8 STACK_SIZE not actually parameterized in emitted JS

Speculative:
- 3.4 `wasm-opt` crate `default-features = false` may drop things we need (needs verification against the crate's actual manifest)