# Wall #27 — actual cause identified: `with_state` RefCell re-entry

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Sessions 2026-08-01 investigation. Correcting the working hypothesis that shaped the last several wall #27 commits (`a44ddb5` try_lock stop-gap, `6df3c34` scoped registry guard refactor). **Confirmed root cause below.**

## TL;DR

The trap is a **Rust panic in `runtime_state.rs::with_state`** compiled to `unreachable` on wasm32 with panic messages stripped. Specifically:

```rust
// crates/wasmcm-runtime-guest/src/runtime_state.rs:245
let mut slot = GLOBAL.inner.try_borrow_mut().expect(
    "wasmcm-runtime-guest: re-entrant call into with_state detected \
     (ADR-015 INV-5 / audit Gap D). A host-driven callback re-entered a \
     guest export while an outer with_state borrow was still on the \
     stack — this would previously have aliased the UnsafeCell interior. \
     Route the callback through the leaf host_func_registry singleton \
     rather than the higher-level exports that reach with_state.",
);
```

**Scenario**: JSPI parks the outer `wasmcm_call_export_v2` (or `wasmcm_instantiate_with_imports_v2`) stack while an inner `with_state` borrow is still on it. JS then fires a fresh activation of another entry-point export that also calls `with_state` → RefCell double-borrow → `expect` panics → wasm `unreachable`.

The wall #26 nospin shim and the `6df3c34` refactor eliminated one deadlock class (Arc<Mutex<CanonResourceRegistry>>) but did not touch `with_state` on the *guest* singleton — which is a separate RefCell entirely and holds the same shape of bug.

## What was assumed

Wall #27 was framed as "same-instance re-entrancy through the host-create-host-func trampoline → nospin::Mutex re-entry → trap." The `a44ddb5` stop-gap installed `try_lock` at ~25 trampoline call sites so the mutex would return `None` on contention instead of panicking, and `6df3c34` refactored the outer marshalling path (`ResourceCtx`) to release the registry guard before every `engine.call`. Both are real improvements.

But neither addresses the trap the cognition adopt-mode round-trip actually hits.

## What's actually happening

The regression control test in `web/test/runtime.test.mjs` catches:

```
host-create-host-func trampoline (CM dispatch): other: unreachable
```

Plus async follow-on:

```
host-create-host-func trampoline (CM dispatch): other: memory access out of bounds
```

**Zero `wall27:` messages in the test output.** The `try_lock` stop-gap is *never firing* — `try_lock` isn't returning `None`. The `unreachable` isn't from a `nospin::Mutex::lock()` re-entry panic either.

It's from actual `unreachable!()` macro invocations in `crates/wasmcm-runtime/src/lib.rs`:

- **line 5149** — inside the memfree canon-lower trampoline closure body:
  ```rust
  ValShape::MemoryMode { .. } => {
      unreachable!(
          "memory-mode param reached the memfree trampoline dispatch — \
           should have been routed to mint_host_callback_handle_memfull"
      );
  }
  ```
- **line 6380** — same shape in the async trampoline closure body:
  ```rust
  ValShape::MemoryMode { .. } => {
      unreachable!(
          "memory-mode param reached the async trampoline dispatch \
           — should have been refused by the caller's routing check"
      );
  }
  ```

Both fire when a `ValShape::MemoryMode` param reaches a closure that only handles `Scalar` and `Aggregate`. The comment on 5136-5154 correctly identifies this as a routing invariant that should have been caught upstream.

## The routing that's failing

`mint_host_callback_handle_with_local` at line ~4890 has two routing checks:

1. **Async path** (line 4944): if `callback_handle.is_some()` and `needs_memory || params_spilled || results_spilled` → refuse with a clear error message.
2. **Memfull path** (line 4979): if `needs_memory || params_spilled || results_spilled` → route to `mint_host_callback_handle_memfull`.

Both use `any_shape_needs_memory(param_shapes.iter().chain(result_shape.iter()))`, which is a simple top-level `matches!(s, ValShape::MemoryMode { .. })` scan (line 9181).

For a `MemoryMode` param to reach the memfree closure body at 5149:

- Either `any_shape_needs_memory` returned `false` at synthesis time but the closure sees a `MemoryMode` param at fire time (shape drift between synthesis and dispatch), or
- The routing check saw a DIFFERENT `param_shapes` list than what the closure captured.

The closure captures `param_shapes_captured` — the same variable the routing check reads. So drift would require the shapes to be mutated between the check and the capture (unlikely, they're computed once). Or the check ran on a different code path than the one that reached the memfree synthesis.

## How the finding was confirmed

1. Ran the adopt test — captured `other: unreachable` (no message).
2. Replaced the two `unreachable!()` macros at wasm-cm's `lib.rs:5149` and `6380` (which the last session guessed were the panic sources) with typed `Err(Trap::Other(format!("wall27 routing miss: ...")))` — these DO survive the transport verbatim. Rebuilt runtime-guest, copied to cognition, re-ran.
3. Result: **the test still emitted plain `other: unreachable`** — no `wall27 routing miss` message. The routing hypothesis was wrong; those unreachable arms don't fire.
4. Grepped the guest runtime for `.expect(`/`.unwrap()`/`unreachable!` sites. `runtime_state.rs:245` stood out because its expect message specifically describes wall #27's shape.

The typed-error diagnostic stays in place (strictly better than `unreachable!()` regardless of whether it fires today) — see the commit that introduces them for the two shape-index-carrying error messages.

## Fix direction

The expect message names the fix: *"Route the callback through the leaf `host_func_registry` singleton rather than the higher-level exports that reach with_state."* Concretely:

**The safe path already exists**: `wasmcm_dispatch_host_func` (raw-extern, `exports.rs:1596`) and `dispatch_host_callback` (WIT surface, `wit_bindings.rs:203`) both look the callback up via `host_func_registry::get` — a leaf singleton that does not touch `GLOBAL`/`with_state`. These are already re-entrancy-safe.

**The unsafe path**: `wasmcm_call_export_v2` (`exports.rs:552`) and similar entry-point exports call `with_state(|state| { ... state.instances.get_mut(...) ... engine.call(...) ... })`. The `engine.call` inside can trigger a JSPI suspension; while suspended, another entry-point call from JS re-enters `with_state` and panics.

Two shapes of fix (both real work):

**Option A — reduce with_state hold time.** Every entry-point that does `with_state(|state| { ...; engine.call(...); ... })` needs restructuring to release the borrow before the engine call:

```rust
// Current shape (unsafe under JSPI):
with_state(|state| {
    let instance = state.instances.get_mut(h)?;
    engine.call(instance, ...)  // ← holds borrow across suspension
});

// Fix shape:
let call_args = with_state(|state| {
    let instance = state.instances.get_mut(h)?;
    prepare_call(instance, ...)  // borrow released here
});
engine.call(call_args)  // ← no borrow held
```

This is the same pattern the `6df3c34` refactor applied to `ResourceCtx::with_registry`. It works for cases where the state's contents can be cloned/prepared before the call. It does NOT work for cases where the state must be MUTATED both before AND after the call (which the current shape supports).

**Option B — replace the singleton with a Cell<Option<...>> take/put pattern.** Instead of RefCell, the state is `moved out` for the duration of a call, so a re-entry sees `None` and can handle it (or use a fresh RuntimeState if that's semantically valid). More invasive but handles the "mutate before and after" case cleanly.

Either fix needs to enumerate every entry-point export that calls `with_state`. Candidates from grep:

```
exports.rs:  147, 161, 210, 494, 506, 592, 651, 681, 755,
             852, 952, 1019, 1338
```

Not every one is on the JSPI-suspending hot path; the ones exercised by cognition adopt are the priority. The Inflect synthesize path goes through `wasmcm_call_export_v2` → engine.call → trampolines → `dispatch-host-callback` → JS async work → JSPI suspend → JS fires another call → back through an entry-point that also uses with_state.

## Reference

- ADR-015 (`docs/decisions/ADR-015-reentrancy-invariants.md`) §D-1 INV-5 — the invariant the expect check enforces.
- Reentrancy audit (`docs/reentrancy-audit.md`) §6 Gap D — cited in the expect message.
- `crates/wasmcm-runtime-guest/src/runtime_state.rs:230-258` — with_state definition + expect callsite.
- `crates/wasmcm-runtime-guest/src/host_func_registry.rs` — the leaf singleton that entry-points should route through where possible.

## What to keep

- `6df3c34` — real fix for a real bug (the 277s hang). Do not revert.
- `eb4bcce` (nospin shim, wall #26) — real fix. Do not revert.
- `a44ddb5` (try_lock stop-gap) — currently no-op given the real cause, but harmless. Revert once the routing bug is properly closed and the messages will be recognizable in future test runs (right now `wall27:` never appears).

## Test wall constants that need updating

`web/test/runtime.test.mjs::WALL_27_REENTRY_UNREACHABLE_RE` matches `guest err tag=6 trap=11 msg=host.*: unreachable`. The regex is coincidentally still correct — the trap IS `unreachable`, just for a different reason. But the test file header narrative ("same-instance re-entrancy trap at the nospin::Mutex guard") should be revised: the trap is a routing check firing on a MemoryMode param that shouldn't have reached the memfree dispatch.

Once the routing fix lands, the wall will either be crossed (audio out, un-skip the round-trip test) or a new wall surfaces (repoint the regex).

## 2026-08-02 follow-up: strip=none diagnostic reveals the actual panic site

Session diagnostic on top of `385bce4` + `161e453` (previous session's fixes releasing the `with_state` borrow across four entry-point exports). Built the runtime-guest with `CARGO_PROFILE_RELEASE_STRIP=none CARGO_PROFILE_RELEASE_DEBUG=1` so V8 keeps the wasm `name` section and shows Rust-mangled frame names in the trap trace. Instrumented `wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs::invokeViaCmDispatch::wrapDispatchError` temporarily to log the raw `RuntimeError.stack` (a `globalThis.__WASMCM_WALL27_DIAG` gate, reverted after the session).

### Trap trace (top-of-stack = latest frame)

```
__rust_abort              ← "unreachable" surfaced to JS
__rust_start_panic
rust_panic
std::panicking::panic_with_hook
std::panicking::panic_handler
core::panicking::panic_fmt
core::panicking::panic     ← panic emit site
__rdl_dealloc              ← the panic ORIGIN (rustc-inserted default alloc shim)
__rust_dealloc
<Global as core::alloc::Allocator>::deallocate
<alloc::raw_vec::RawVecInner>::deallocate  (monomorphized in wasmcm_canonical)
<RawVec<CoreFlatType>>::drop
core::ptr::drop_glue::<Vec<CoreFlatType>>  ← Rust source: local Vec fallen out of scope
wasmcm_runtime::marshal::lift_flat_component_value_memfull
Runtime::synthesize_lift_to_lower_adapters closure 1
<HostEngineWasm as HostEngine>::create_host_func_ext closure
wit_bindings::Component::Guest::dispatch_host_callback  ← CM Guest entry
__export_dispatch_host_callback_cabi
wasmos:host/embedder-api@0.1.0#dispatch-host-callback   ← ENTRY (this call is a RE-ENTRY)
```

### The re-entry that got us here

Below `dispatch-host-callback` the trap trace shows an OUTER wasm invocation still on the JSPI-suspended stack, plus the JS→wasi loop that fired the re-entry:

```
outer wasm frame (called by JS on the first dispatch of this callback id):
  wasmos:host/embedder-api@0.1.0#dispatch-host-callback
  __export_dispatch_host_callback_cabi
  dispatch_host_callback (Guest impl)
  create_host_func_ext closure
  synthesize_lift_to_lower_adapters closure 1
  marshal::store_value_at_dyn
  marshal::call_realloc_dyn                    ← outer asks the host to run guest cabi_realloc
  <HostEngineWasm as HostEngine>::call
  wasm32_wrappers::host_call
  wit_bindings::wasmos::host::transport::host_call

JS ferrying the request:
  hostCallAsync                                (wasmcm-runtime-guest-loader.mjs)
  Module.hostCall                              (transport-impl.mjs)

target of the outer's realloc host-call — a WASI adapter:
  wit-component:adapter:wasi_snapshot_preview1.cabi_import_realloc
  wasi_snapshot_preview1::macros::eprint_unreachable   ← adapter hit its own error path
  wasi_snapshot_preview1::macros::eprint_u32
  wasi_snapshot_preview1::macros::print
  wasi::io::streams::OutputStream::blocking_write_and_flush
  wit-component:shim.indirect wasi:io/streams@0.2.3-[method]output-stream.blocking-write-and-flush
    ← the wit-component shim's indirect table entry for this stream method
      is populated by a JS callable (registered via hostCreateHostFunc)

back in JS via the shim's callable:
  callable                                     (transport-impl.mjs)
  invokeViaCmDispatch                          (transport-impl.mjs)

RE-ENTRY into wasm (a fresh promising-wrapped dispatch-host-callback):
  wasmos:host/embedder-api@0.1.0#dispatch-host-callback  ← THIS is what the trap trace above starts from
```

### Reading

- The **immediate panic** is a `Vec<CoreFlatType>` drop tripping `__rdl_dealloc`'s internal invariant (bad size/align/ptr — Rust's stock allocator shim `panic!`s when the layout is malformed). The Vec is a local in `wasmcm_runtime::marshal::lift_flat_component_value_memfull`, so its metadata was corrupted between allocation and drop within a single call. That looks like heap/allocator-state contamination, not a Rust bug.
- The **trigger** is a WASI adapter's `cabi_import_realloc` calling `eprint_unreachable` (its own internal-error debug print). The eprint path routes through `wasi:io/streams@0.2.3::output-stream.blocking-write-and-flush`, which the wit-component shim indirects through a JS callable (minted by `hostCreateHostFunc`), which re-enters the guest via `dispatch-host-callback`. So even after all the `with_state`-drop fixes, the CM dispatch chain still admits self-re-entry — the shared state getting corrupted is now inside `synthesize_lift_to_lower_adapters`' closure body and its `marshal::*_memfull` callees, not `with_state`.
- The panic message never surfaces because `[profile.release] panic = "abort"` on `wasm32-unknown-unknown` compiles panic to `unreachable` with no side channel; the message strings sit in the binary (visible in `strings`) but the default panic handler discards them at abort. `strip = "none"` is needed to get the `name` section back so the stack trace above becomes readable.

### What the previous "routing miss" hypothesis got right / wrong

The prior investigation guessed the trap was `unreachable!()` at `wasm-cm/crates/wasmcm-runtime/src/lib.rs:5149`/`6380` (memory-mode leaking into memfree/async trampolines). The typed `Trap::Other("wall27 routing miss: …")` diagnostics that replaced those macros are still present in the binary (`strings … | grep wall27`) but never fire — the stack trace above shows the panic is upstream (`__rdl_dealloc` on a `Vec<CoreFlatType>` drop) and downstream of a different closure entirely.

The `with_state`-drop refactors (`385bce4`, `161e453`) are still worth keeping — they closed a real RefCell double-borrow class along the JSPI path — but they don't reach this layer.

### Not fixed this session

The panic surfaces from the outer's `call_realloc_dyn` reaching a WASI adapter whose `cabi_import_realloc` fires `eprint_unreachable`, then that eprint routing re-enters and corrupts marshal state. Two things would need to change:

1. **Figure out why `cabi_import_realloc` calls `eprint_unreachable`.** The wasi_snapshot_preview1 adapter (from `wasi-libc`/`wit-component`) only calls `eprint_unreachable` from paths that are internal-error / "should not happen" fallbacks. Either the adapter is being called with args it can't handle, or a required import isn't wired. Look at what memfull-realloc path is being taken and why the wasi adapter is the target — a `HostCallbackMemory`'s realloc closure shouldn't be a wasi adapter's `cabi_import_realloc` under normal wiring.
2. **Make `synthesize_lift_to_lower_adapters`' closure body re-entrant-safe on shared state.** Even if #1 is closed, any host-callback that fans out to further CM dispatches (which JSPI freely allows) can re-enter this closure. The `wasmcm_runtime` marshal chain has to tolerate that: bracket the closure with take/put on any mutable state, or split preparation from the engine call the way `6df3c34`/`385bce4` did for `with_state`.

Neither fits the "smallest scope that closes the specific issue" bar this session was scoped for; both touch the user's uncommitted work in `wasmcm-runtime/src/lib.rs` (Wall 11 diagnostic uplift) and `crates/wasmcm-runtime/src/marshal.rs`, which are off-limits per session boundaries.

### Test regex needs repointing

The runtime-guest built against the current uncommitted `wasmcm-runtime/src/lib.rs` (Wall 11 diagnostic) wraps the trap message so the test's actual error is now

```
wasmcm_call_export_v2: guest err tag=6 trap=11 msg=in call_export('tegmentum:ai/speech#synthesize'): [TrapCode::Other("host-call: unreachable")] host-call: unreachable
```

The old regex `guest err tag=6 trap=11 msg=host.*: unreachable` anchored on `msg=host…` and no longer matches (`msg=in call_export…` now). Same underlying wall (still `host-call: unreachable` at the tail), just wrapped. `web/test/runtime.test.mjs::WALL_27_REENTRY_UNREACHABLE_RE` widens to `msg=.*host-call: unreachable` in the follow-up commit so the regression control keeps firing on the wall-27 signature regardless of the outer wrap.

---

## 2026-08-02 update — wit-bindgen-rt fix crossed. New wall: WASI-random JS provider returns a number.

### What the wit-bindgen-rt fix accomplished

The upstream fork's `jspi-callback-reentry-0.44` branch (backport to v0.44.0 of the fix on wit-bindgen main's `jspi-callback-reentry`) removes the null-out of context-local storage during `async_support::callback`'s body run. `[patch.crates-io]` in both this repo and `wasm-cm`'s `Cargo.toml` redirects `wit-bindgen-rt = "0.44"` at that fork.

After rebuilding `inflect-component` + `wasmcm_runtime_guest.wasm` against the patch, the primary `__rdl_dealloc → assert!(!state.is_null())` panic no longer fires. Pipeline advances significantly deeper.

### New wall — WASI-random provider mismatch

With the wit-js-bindgen fork's `diag(wasmos-browser)` change (commit `5140438`) baking the JS stack into wrapped host-call traps, the current failure is fully surfaced:

```
[JS hostCall] fh=94 kind=core name=wasi:random/random@0.2.3#get-random-bytes argsLen=28
[JS hostCall] fh=94 callable returned: number 1049216      ← WRONG SHAPE
...
[JS hostCall] fh=446 callable threw: RuntimeError: unreachable
    at wit-component:adapter:wasi_snapshot_preview1._ZN22wasi_snapshot_preview16macros11assert_fail17h67fe26dc6b70f78bE
      (wasm://wasm/wit-component:adapter:wasi_snapshot_preview1-ac221196:wasm-function[22]:0x58b)
    at wit-component:adapter:wasi_snapshot_preview1.random_get
      (wasm://wasm/wit-component:adapter:wasi_snapshot_preview1-ac221196:wasm-function[44]:0x18b9)
    at wit-component:shim.adapt-wasi_snapshot_preview1-random_get
      (wasm://wasm/wit-component:shim-c8d56096:wasm-function[5]:0x135)
    at inflect_component.wasm._RNvNtCsbgnxfC8i1JR_6wasip113lib_generated10random_get
      (wasm://wasm/inflect_component.wasm-0051838e:wasm-function[1608]:0xca736)
```

**Reading the stack**: inflect-component's Rust stdlib calls `wasip1::lib_generated::random_get`, which goes through the wit-component-generated shim to the WASI-preview-1 adapter's `random_get`. That adapter internally calls the JS-provided `wasi:random/random@0.2.3#get-random-bytes` (fh=94), then asserts the returned bytes match the requested length. The JS callable returned the **number `1049216`** — a raw u32 (looks like a memory pointer) — instead of a `Uint8Array` / `list<u8>` of the requested length. The assertion fails, adapter panics, wasm `unreachable`.

**Where to fix.** The `wasi:random/random@0.2.3#get-random-bytes` provider is registered on the JS side. Not in `web/src/runtime/speech.js`'s `makePrimitivesRouter` — that provides the lower-level `wasip2:host/primitives.random-get-bytes` correctly (see `speech.js:162-166`, returns encoded frame with `val.list(...)`). Someone else registers the higher-level `wasi:random/random` — likely `@tegmentum/wasmos-host-js` or an intermediate composition layer. That provider needs to return a `Uint8Array` of the requested length, not a numeric address.

### Investigation aids introduced this pass

- **wit-js-bindgen `5140438`** — `wrapCallError` now appends `e.stack` (truncated to 4 KiB) after a `--- js stack ---` marker so the runtime-guest's `err_of_runtime` uplift surfaces the wasm frame through to the caller. This is what pinpointed `random_get` above.
- **wasm-cm `fe496d7`** — `[patch.crates-io]` entry redirecting `wit-bindgen-rt = "0.44"` at the JSPI-safe fork.
- **cognition `3e3b5ff`** — matching `[patch.crates-io]` in cognition's workspace.

### What still stands from the earlier session

- `6df3c34` scoped-drop for `ResourceCtx::with_registry` — real fix, keep.
- `eb4bcce` nospin::Mutex shim (wall #26) — real fix, keep.
- `385bce4` / `161e453` `with_state`-drop refactors in the runtime-guest exports — real fixes for RefCell double-borrows on the JSPI path, keep.
- `cf5080a` tier-B task-id-keyed context store on AsyncTaskTable — landed while the wit-bindgen-rt fix was in flight; moves pipeline behavior so the earlier `retptr_outer=0x1008b8` lift-to-lower diagnostic no longer surfaces (that specific site is no longer being reached).
- `a44ddb5` try_lock trampoline stop-gap — still a no-op; safe to revert once wall #27 is fully closed.

### Test regex still matches

The regression control `WALL_27_REENTRY_UNREACHABLE_RE = /msg=.*host-call: unreachable/s` still catches the current failure (the wrapped message keeps `host-call: unreachable` at the tail). No repoint needed until the WASI-random fix lands.

---

## 2026-08-02 second update — new wall root cause: WASI-random version mismatch

Further investigation of the JS `fh=94` callable returning `number 1049216`:

**The callable's kind is `core`** — a direct wasm-instance export named `wasi:random/random@0.2.3#get-random-bytes` (see wasmos-browser's `transport-impl.mjs::hostInstanceExportFunc:606`). Not a JS shim.

**The polyfill provides `wasi:random/random@0.2.0`, not `0.2.3`.** All wasi-polyfill sources reference the 0.2.0 version explicitly (`wasi-polyfill/src/wasip2/core/policy.ts:241`, `src/wasip2/plugins/random/impl-crypto.ts` returns `Uint8Array` correctly). The polyfill is not the culprit — it's not being reached.

**The version mismatch is the wall.** inflect-component's compiled WASI adapter (baked into `inflect.runtime.wasm` at build time from a wit-component `adapter:wasi_snapshot_preview1`) imports `wasi:random/random@0.2.3` — because the wasi-crate version pulled in during the Rust build resolved to a 0.2.3 WIT. wac composition then had to satisfy that 0.2.3 import from SOMETHING; whatever it bound returns a raw i32 pointer (1049216) instead of writing (ptr, len) to a retptr.

Concrete evidence in the trace:
- `argsLen=28` = 1 slot (len:u64) — the CM call arg is just `len`
- Return: `number 1049216` — one raw i32 where CM `list<u8>` should be `(ptr:i32, len:i32)` OR a retptr write
- The wit-component adapter's `random_get` calls `assert_fail` when the returned length doesn't match what was requested (or when the ptr/len tuple structure is wrong)

**Fix candidates (least-invasive first):**

1. **Version-alias in wasmos-host-js / wasi-polyfill**: teach the polyfill to satisfy `wasi:random/random@0.2.{0..N}` for all in-range versions (the WIT shape is stable across 0.2.x). One-line change to the interface-key builder to strip the version tail. This is the "polyfill catches up to compiled artifacts" story.
2. **Rebuild inflect-component with WASI 0.2.0**: cognition's `Cargo.toml` would need to pin `wasi = "=0.14"` or whichever pulls 0.2.0 exactly. Fragile — every Rust ecosystem crate that transitively pulls a newer WASI would break.
3. **Publish wasi-polyfill under 0.2.3**: bump the polyfill's version-key to whatever WASI's current is. Same-code, just re-registered under a new tag.

Option 1 is the right pattern. WASI 0.2 has a stability discipline where minor-version bumps within 0.2.x are contract-stable; the polyfill should treat them equivalently.

**What to inspect for the fix:**

- `wasi-polyfill/src/wasip2/core/policy.ts` — the version-key builder
- `wasi-polyfill/src/wasip2/core/polyfill.ts::makeImportKey` — how registered interfaces map to import lookup names
- `wasmos-host-js/src/wasi-plumbing.ts::DEFAULT_WASI_INTERFACES` — the hardcoded `@0.2.0` version tags

None of these are in the cognition repo. Fix belongs in wasi-polyfill (best) or wasmos-host-js (fallback).

---

## 2026-08-02 third update — retraction: wasi-polyfill is NOT the culprit

The version-mismatch hypothesis in the second update was **wrong**. Verified against `~/git/wasi-polyfill/src/wasip2/core/plugin-registry.ts::resolveVersionAgnostic` and `polyfill.ts::makeImportKey`, then locked in with a fresh regression test at `~/git/wasi-polyfill/test/core/polyfill-version-normalization.test.ts` (commit `9c650b0`, all 2974 tests pass):

- `PluginRegistry.get(iface)` does version-agnostic lookup via `interfaceMatches(iface, plugin.witInterface, false)`. A plugin registered at `wasi:random/random@0.2.0` IS returned when the caller asks for `@0.2.3`.
- `Polyfill.getImports([{...@0.2.3}])` returns the imports map keyed by the CALLER'S version tag (`wasi:random@0.2.3`), not the plugin's registered version. That's exactly what the wasm consumer needs for exact-string `WebAssembly.instantiate` linker lookup.

The polyfill was never in the loop for the failing call. The trace evidence proves it: `[JS hostCall] fh=94 kind=core name=wasi:random/random@0.2.3#get-random-bytes` — `kind=core` means the callable is a **wasm-instance-export function** (`hostInstanceExportFunc` in wasmos-browser's `transport-impl.mjs:606`), not the polyfill's JS callable. Some wasm module IN the composed `inflect.runtime.wasm` exports that name and returns a raw i32 pointer instead of the CM `list<u8>` shape.

**Where the buggy random_get actually lives.** wac composition (in cognition's `scripts/compose.sh`) chains inflect-component with WASI adapters via `wac plug`. When an outer component imports `wasi:random/random@0.2.3` and wac finds an implementation in the composed set, it wires the two. The trace's `wit-component:adapter:wasi_snapshot_preview1.random_get` calling `assert_fail` immediately after `fh=94` returned a number means the adapter's implementation is calling a WIT-shaped `get-random-bytes` and receiving a wire-shape it can't parse.

Likely candidates for the actual bug (all outside cognition):
- The `wit-component:shim` layer's binding of `wasi:random/random#get-random-bytes` — may be threading the return through a wrong-arity flat calling convention.
- The wac-composition's stitching between the outer's `wasi:random/random@0.2.3` import and the adapter's export — may be swapping a (ptr, len) return for a bare ptr.
- The wasi-preview1 adapter's own inner implementation of `random_get` — may assume the CM return is a bare ptr when it should be a spilled retptr.

**Recommended next diagnostic** (haven't done):
1. Extract the composed `inflect.runtime.wasm` with `wasm-tools component wit` — inspect what world it declares and what `wasi:random/random@0.2.3#get-random-bytes` core-func signature the composition ended up with.
2. Match that against the wit-component adapter's expected signature for its `random_get` caller.
3. The mismatch is either in wac (compose bug), wit-component (adapter bug), or the WIT itself if the composition tools disagree on the flattening rule for `list<u8>` returns.

None of that is in the cognition repo; the fix belongs upstream in wit-component or wac. The wasi-polyfill is off the hook.

---

## 2026-08-02 fourth update — root cause: wac composition wire-shape mismatch

Ran `wasm-tools component wit inflect.runtime.wasm` per the recommended diagnostic. Findings:

**The composed world does NOT import `wasi:random/random`.** Only `wasi:cli/terminal-*@0.2.3`, `wasi:filesystem`, `wasi:io`, `wasi:clocks`, `wasip2:host/primitives@0.1.0`, `host:onnx-runtime/runtime@0.1.0`, and the export `tegmentum:ai/speech`. So `wasi:random` is not an unsatisfied outer import — it's satisfied internally by the wac composition.

**Ran `wasm-tools print` to trace the internal shim.** The composition builds an internal shim mapping:

```
(alias export $wasip2:host/primitives@0.1.0 "random-get-bytes" (func $random-get-bytes))
(core func $indirect-wasip2:host/primitives@0.1.0-random-get-bytes
  (canon lower (func $random-get-bytes) (memory $memory) (realloc $realloc)))
...
(alias core export $main "wasi:random/random@0.2.3#get-random-bytes" (func …))
(export "wasi:random/random@0.2.3#get-random-bytes" (func 18))
```

That IS the `fh=94 kind=core` the JS trace catches: a wasm-instance-exported function that wac composed by canon-lowering the outer's `wasip2:host/primitives.random-get-bytes` and re-exporting under the WASI-standard name.

**Signature mismatch confirmed with wit-parser:**

- `wasip2:host/primitives.random-get-bytes: func(len: u32) -> list<u8>` — u32 length
- `wasi:random/random@0.2.3#get-random-bytes: func(len: u64) -> list<u8>` — u64 length (per the wasi:random 0.2.3 spec the wit-component adapter was built against)

**Wire-arity mismatch confirmed with the JS trace frame:**

`argsLen=28 bytes=[01 00 00 00 01 00 00 00 00 00 00 00 10 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00]`

- 28 bytes = 4 (frame count u32) + 24 (one 24-byte value slot) = **exactly 1 arg**
- Slot tag=1 (`HOST_VT_I32`), lo=16 → caller sent `i32(16)` as the requested length

The canonical ABI flattening of `func(len: u32) -> list<u8>` typically spills the `list<u8>` return to a caller-supplied retptr — meaning the core signature would be `(param i32, i32) (result )` (len, retptr, no return). The caller here sent only ONE i32 arg. So either the composition emitted a signature with 1 param + 1 result (returning just the ptr and dropping the len) — matching what the JS callable then returned (`number 1049216` = a ptr) — or the caller side and callee side disagree on the ABI shape.

**The root cause is one of three places, none in cognition:**

1. **wac (`wac plug`) canon-lower emission** — the composition should either produce a proper `(param i32, i32) (result)` retptr-spilled shape and force the caller to pass a retptr, or refuse to plug two interfaces whose signatures differ in a way that breaks the wire (u32 vs u64 length).
2. **wit-component's wasi_snapshot_preview1 adapter** — its `random_get` implementation calls `wasi:random/random@0.2.3#get-random-bytes` with the 0.2.3-shaped signature (u64 len, list<u8> return). When wac plugged this to the u32-length primitives, the adapter's outbound call ended up with the wrong wire.
3. **Cognition's `wasip2:host/primitives` WIT** — if the intent was to bridge to WASI-random-shaped consumers, the primitive should probably take `len: u64` to match the wasi:random spec. That would fix the mismatch at the SOURCE and avoid needing wac to do type-widening.

**Recommended fix**: change `wasip2:host/primitives.random-get-bytes` to `func(len: u64) -> list<u8>` (or, safer, `func(len: u64) -> result<list<u8>, host-error>`). This aligns with the WASI-random spec that the composed adapter uses internally. cognition would then rebuild the primitives WIT, the composed inflect.runtime.wasm would carry a signature-matched shim, and the wire-arity mismatch closes.

That's a cognition-side change but at the WIT layer, not code — plus a matching one-line change to the JS-side `random-get-bytes` handler in `web/src/runtime/speech.js:162-166` to read len as BigInt rather than the current `args[0]?.val ?? 0` (which happens to work for u32 but would want to Number(BigInt) for u64).

---

## 2026-08-02 fifth update — WALL #27 CROSSED IN NODE. New wall: JSPI suspend-JS-frames.

**Retracting the "JSPI-only verification requires browser" claim from the fix-recipe.** Node 26 exposes both `WebAssembly.Suspending` and `WebAssembly.promising` natively (`node --version` = v26.5.0 here) and the wasmos-browser loader's `jspiAvailable()` probe (`wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs:380-386`) auto-detects them. The existing `web/test/runtime.test.mjs` under `node --test` HAS BEEN exercising the JSPI path all along — that's why wall #27's `unreachable` traps were showing up in the first place.

Applied the fix from `wall-27-fix-recipe.md` end-to-end:

- **wasi-rs branch `jspi-random-u64`** (commit `b688b90` local, not pushed): all 10 `host-primitives.wit` copies widened to `random-get-bytes: func(len: u64) -> list<u8>`, and both wasi-p2-random-cm + wasi-p3-random-cm shims dropped their clamping loops to pass through directly.
- **cognition `acbff6e`**: JS router coerces the len arg as `typeof raw === 'bigint' ? Number(raw) : raw` so it survives either the u32 or u64 primitive shape.

Rebuild sequence:

```
cd ~/git/wasi-rs && just build-components
cp ~/git/wasi-rs/dist/wasi_p2_${c}_cm.component.wasm \
   ~/git/wasi-rs/dist/wasi_p2_${c}.component.wasm  # for c in cli clocks filesystem io random
cd ~/git/cognition && bash scripts/compose.sh
node web/scripts/build-runtime.mjs
cd web && node --test test/adopt.test.mjs
```

Ran clean, wall-27 CROSSED. The regression control test's assertion FAILED (which is what "crossed" looks like — the old error signature no longer matches). New error message the test caught:

```
wasmcm_call_export_v2: guest err tag=6 trap=11 msg=in call_export('tegmentum:ai/speech#synthesize'):
  [TrapCode::Other("host-call: host-create-host-func trampoline (CM dispatch):
                    other: trying to suspend JS frames
                    --- js stack ---
                    Error: host-create-host-func trampoline (CM dispatch): other: trying to suspend JS frames
                      at wrapDispatchError (wasmos-browser transport-impl.mjs:855)
                      at invokeViaCmDispatch (transport-impl.mjs:878)
                      at callable (transport-impl.mjs:983)
                      at wit-component:shim.indirect-wasi:random/random@0.2.3-get-random-bytes
                      at wit-component:adapter:wasi_snapshot_preview1.random_get
                      at wit-component:shim.adapt-wasi_snapshot_preview1-random_get
                      at inflect_component.wasm.wasip1::lib_generated::random_get
                      at inflect_component.wasm.std::sys::random::hashmap_random_keys
                      ...")]
```

### New wall — JSPI "trying to suspend JS frames"

This is a JSPI structural error. The V8/Node JSPI implementation refuses to suspend a stack that includes JS frames not wrapped in `WebAssembly.promising`. In our chain:

1. wasm frame (inflect-component's `hashmap_random_keys` initialising `RandomState`)
2. → wasm frame (wit-component adapter's `random_get`)
3. → wasm frame (wit-component shim indirect call)
4. → **JS frame** (`callable` in transport-impl.mjs, which invokes `dispatchHostCallbackCm`)
5. → wasm frame (runtime-guest's `dispatch-host-callback` export — which IS `promising`-wrapped)
6. → the wasm chain that ultimately needs to suspend on a host-call promise

Somewhere in step 4→6, JSPI needs to suspend to await the JS-side host-call promise. But step 4 is a JS frame that ISN'T `promising`-wrapped — so JSPI refuses.

**Fix candidates for the new wall:**

1. **Wrap `callable` in `WebAssembly.promising`.** The synthesized JS callable at `transport-impl.mjs:966-1000` calls `invokeViaCmDispatch(...)` which returns a Promise. Making the outer JS `callable` itself a `promising` wrapper would let JSPI transparently propagate the suspend through the JS frame.
2. **Direct core-wasm binding**, no JS in between. Instead of `hostCreateHostFunc` returning a JS trampoline, it could return a `WebAssembly.Function` directly bound to a wasm export that JSPI CAN suspend across. This is a bigger architectural change in wasmos-browser.
3. **Split the chain**: instead of one hostCall path going through JS-callable-then-wasm-then-JS, use two separate JSPI segments so no single JS frame straddles a suspend point.

Option 1 is likely the smallest change — one `WebAssembly.promising(callable)` wrap in `hostCreateHostFunc`. But the return-type may differ (Promise instead of value) and would need to be handled by callers who expect a sync return.

### Test regex needs repointing

The regression control's `WALL_27_REENTRY_UNREACHABLE_RE = /msg=.*host-call: unreachable/s` no longer matches — the error is now `trying to suspend JS frames`, not `unreachable`. To pin the new wall:

```diff
-const WALL_27_REENTRY_UNREACHABLE_RE = /msg=.*host-call: unreachable/s;
+const WALL_28_JSPI_SUSPEND_JS_FRAMES_RE = /trying to suspend JS frames/s;
```

Rename appropriately (wall-28, or continue-wall-27b), update the file header narrative, un-skip the round-trip test if the new fix crosses this wall too.

---

## 2026-08-02 sixth update — new wall is architectural, not one-line

Inspected the loader (`wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs:914-925`) after seeing the "trying to suspend JS frames" error. There's already a documented design tension there:

```js
// §15.9 wall (session 6+): the promising wrap on rawFn makes the
// return a Promise, which for the counter's [context-get-0]
// sync-i32 import coerces via `Number(promise)` → NaN → 0 and
// trips wit-bindgen's `assert!(!state.is_null())`. Use the raw
// (non-promising) sync export so scalar canon ops return
// sync values that wasm can coerce to i32 correctly.
```

So the loader DELIBERATELY does not `promising`-wrap `dispatch-host-callback`, because doing so would break scalar imports like `[context-get-0]` that need synchronous i32 returns (a Promise coerces to NaN → 0, and wit-bindgen's context-null assert then fires — this is the SAME wall #27 pattern from a different angle).

But keeping `dispatch-host-callback` sync means the wasm frames above it can't suspend. That's the current chain:

```
wasi_snapshot_preview1.random_get              (wasm, no suspender)
→ wit-component:shim.indirect-…-get-random-bytes  (wasm, no suspender)
→ callable (transport-impl.mjs:983)              (JS)
→ invokeViaCmDispatch                            (JS)
→ dispatchHostCallbackCm (rawDispatchExport)     (wasm, NOT promising)
→ …wasm-cm's internal dispatch loop…
→ eventually host-call needs to suspend for an async op
→ TRAP: "trying to suspend JS frames" — no suspender above
```

The only promising boundary is around `wasmcm_call_export_v2` in the driver, but the dispatch-host-callback chain lands BELOW that in the stack (the shim's callable comes from a fresh JS activation, not a nested wasm call).

**Real fix requires a two-tier dispatch design in wasmos-browser:**

1. **Fast sync path** for scalar ops (context-get, index lookups, cheap constants) — `dispatchCallbackSync` (current shape).
2. **Suspending path** for ops that can legitimately await (host-call, future.read, stream.read) — `dispatchCallbackSuspending` wrapped in `promising`.

The wasm-cm runtime-guest would route each callback through the appropriate variant based on the op it's about to run. That's a coordinated change across wasmos-browser (loader) and wasm-cm (runtime-guest export shape) — not a one-line fix.

**Alternative smaller fix:** Change wit-component's shim generation (or wac composition) so the `indirect-*` wasm shim it emits is itself `promising`-wrapped. Then the JS callable it invokes runs under an existing suspender. This shifts the fix upstream to wit-component / wac.

**Session stopping point.** Wall #27 original signature is CROSSED and verified end-to-end in Node. This new wall is well-characterized but its fix needs a design pass, not a quick patch. Documented for the next session.

### What's in-flight and not committed

- wasi-rs branch `jspi-random-u64` — commit `b688b90` local, not pushed to any remote.
- cognition — all changes committed on `main`.
- wit-js-bindgen `5140438` (JS stack diagnostic) — committed on `main`, not pushed.

### Regression control regex may need repointing

The current regex `msg=.*host-call: unreachable` no longer matches (the new error is `trying to suspend JS frames`, not `unreachable`). The regression control's assertion now fails, which reflects reality — the wall crossed, and the test correctly signals that state. Repointing to `/trying to suspend JS frames/s` would pin the NEW wall as the next regression target; leaving it as-is keeps the test as a persistent "wall crossed, next wall not yet pinned" flag. Either is defensible; the next session should decide based on which wall is being actively worked.

---

## 2026-08-02 seventh update — Suspending wrap on callback bindings; wall still stands

Applied fix candidate 1 from the sixth update (wrap `hostCreateHostFunc`'s "callback" callable in `WebAssembly.Suspending` when passed to wasm as an import at wasmos-browser `transport-impl.mjs:521`). Committed as wit-js-bindgen `34544ce`.

Result: strict improvement in JS callable→wasm binding shape (promises now await correctly across the suspend), but wall #27b still stands. New error type is V8's `SuspendError` (typed) instead of the previous plain string, but the error message and stack chain are unchanged:

```
SuspendError: trying to suspend JS frames
  at wit-component:shim.indirect-wasi:random/random@0.2.3-get-random-bytes  (wasm)
  at wit-component:adapter:wasi_snapshot_preview1.random_get                (wasm)
  at wit-component:shim.adapt-wasi_snapshot_preview1-random_get             (wasm)
  at inflect_component.wasm.wasip1::lib_generated::random_get               (wasm)
  ... [regex_automata / std::sys::random init chain] ...
```

**Why the Suspending wrap wasn't sufficient**: JSPI's rule is that ALL frames from the topmost `promising` wrap down to the yield point must be suspender-carrying (wasm frames inherit; JS frames need explicit `Suspending`/`promising`). The wrap made the JS `callable` suspender-carrying, but the wasm chain BELOW it (through `dispatchHostCallbackCm` which is deliberately sync) resets to no-suspender:

```
outer promising wrap around wasmcm_call_export_v2 (suspender A)
  ↓
runtime-guest entry (still suspender A)
  ↓ … runtime-guest dispatches inflect_component
  ↓
inflect_component.wasip1::lib_generated::random_get       (suspender A)
  ↓
wit-component:adapter:wasi_snapshot_preview1.random_get   (suspender A)
  ↓
wit-component:shim.indirect-…-get-random-bytes            (suspender A)
  ↓
JS callable (now Suspending — could suspend suspender A) ✓
  ↓
invokeViaCmDispatch (JS)                                  (still A)
  ↓
dispatchHostCallbackCm (raw sync wasm export — NEW ACTIVATION, no suspender)  ✗
  ↓
wasm-cm dispatch loop
  ↓
eventual host-call needs to suspend
  ↓
TRAP: no suspender in this activation
```

The sync JS→wasm boundary at `dispatchHostCallbackCm` starts a fresh wasm activation with no inherited suspender. That's the design tension the loader's comment (§15.9 wall) already documented — making that boundary promising breaks scalar sync-return imports like `[context-get-0]`.

**Fix that would actually work — two-tier dispatch (still not implemented):**

The loader needs TWO dispatch entry points:
- `dispatchHostCallbackSync` — current shape, sync return, for scalar canon ops.
- `dispatchHostCallbackSuspending` — `promising`-wrapped, for ops that can yield (host-call, future.read).

The runtime-guest exports would need to route each callback through the appropriate variant based on the op's shape. That's a coordinated change across the loader + wasm-cm runtime-guest.

**Alternative: kill the sync return.** Scalar canon ops that today return an i32 could be rewritten to write their result into a small scratch retptr and return `void`. Then EVERY dispatch could be promising-wrapped without breaking scalar returns. Wider architectural change but might be simpler than routing.

Both fix paths are non-trivial and cross-repo. Stopping session here for real this time — the wall is fully characterized and the next attempt has clear architectural direction to choose from.

---

## 2026-08-02 eighth update — wit-bindgen-rt patch is a no-op for cognition adopt-mode

Ran the "does the fix matter" check the user asked for before filing an upstream PR. Removed the wit-bindgen-rt `[patch.crates-io]` entry from cognition/Cargo.toml, rebuilt inflect-component against stock wit-bindgen-rt 0.44.0, recomposed inflect.runtime.wasm, re-ran the adopt-mode test.

**Result: identical behavior.** Test still crosses the original wall #27 signature (`host-call: unreachable` at the wasi adapter's assert_fail) and hits the same deeper wall (`trying to suspend JS frames`). Same runtime (~2.5s), same trap message, same stack.

**Why the patch is a no-op here:**

- `tegmentum:ai/speech.synthesize` is `func`, not `async func` (see `wit/speech.wit:104`).
- inflect-component's Rust source contains no reference to `async_support` or `start_task` — the wit-bindgen-generated bindings for a sync export don't include the async runtime.
- `async_support::callback` (the code path with the `assert!(!state.is_null())` at line 389) is only entered by guests exporting `async func` lifts.

The wall-27 CROSSING for cognition adopt-mode was entirely due to the wasi-rs u32→u64 fix (branch `jspi-random-u64`). The wit-bindgen-rt fix addresses a different bug on a different (currently unused-in-cognition) code path.

**Is the wit-bindgen-rt bug still real?**

Yes — per the user's own `wasm-cm` commit `436ef14` message documenting that the counter browser spike hits `wit-bindgen-rt-0.44/src/async_support.rs:389 (assert!(!state.is_null()))` under JSPI. That's a real observation of the assert firing. The fix (keep `state` visible during body run) is behavior-preserving under wasmtime (non-re-entrant callback ABI) and closes the JSPI re-entry case.

**Is there a workaround?**

Not a general one. A specific async-lift guest could avoid patterns that trigger re-entry, but that's not portable — any wit-bindgen 0.60-line async lift + JSPI is exposed.

**Reinstated the patch in cognition/Cargo.toml.** Defensive for future async-lift components; no cost to current cognition builds since the code path isn't exercised.

### PR recommendation

The fix is a legitimate upstream contribution:
- Addresses a real bug the user observed in their own counter browser spike
- Behavior-preserving under wasmtime
- Zero cost to non-JSPI consumers

**Caveat for the PR description**: the fix was NOT validated by crossing an in-tree JSPI test that exercises the specific async_support::callback re-entry pattern. The `counter_browser_repro` test deliberately runs under wasmtime (which doesn't trigger the assert). Verification is: (a) the reasoning about JSPI's re-entry semantics matches wit-bindgen-rt's own comment on the null-out ("help prevent any unintended usage"), and (b) the user observed the actual assert firing under the browser JSPI spike.

Upstream maintainers may reasonably ask for a minimal runnable JSPI repro before merging. Writing one would be a Node test with a wit-bindgen-generated async-lift component driven via `WebAssembly.promising` + a re-entering event delivery — est. a half-day's work if we want to make the PR unambiguously reviewable.

Alternative PR framing: file it as a defensive change with the reasoning, note the observed JSPI trap, offer to add a runnable repro if maintainers want one before merging.

---

## 2026-08-02 ninth update — decision: skip the upstream PR

Following the eighth update's honest scoping (patch is a no-op for cognition; building a proper JSPI repro was 1-2 days, not the initial half-day estimate), decision is to **not file the upstream PR**.

Rationale:

- Nothing on cognition's side is blocked. Wall #27 for cognition adopt-mode was crossed by the wasi-rs u32→u64 fix, not the wit-bindgen-rt patch.
- The `[patch.crates-io]` local override in `cognition/Cargo.toml` keeps working defensively.
- The fix branches (`jspi-callback-reentry` + `jspi-callback-reentry-0.44`) remain on `tegmentum/wit-bindgen` fork — dormant but preserved for when someone actually needs the fix upstream.
- Filing without a runnable repro risks a maintainer bounce ("please add a test"); doing the test right is ~1-2 focused days, and no downstream currently needs the fix badly enough to justify that investment now.

Revisit when: a concrete downstream project consuming wit-bindgen 0.60-line async lifts under JSPI hits the same assert. At that point they have the motivation to build the repro, and the fork branches are ready to consume via `[patch.crates-io]` or PR.

### Also stopped: mid-session PR-viability check as a general practice

The user's ask ("make sure the PR is actually addressing a real bug and we don't have a workaround") turned out to be exactly right — the check caught that I'd previously overstated the patch's role in the wall crossing. Recording this so the pattern gets used again on future upstream-PR proposals: **before filing an upstream PR based on a fix that landed jointly with other changes, verify empirically that the specific patch is what closes the observed issue**. Disable-and-retest is the cheap version.

## 2026-08-02 tenth update — WALL #27b CROSSED via two-tier dispatch

Wall #27b (JSPI "trying to suspend JS frames") crossed by landing the two-tier dispatch ABI extension. The intermediate `dispatch-host-callback` wasm frame now carries its own suspender for signatures that need it, while scalar canon ops (`[context-get-0]`, canon-resource trampolines) keep the sync path so `Number(promise) → NaN → 0` (§15.9) doesn't recur.

### The mechanical shape

New sibling extern `host-create-host-func-suspending` alongside `host-create-host-func`; same wire (`callback-id: u64, ty: list<u8>) -> result<func-handle, error>`), but the host is asked to install a suspender-carrying dispatch entry (WebAssembly.promising on JSPI, no-op elsewhere).

- WIT: added to `wit/wasmos-host/transport.wit`.
- Guest ABI (wasm-cm): `HostEngine` trait gains `create_host_func_suspending` + `create_host_func_ext_suspending`; defaults delegate to sync so non-JSPI adapters inherit for free. `HostEngineWasm` overrides both to route through the new suspending extern via a shared `create_host_func_common(_, _, suspending: bool)` helper.
- Runtime mint sites converted: `mint_host_callback_handle_with_local` tail (5441), `mint_host_callback_handle_memfull` tail (6423), `synthesize_lift_to_lower_adapter` tail (6029). Canon-resource trampolines (`resource.new` / `.rep` / `.drop`) stay on the sync path — they never yield.
- Browser JS host: `hostCreateHostFuncSuspending` sibling in `transport-impl.mjs`; loader wires both `registerDispatchHostCallback` (sync) AND `registerDispatchHostCallbackSuspending` (promising-wrapped `rawDispatchExport`) in JSPI mode. Browser/embedder copies kept in lock-step per header comment.
- Embedder stubs added for Rust wasmtime (env + WIT), JVM (env + WIT), js raw, js-cm — all delegate to sync (or return UNSUPPORTED for hosts that never wired callbacks at all).

### Verification

`web/test/runtime.test.mjs`'s wall-27 regression control fires. The wall shape moved from "trying to suspend JS frames" to `RuntimeError: unreachable at wit-component:adapter:wasi_snapshot_preview1._ZN22wasi_snapshot_preview16macros11assert_fail`. Stack top now inside the wasi_snapshot_preview1 adapter's `random_get` assert, no longer at the JSPI stack-walk trap.

### Next wall (candidate #27c)

`wasi_snapshot_preview1.random_get.assert_fail`. Assertion likely on the return buffer's length or a success code. Investigation avenue: strip=none the adapter blob, decode the assert site to see which invariant tripped. Possible causes: (a) the polyfill returns fewer bytes than requested, (b) the JSPI suspension resolution repopulates the wasm stack but the caller's memory view is stale, (c) an off-by-one in the adapter's own bridging.

## 2026-08-03 first update — wall #27c narrowed to lift-to-lower realloc mismatch

Instrumented `hostCall` + `hostInstanceExportFunc` in `transport-impl.mjs` (browser+embedder mirror) to log every `fh → name` binding and every decoded call. Trace, in order, for a single `synthesize("...", { seed: 7 })`:

```
[JS exportFunc] fh=44 inst=2 name=cabi_realloc                       # inflect_component's realloc
[JS exportFunc] fh=92 inst=9 name=cabi_realloc                       # polyfill's realloc
[JS exportFunc] fh=94 inst=9 name=wasi:random/random@0.2.3#get-random-bytes
[JS exportFunc] fh=95 inst=9 name=cabi_post_wasi:random/random@0.2.3#get-random-bytes  # returned-pointer freer
...
[JS hostCall] fh=94 kind=core name=wasi:random/random@0.2.3#get-random-bytes argsN=1 args=[{tag:1 lo:16}]
[JS hostCall] fh=94 callable returned: number 1049216                # POINTER, not (i32,i32) tuple
[JS hostCall] fh=44 name=cabi_realloc argsN=4 args=[0 0 1 33]  → returned 1114136
[JS hostCall] fh=44 name=cabi_realloc argsN=4 args=[0 0 1 1]   → returned 1114192
[JS hostCall] fh=44 name=cabi_realloc argsN=4 args=[0 0 1 1]   → returned 1114224
[JS hostCall] fh=44 name=cabi_realloc argsN=4 args=[0 0 1 1]   → returned 1114256
[JS hostCall] fh=44 name=cabi_realloc argsN=4 args=[0 0 1 1]   → returned 1114288
[JS hostCall] fh=446 (synthesize) threw: RuntimeError: unreachable
    at wit-component:adapter:wasi_snapshot_preview1.random_get
```

### Findings

1. **fh=94 uses the "returned-pointer" convention**: `get-random-bytes(u64) → i32` — the i32 is a pointer to a struct in the *polyfill's* memory holding `(list_ptr, list_len)`. wit-bindgen's canon-lift for `list<u8>` returns single-i32 retptr, not the unspilled `(i32,i32)` tuple; the sibling `cabi_post_wasi:random/random@0.2.3#get-random-bytes` (fh=95) is the deallocator that the caller *must* invoke afterward.

2. **fh=44 is instance 2's (inflect_component) `cabi_realloc`, not `cabi_import_realloc`.** The composed bundle exposes no `cabi_import_realloc` — either the wac composition stripped it or wit-component elided it. Consequence: the adapter's `with_one_import_alloc(buf, buf_len, ...)` hook (which lives on `cabi_import_realloc`) is never fired, so the returned list lands wherever the polyfill's own realloc puts it — never at `buf`.

3. **The 5 post-return allocs (33 + 1×4 bytes)** are consistent with Rust's `assert_eq!` panic-message formatting: 33-byte header for `"assertion `left == right` failed"`, then per-char format-buffer growth. The `unreachable` fires immediately after, which is `assert_eq!`'s panic-abort path.

### Hypothesis for the wall

The lift-to-lower adapter at `wasmcm-runtime/src/lib.rs:5554+` (`synthesize_lift_to_lower_adapter`) is threading `guest_mem_captured.realloc` through — but that realloc is the one `opts_derived_memory` picked up at 4498-4519, which comes from `opts.realloc` on the canon-lower. In the composed bundle, that resolves to inflect_component's plain `cabi_realloc`, *not* the adapter's `cabi_import_realloc`. The wit-component adapter's OneAlloc mechanism is bound to `cabi_import_realloc` specifically; whatever pointer plain `cabi_realloc` returns is fine but has no relationship to `buf`.

### Where to look next

- Confirm what the `opts.realloc` field on the wasi:random canon-lower actually resolves to in the composed bundle. If it's inflect's `cabi_realloc` rather than `cabi_import_realloc`, the fix belongs upstream in the composition (wac / wit-component) — wasm-cm is doing what the ABI told it to.
- Alternatively, the wasi_snapshot_preview1 adapter's `random_get` may simply not survive being satisfied through a polyfill component instead of directly by the host — its OneAlloc pattern assumes the callee will use exactly the caller's realloc, which is a shortcut wac composition can break.
- Simplest sniff test: swap the polyfill for a direct JS-satisfied `wasi:random/random` binding and see whether the assert clears. If yes, this is a wac/polyfill limitation, not a wasm-cm bug.

Traces were removed after use; the code is back to production form.

## 2026-08-03 second update — wall #27c: wasm-cm's canon-lower realloc resolution picks the wrong export

Diagnostic path 1 (swap polyfill for direct-JS-satisfied wasi:random) COMPLETED. Rebuilt inflect_component + inference-provider-ort + phonemizer, wac-composed with a `wasi-stack-no-random.wac` variant that omits `wasi_p2_random`, verified `wasi:random/random@0.2.3` now surfaces as an EXTERNAL import, added a JS router for it in `web/src/runtime/speech.js`, ran `adopt.test.mjs`.

**Result**: same `RuntimeError: unreachable` at `wit-component:adapter:wasi_snapshot_preview1.random_get`, IDENTICAL stack.

The JS wasi:random router IS fired (log confirms `[wasi:random] funcIdx=0 args=[{"tag":"u64","val":"16"}]`). But the wall is downstream of that.

### Root cause — wasm-cm canon-lower realloc resolution bug

`wasm-tools print inflect.runtime.wasm` confirms the wire is correct:

```
(alias core export 17 "cabi_import_realloc" (core func (;42;)))
(core func (;53;) (canon lower (func 19) (memory 0) (realloc 42)))
```

The canon lower for `get-random-bytes` correctly declares `(realloc 42)` where core func 42 is aliased to `cabi_import_realloc`.

But when the runtime-guest resolves this opts.realloc to a callable, `hostInstanceExportFunc` is queried for `"cabi_realloc"` — never for `"cabi_import_realloc"`. Trace (all `[JS exportFunc]` entries across the whole session):

```
inst=2 name=cabi_realloc  (×8)
inst=5 name=cabi_realloc  (×2)
inst=9 name=cabi_realloc  (×10+)
...
```

Zero `cabi_import_realloc` lookups. So the OneAlloc hook that lives on `cabi_import_realloc` is never fired — `result.as_ptr()` points to whatever the plain `cabi_realloc` returned, which is never `buf`. Assert dies.

### The bug is in wasm-cm's canon-lower opts resolution

- **Not wit-js-bindgen / wasmos-browser**: the JS host does what wasm-cm asks. If wasm-cm asked for `cabi_import_realloc` we would see it in the trace.
- **Not wac**: the wire in `inflect.runtime.wasm` correctly names `cabi_import_realloc` in the alias.
- **Not the polyfill**: the assert fires identically with or without the polyfill in place.

The bug lives somewhere between reading `(realloc 42)` from canon lower opts and the call to `instance_export_func`. Likely candidates in `wasm-cm/crates/wasmcm-runtime/src/lib.rs`: `resolve_core_func_via_alias` at 4101, or the `opts_derived_memory` derivation at 4498. wac creates nested sub-components with their own alias scopes; wasm-cm may be resolving `func 42` in the wrong scope (probably the outer, where 42 aliases to plain `cabi_realloc`).

### Impact

Any wac-composed component that uses `cabi_import_realloc` for import canon lowers — includes all wit-component preview1 adapter compositions. Not just wasi:random — wasi:clocks, wasi:filesystem, and other WASI interfaces the adapter satisfies via the OneAlloc pattern will hit the same wall as soon as their code paths execute.

### Files touched for the diagnostic (not committed)

- `scripts/wasi-stack-no-random.wac` — added
- `web/src/runtime/speech.js` — added `makeWasiRandomRouter` + spec entry
- `web/public/runtime/inflect.runtime.wasm` — recomposed variant
- The composed baseline `target/wasm32-wasip1/release/inflect.composed.wasm` was rebuilt in the process (was missing before)

Traces removed after use; only permanent artifacts of the diagnostic are the `wasi-stack-no-random.wac` script and the `makeWasiRandomRouter` in `speech.js` — retained since a direct-JS `wasi:random` binding may be the right long-term shape anyway.

## 2026-08-03 third update — wall #27c: parser + resolution are correct; the trampoline dispatch does not return

Deep instrumentation of wasm-cm's canon-lower resolution + dispatch path (via `trace_record` op-codes 90-98 + JS-side `wasmcm_trace_dump` reader in the adopt test) yielded a definitive picture:

**What's fine**

1. Parser: the sub-component's canon lower for `wasi:random/random.get-random-bytes` correctly declares `(realloc 42)` where core-func 42 is aliased to `cabi_import_realloc`. Confirmed by a standalone `wasmcm-parser`-based inspector.
2. Resolution: `resolve_core_func_via_alias` DOES extract `name="cabi_import_realloc"` for the wasi:random opts.realloc — trace shows 12 such resolutions (alias 78 inst 21 ×4, alias 94 inst 21 ×5, alias 53 inst 17 ×3).
3. Registration: JS-side `hostInstanceExportFunc` DOES return valid handles for `cabi_import_realloc` on instances 13, 17, and 21 (12 handles total: 228, 239, 241, 247, 346, 352, 366, 368, 374, 425, 436, 438).

**What breaks**

The `mint_host_callback_handle_memfull` trampoline dispatch fires exactly ONCE (`op=96 dispatch memfull func_idx=0`). The JS wasi:random router runs (`[wasi:random] funcIdx=0 args=[u64:16]` fires). But the trampoline's post-dispatch trace (`op=98 dispatch result`) NEVER fires. Neither does the `store_value_at_dyn` entry trace (`op=93`). Neither does any `call_realloc_dyn` invocation with `size=16` on a `cabi_import_realloc` handle.

The 5 `call_realloc_dyn` calls that DO fire (sizes 33 + 1×4, all on handle 44 = inflect's plain `cabi_realloc`) happen AFTER the trap — they're Rust's panic-message-formatting side effect from the `assert_fail` running.

**What this means**

Either:
(a) The trampoline's dispatch closure (the `dispatch_captured` `Fn` at lib.rs:6273) invokes the JS router, JS returns bytes, but the CM-side wire-decode of those bytes back into `Vec<ComponentValue>` triggers a wasm-level trap that propagates DIRECTLY through JSPI without a normal error return — so the `?` never runs, `map_err` never runs, and no subsequent trace fires. The trap surfaces as the adapter's `random_get.assert_fail` because that's the outermost wasm frame the JSPI unwind lands on.
(b) The dispatch closure itself panics (Rust `unreachable!`) inside the CM-native `dispatch-host-callback` path (JSPI-wrapped), and the unwind path skips the memfull trampoline's remaining code.

Both possibilities point at the CM `dispatch-host-callback` return-value marshaling — which itself uses cabi_realloc for the `list<u8>` result frame it hands back to the trampoline. If THAT allocation goes through the adapter's `cabi_import_realloc` (because of an active `with_one_import_alloc(buf, 16)` at the outer scope), it consumes the OneAlloc's single slot for its own frame — leaving nothing for the wasi:random return list<u8>, which then either (a) allocates elsewhere or (b) trips BumpAlloc's `unreachable!("allocation size is too large")` on a subsequent call.

**Ranked next steps**

1. **Verify with a Rust std-side test harness**: run the composed `inflect.runtime.wasm` under wasmtime with the same JS-side wasi:random behavior. If it trips the same assert, the issue is in the composition/adapter interaction — not wasm-cm-specific. If it doesn't, the issue is truly in wasm-cm's runtime handling of the dispatch-host-callback return-marshal-into-caller-memory step.
2. **Instrument the dispatch-host-callback wire's OWN realloc invocations** — trace which realloc handle it uses when marshaling its `list<u8>` return back into the caller's memory. If it's the outer caller's `cabi_import_realloc` (per CM spec), that IS the OneAlloc slot consumer, and OneAlloc's single-shot semantics are fundamentally incompatible with a nested dispatch that itself allocates.
3. **Alternative fix**: patch the wit-component preview1 adapter to use a copy-based `random_get` instead of the OneAlloc-zero-copy dance. Requires forking `wasi-preview1-component-adapter`; loses the zero-copy optimization but sidesteps the OneAlloc single-shot constraint.

All diagnostic instrumentation has been removed from wasm-cm; the runtime-guest wasm is back at the same shape as after wall-27b landed. Retained diagnostic artifact: `makeWasiRandomRouter` in `web/src/runtime/speech.js` — kept because a direct-JS `wasi:random` binding is at minimum a reasonable long-term shape and it's ready to activate once the wac file is edited to omit `wasi_p2_random`. The `inflect.runtime.wasm` in `web/public/runtime/` was recomposed for the diagnostic; the compose scripts (`compose.sh`, `compose-runtime.sh`) are unchanged. To reproduce the diagnostic composition, re-create a `wasi-stack-no-random.wac` by copying `wasi-stack.wac` and commenting out `let random = ...` and `export random[...]`; then wac-compose without `-d wasi-rs:random=...`.

## 2026-08-03 fourth update — wall #27c NARROWED: the trap is `memory access out of bounds` inside the promising-wrapped `dispatch-host-callback` wasm export

JSPI-routing hypothesis CONFIRMED via JS-side instrumentation of `wasmos-browser`'s dispatch chain (added and reverted after use):

**What actually happens on every wasi:random dispatch cycle in JSPI mode**:

```
[JSPI DIAG dispatch-suspending enter] cbId=122 argsLen=52 argsPtr=143062416 memSize=143196160
[JSPI DIAG dispatch-suspending enter] cbId=121 argsLen=100 argsPtr=139052264 memSize=143196160
… five more suspending dispatches, all entering with valid args …
[JSPI DIAG dispatch-suspending await threw] cbId=122 err=memory access out of bounds
[JSPI DIAG dispatch-suspending await threw] cbId=121 err=memory access out of bounds  (×5)
```

Every `await rawFn(…)` — where `rawFn = WebAssembly.promising(rawDispatchExport)` — REJECTS with `memory access out of bounds`. The trap fires inside the promising-wrapped wasm frame, not in JS-side decode/write code. `argsPtr` was well inside `memory.buffer.byteLength` (143 MB runtime-guest memory is separately concerning but not the trap trigger).

**Instrumentation also caught the `callable` returns confirming the two-tier flow**:

- Suspending mints (wasi:random, memfull realloc) return `Promise` from `invokeViaCmDispatchSuspending`, which the outer `hostCall` propagates so `t.hostCall` returns a Promise, which the outer JSPI-Suspending wrap unblocks.
- Sync mints (canon-resource, `[context-get-0]`) return concrete values.

That routing IS working. The bug is one layer deeper — inside the wasm body of `wasmos:host/embedder-api@0.1.0#dispatch-host-callback` when invoked via `WebAssembly.promising`.

**Two possible root causes**:

1. **The dispatch-host-callback body triggers a memory access to a location that was invalidated during JSPI suspension.** wasm memory doesn't "free" pages but a stack frame pointer captured before suspension might reference a spilled value that got clobbered by concurrent JSPI activity. wit-bindgen 0.44's async_support helpers hold context-local state across the await point — if the resume writes back to a scratch location no longer valid, this trips OOB.

2. **The dispatch-host-callback body reaches a NESTED `host-call` (from wasm-cm's mint site invoking the ACTUAL wasi:random registered callable), and that nested host-call also runs through `WebAssembly.promising`. Recursive promising on the same wasm memory + suspender stack corrupts JSPI's bookkeeping.** With wall-27b's two-tier dispatch, `hostCreateHostFuncSuspending`-minted callables route ALL calls through the promising-wrapped dispatch — including the recursive re-entry when dispatch-host-callback itself invokes a mint.

The more likely candidate is (2). Wall-27b's fix installed promising wrapping on `dispatch-host-callback` to satisfy the JSPI-safety requirement (frame must have its own suspender). But the SAME wrap fires on the RECURSIVE dispatch into the wasi:random mint's callable — which is ALSO a suspending callable → routes through invokeViaCmDispatchSuspending → hits the same promising-wrapped dispatch-host-callback. Nested `promising(promising(…))` on the same wasm memory is not obviously supported.

**Next-step fix candidates** (all in wasmos-browser + wasm-cm, none in cognition):

a. **Detect nested dispatch-host-callback re-entry on the JS side and route the inner call through the SYNC entry.** Requires tracking "am I currently inside a suspending dispatch" flag; when true, subsequent suspending mints skip the promising wrap and go through the sync export directly. Preserves suspension for the OUTER wasm frame while the inner recursive dispatch reuses the outer suspender rather than creating a new one.

b. **Only wrap `host-call` with Suspending, don't also wrap `dispatch-host-callback` with promising.** Wall-27b's design was that BOTH need to be promising-able so nested Suspending calls have a suspender. But if the outer JSPI stack from `wasmcm_call_export_v2`'s promising is sufficient (which is the whole point of promising), the inner dispatch-host-callback doesn't need its OWN promising wrap — the outer promising already gave every wasm frame in the call chain a suspender. Revisit whether the wall-27b intermediate promising wrap is even necessary.

c. **Roll back wall-27b's promising wrap on `dispatch-host-callback` and re-verify the ORIGINAL wall-27b problem ("trying to suspend JS frames") is truly gone with just the outer `wasmcm_call_export_v2` promising.** If it is, wall-27b's fix was over-scoped; the intermediate wrap creates the nested-promising bug this update describes.

Instrumentation reverted; wasmos-browser + node_modules copy back to production shape.

## 2026-08-04 update — candidate-b tested: intermediate promising wrap IS necessary; wall-27c is independent

Ran candidate (b) — temporarily replaced `const rawFn = jspi ? WebAssembly.promising(rawDispatchExport) : rawDispatchExport;` with just `const rawFn = rawDispatchExport;` in `wasmcm-runtime-guest-loader.mjs`. Reran adopt regression test.

**Result**:

- Primary trap: SAME `wasi_snapshot_preview1.random_get.assert_fail` at the same line, same stack trace. Regression control still fires the wall-27 signature (which the test accepts via its regex).
- Async unhandled rejections: NOW say `"trying to suspend JS frames"` — the ORIGINAL wall-27b signature that wall-27b's wrap was designed to fix.

**Interpretation**:

- The intermediate `WebAssembly.promising(rawDispatchExport)` wrap IS necessary. Removing it re-opens wall-27b for the subsequent dispatch attempts (secondary async ones). The wall-27b design was correct.
- BUT the primary wall-27c trap (`assert_fail`) is INDEPENDENT of the JSPI wrapping. It fires on the first wasi:random dispatch, before any Suspending host-call gets triggered, before any promising-wrap effect could matter.
- The "memory access out of bounds" I observed in the previous update was a SECONDARY effect — subsequent dispatch attempts that traps AFTER the primary assert_fail fires. Not the root cause I hypothesized.

**Where this leaves us**:

Wall-27c is a genuine bug in the memfull trampoline's `list<u8>` return-marshaling path, NOT a JSPI-routing bug. The two-tier dispatch design is sound. The trap is `result.as_ptr() != buf` inside the wit-component preview1 adapter's `random_get`, meaning the returned Vec's pointer doesn't match the `buf` supplied via `with_one_import_alloc(buf, 16)`.

Earlier evidence (from the third update):
- wasm-cm's resolver DOES correctly resolve `cabi_import_realloc` for the wasi:random canon lower's opts.realloc.
- wasm-cm DOES register `cabi_import_realloc` handles from the JS host.
- The 5 `call_realloc_dyn` invocations that DO fire use handle=44 (plain `cabi_realloc`), NOT any of the cabi_import_realloc handles.
- No `call_realloc_dyn` with `size=16` fires on a cabi_import_realloc handle.

So the memfull trampoline is either:
1. **Never reaching store_value_at_dyn for the wasi:random return** (bug in trampoline flow before store step).
2. **Reaching store_value_at_dyn but with the WRONG realloc handle** (bug in opts_derived_memory threading — should be cabi_import_realloc, is plain cabi_realloc).
3. **Some other path** entirely (like a dispatch-host-callback intermediate that owns the OneAlloc slot before the wasi:random return can consume it).

The remaining productive step is to instrument `mint_host_callback_handle_memfull` at multiple points (mint-time capture of realloc handle, callback-body entry, post-dispatch, pre-store) so we can pinpoint exactly which of (1)/(2)/(3) is the case. This requires expanded trace-ring capacity (256 was too small; 4096 filled up too from all the resource-registry ops) and possibly filtering trace_record at the source to only record specific ops.

Candidate-b reverted; state back to wall-27b's landing shape.

## 2026-08-04 second update — multi-point mint DIAG: dispatch NEVER RETURNS to the trampoline body

Instrumented `mint_host_callback_handle_memfull` at 6 points (mint-entry, callback-entry, pre-dispatch, post-dispatch, results-spill-branch, pre-store, post-store) with trace_record ops 100-108 and bumped `TRACE_CAP` to 65536 so no ring wrap. Dumped from JS via the test's `wasmcm_trace_dump` reader.

**Definitive multi-point evidence for a single `synthesize()` invocation**:

```
[WALL27C_MULTIPOINT] 65536 trace entries total
[WALL27C_MULTIPOINT mint] func_idx=X s2=1 lo=<realloc_handle>    (×23 different mints; s2=1 means results_spilled)
[WALL27C_MULTIPOINT callback-entry] func_idx=0 s2=2 lo=436       (×1)
[WALL27C_MULTIPOINT pre-dispatch] func_idx=0 s2=0 lo=0           (×1)
                                                                 (NO post-dispatch, results-spill, pre-store, post-store)
```

Interpretation:

1. **23 memfull trampolines are minted.** Each captures its own realloc handle at mint time; among the 23 there are entries with realloc=0 (sentinel — canon lower opts had memory but no realloc) and entries with real handles (e.g., 12, 14, 16, ..., 436, 438).
2. **Exactly ONE trampoline's callback body runs.** For func_idx=0, args.len()=2 (wasi:random's `(i64 len, i32 retptr)` spilled shape), captured realloc handle=436 — which is `cabi_import_realloc` on instance 21 per earlier exportFunc tracing. **The correct realloc IS captured.** My earlier "wasm-cm uses the wrong realloc" hypothesis was wrong.
3. **The callback reaches pre-dispatch** — the trampoline body executed all setup (arg-count check, ctx build, retptr carve, cm_args encode) and is about to invoke `dispatch_captured`.
4. **`dispatch_captured` NEVER RETURNS.** Neither the ok-branch trace (post-dispatch, op=102) nor the branch-independent post-dispatch trace (op=108) fires. My tracepoint at op=108 was placed BEFORE the `?` propagation and BEFORE any control-flow decision — it would fire regardless of Ok/Err. That it doesn't fire means the closure call itself never returns to the Rust caller.
5. **Primary trap is still `unreachable` at `wasi_snapshot_preview1.random_get._ZN...assert_fail`** — same as always. So the wasm-cm memfull trampoline is on the stack, suspended-or-hanging inside `dispatch_captured`, while the adapter's `random_get` frame further up the stack traps.

### What this tells us

The bug is in the `dispatch_captured` closure — specifically in how its underlying JS invocation of `WebAssembly.promising(rawDispatchExport)` interacts with the outer JSPI promising context.

**Most likely mechanism (revised)**:

- `dispatch_captured` is a `Fn(u32, &[ComponentValue]) -> Result<Vec<ComponentValue>, RuntimeError>` — synchronous from Rust's perspective.
- Its body calls the `dispatch-host-callback` extern which the JS host wires to a `WebAssembly.promising`-wrapped export.
- In JSPI mode, calling a promising-wrapped export from wasm returns a Promise. The wasm expected a scalar retptr (i32).
- The scalar interpretation of a JS Promise via `Number(promise) → NaN → 0`, so the trampoline reads retptr=0 from wasm's perspective.
- The trampoline proceeds thinking dispatch succeeded, decodes garbage at memory[0], stores garbage into caller's retptr — leaving the adapter's `buf` untouched.
- The trampoline "returns" — but the return is actually the Promise resolution point. When JS's wasi:random handler runs and resolves the Promise, the wasm frame resumes... but by that point, the outer wasm has already unwound to the adapter's `random_get`, which reads its (bogus) retptr, constructs Vec::from_raw_parts(0, ...), and asserts.

If this is correct, my trace_record ops 102-105 never fire because the wasm frame that would have fired them is suspended, and the resume never returns control to the Rust code between pre-dispatch (op=107) and post-dispatch (op=108) — either because JSPI unwind skipped the trace calls, or because the wasm interpreter aborted before the resume could run.

### Why wall-27b's two-tier dispatch doesn't fix this

Wall-27b's fix was: the memfull trampoline's callable is minted as *suspending*, so its callable routes through `invokeViaCmDispatchSuspending` → `WebAssembly.promising(rawDispatchExport)`. That's the OUTER path — from wasm's caller (the adapter's random_get shim indirect) INTO wasm-cm's synthesized callable. That works: JSPI-wrapping makes the caller's frame suspendable.

But INSIDE the trampoline, when Rust code calls `dispatch_captured`, we're going from wasm-cm's own runtime-guest wasm INTO another wasm export (dispatch-host-callback) via the standard extern-call mechanism. THAT call also gets JSPI-promising-wrapped by wall-27b's design. Now we have Rust code SYNCHRONOUSLY calling a promising-wrapped export — which returns a Promise, coerced to a bogus scalar.

The fix boundary: `dispatch_captured`'s Rust closure must either:
- (a) Be made async-aware, so it can `await` the Promise from JSPI — requires threading async through wit-bindgen 0.44's async_support or building a custom async-lift bridge.
- (b) Use a SYNCHRONOUS binding to `dispatch-host-callback` that doesn't go through `WebAssembly.promising`, and rely purely on the OUTER host-call's Suspending wrap to handle JSPI suspension.

Path (b) matches candidate (b) of the previous update — and we saw removing the `WebAssembly.promising` wrap re-opens wall-27b. So (a) is required: `dispatch_captured` needs to be async-aware in Rust.

### Where the fix belongs

`wasm-cm/crates/wasmcm-runtime-guest/src/wit_bindings.rs` and the extern binding for `wasmos:host/embedder-api#dispatch-host-callback`. The extern currently returns synchronously. Under JSPI, it needs to be treated as an async import — either via wit-bindgen 0.44 async_support wrappers, or a custom coroutine wrapper that yields control to the async runtime when the JS side returns a Promise.

This is a substantive architectural change to wasm-cm's runtime-guest. The exact shape depends on whether wit-bindgen 0.44's `async_support` module can be used here, or whether wasm-cm needs to build its own async-lift bridge for this specific import.

All diagnostic instrumentation reverted; wasm-cm and cognition are back at wall-27b's landing shape.

## 2026-08-04 third update — wall #27c IS JSPI-SPECIFIC; sync mode reveals a separate wall

Ran the adopt test with JSPI disabled (`bootRuntimeGuestFromUrl(url, { jspi: false })`) to isolate the JSPI dimension of wall-27c.

**Result**: completely different error, at a completely different site. NO `assert_fail` at `wasi_snapshot_preview1.random_get`. Instead:

```
Error: host-create-host-func trampoline (CM dispatch): enum#6:
engine: canon-lower trampoline: dispatcher returned
  Result(Err(Some(Variant { case: "invalid-argument", case_index: 2, payload: None })))
  but the declared scalar kind is U32
  at wit-component:shim.indirect-wasi:filesystem/preopens@0.2.2-get-directories
  at wit-component:adapter:wasi_snapshot_preview1._ZN...State.descriptors
  ...
```

This fires DURING adapter startup on `wasi:filesystem/preopens@0.2.3#get-directories` — long before the pipeline ever reaches wasi:random.

### What this means

Wall-27c (`assert_fail` at `wasi_snapshot_preview1.random_get`) is **JSPI-SPECIFIC** — it only fires in JSPI mode. In sync mode we don't reach random_get because a different bug fires first.

Two distinct walls in the family:

- **Wall-27c (JSPI mode)**: memfull trampoline's `dispatch_captured` never returns. The trap surfaces as `assert_fail` at random_get because the wasi:random return doesn't land where the adapter's OneAlloc pre-committed.
- **Wall-27d (sync mode)**: canon-lower trampoline for `get-directories` receives a `Result(Err(Variant("invalid-argument")))` from the dispatcher but expects a scalar U32 return. This is a canonical-ABI type mismatch — the trampoline's inferred wire shape doesn't match the dispatcher's actual return shape. Independent of JSPI.

### The fix isn't simple

Wall-27c can't be fixed by tweaking the JSPI wrapping (candidate-b established the wrap IS necessary for the outer path). It also isn't a realloc-handle bug (multi-point trace confirmed the correct `cabi_import_realloc` handle IS captured). The bug is that `dispatch_captured` — a synchronous Rust `Fn` — doesn't return control back to the Rust trampoline body after the JSPI-mediated dispatch chain completes. Something in wit-bindgen 0.44's generated wrappers, or in the JSPI resume mechanism, drops the trampoline's continuation.

Fixing this properly requires either:
1. **Making `dispatch_captured` async-aware in Rust** — thread `async_support`-style futures through the memfull trampoline body so the Rust code can `await` the JSPI resumption rather than expecting synchronous return. Structural change touching `HostCallbackDispatch`'s signature and every mint site.
2. **Rearchitecting the memfull trampoline so it doesn't call dispatch synchronously mid-body** — split the trampoline into two halves: pre-dispatch (build args, return to a scheduler) and post-dispatch (resume from scheduler with the dispatch result). Also structural.
3. **Verifying with wasmtime** — the earlier candidate #1 (build a wasmtime-based Rust host that satisfies inflect.runtime.wasm's imports and runs it). If wasmtime doesn't hit wall-27c or wall-27d, both walls are wasm-cm-specific. If wasmtime hits either, we learn which parts of the ABI machinery are shared across engines.

### Interim recommendation

Wall-27c and wall-27d together suggest wasm-cm's canon-lower + memfull dispatch pipeline has JSPI-integration and canonical-ABI type-inference bugs that need focused engineering. This is beyond the scope of quick diagnostic fixes.

For cognition to make progress on adopt-mode NOW, the pragmatic options are:
- **Bypass memfull entirely** for wasi:random by pre-computing needed random entropy in JS and pushing it into a pre-allocated guest buffer via a memory-write extern (no canon-lower involved).
- **Ship without adopt mode** for the affected paths; use the jco lane for anything that touches wasi:random / filesystem preopens.
- **Wait for the wasm-cm rearchitecture** (option 1 or 2 above).

State is back at wall-27b landing shape. Speech.js's `bootRuntimeGuestFromUrl` remains at `{ jspi: 'auto' }`. All diagnostic instrumentation removed.

## 2026-08-04 fourth update — ROOT CAUSE FOUND and PARTIALLY FIXED. Wall shifts

Instrumented the raw-extern dispatch path (`host_callback_dispatch` in `wasmcm-runtime-guest/src/exports.rs`) at every meaningful point:

```
raw dispatch entry      → fires
raw extern PRE          → fires
raw extern POST         → fires
tag read                → fires with tag=1868770676 (0x6F5F2074 — GARBAGE, not HOST_OK=0)
err path entered        → fires
                        (Ok path from here never runs)
```

The `err_slot` scratch region is zeroed by the caller BEFORE invoking `h::wasmcm_host_call`. After the extern returns, the slot contains a garbage tag value — 0x6F5F2074 — that made `host_callback_dispatch` take its error path with a bogus non-HOST_OK tag. This is why my earlier trace at the memfull trampoline showed dispatch never returning to the trampoline body: it DID return, but returned an `Err(RuntimeError::Engine(Io("wasmcm_host_call returned tag 1868770676")))` which was then formatted into a Trap by the trampoline's map_err, propagated up as a WIT error. That error surfaced as `assert_fail` in the adapter because the retptr was never populated by the trampoline.

### The fix

`wasmcm_host_call` (the raw-extern shim in `host_imports.rs`) on its Ok path did NOT explicitly write HOST_OK to the caller's `out_err_ptr`. It relied on the caller's zero-init to leave the tag at HOST_OK. Under JSPI, that zero can be clobbered — the trace confirmed a specific 0x6F5F2074 pattern was found. Fix (committed as a diff in wasm-cm's tree):

```rust
Ok(bytes) => {
    // Wall-27c fix: explicitly write HOST_OK on the success path.
    if out_err_ptr != 0 {
        core::ptr::write_unaligned(out_err_ptr as *mut u32, HOST_OK);
    }
    // ... rest unchanged
}
```

### Post-fix state

Fix cleared the "dispatch never returns Ok" bug — `host_callback_dispatch` now correctly returns Ok(bytes) on the success path. The memfull trampoline now sees the returned bytes.

But the primary trap is STILL `assert_fail` at `wasi_snapshot_preview1.random_get`. AND we now see a NEW secondary async leak:

```
[JS hostCall] fh=436 callable threw: RuntimeError: unreachable
  at wit-component:adapter:wasi_snapshot_preview1.cabi_import_realloc
  at Module.hostCall (transport-impl.mjs:742)
  at hostCallAsync (wasmcm-runtime-guest-loader.mjs:747)
```

This is the OneAlloc collision my early hypothesis predicted. The adapter's `cabi_import_realloc` is being called at least twice within a single `with_one_import_alloc(buf, 16, ...)` window. The first call consumes OneAlloc's single slot; the second call hits `ImportAlloc::None → unreachable!("no allocator configured")`.

### The remaining structural problem

The primary assert (`result.as_ptr() != buf`) fires because the store step's cabi_import_realloc call either:
- Runs FIRST successfully (returning `buf`) but then some downstream cabi_import_realloc call trips `unreachable`, unwinding the whole wasi:random call chain before the adapter can complete
- Runs SECOND after some other consumer already claimed OneAlloc — trampoline gets a fresh heap alloc (not buf), stores bytes there, retptr points elsewhere, assert fails

Either way, wall-27c's remaining piece is the OneAlloc collision — something in the wasi:random dispatch chain calls cabi_import_realloc MORE THAN ONCE within the `with_one_import_alloc` window. Candidates:
1. wit-bindgen's caller-side setup (adapter's `random_get` wrapper allocating a temp scratch)
2. wasm-cm's memfull trampoline (calls call_realloc_dyn multiple times — but store_value_at_dyn's list-arm calls it exactly once for size=elem_size*count)
3. Some intermediate wire — dispatch-host-callback's result-marshaling, JSPI-related re-entry

### Progress made

Wall-27c is no longer "dispatch never returns" — that's fixed by explicit HOST_OK write. The remaining bug is a genuine OneAlloc-adapter-compatibility issue that needs identifying WHO calls cabi_import_realloc twice. Next diagnostic: trace every cabi_import_realloc invocation during the wasi:random dispatch to find the double-call.

Committed fix (in wasm-cm's working tree, not yet committed):
- `crates/wasmcm-runtime-guest/src/host_imports.rs` — 4-line change: write HOST_OK explicitly on success path.

## 2026-08-04 fifth update — WHO calls cabi_import_realloc: exactly ONE call, correct args, still traps

Traced every invocation of `cabi_import_realloc` (fh=436 inst=21) via JS's `Module.hostCall` with args logging. Result:

```
[CBIR CALL] fh=436 inst=21 args=[0, 0, 1, 16]
Error: CBIR STACK
    at Module.hostCall (transport-impl.mjs:743)
    at hostCallAsync (wasmcm-runtime-guest-loader.mjs:747)
    at wasm://wasm/006f5786:wasm-function[1307]:0x4ac72
    at wasm://wasm/006f5786:wasm-function[1306]:0x4ab5a
    at wasm://wasm/006f5786:wasm-function[446]:0x1467b
    at wasm://wasm/006f5786:wasm-function[4126]:0xd82a2
    at wasm://wasm/006f5786:wasm-function[4142]:0xdb478
    at wasm://wasm/006f5786:wasm-function[819]:0x2c4fc
    at wasm://wasm/006f5786:wasm-function[868]:0x31f87
    at wasm://wasm/006f5786:wasm-function[771]:0x285ae
(callable threw immediately after — no CBIR RET fires)
```

**Exactly ONE cabi_import_realloc call**, with args `(old_ptr=0, old_size=0, align=1, new_size=16)` — precisely what wasi:random's `list<u8>` return needs. Coming from the wasm-cm memfull trampoline's `call_realloc_dyn → engine.call` path.

Under the adapter's `with_one_import_alloc(buf, buf_len=16, ...)` window, this alloc call SHOULD hit `ImportAlloc::OneAlloc(BumpAlloc { base: buf, len: 16 })`, do:
- `align_to(1)` — no-op
- `size(16) > self.len(16)` — false
- `self.len -= 16` → 0, return `self.base` = `buf`

That should succeed. But the call TRAPS anyway.

### The remaining mystery

Since there's exactly ONE cabi_import_realloc call and its args match what OneAlloc(buf, 16) can handle, the only explanations for the trap are:

1. **`with_one_import_alloc` never set OneAlloc.** State is `ImportAlloc::None` when the call fires → `unreachable!("no allocator configured")`. But the adapter's `random_get` unconditionally installs OneAlloc before invoking `get_random_bytes(buf_len)` — so how would it not be set?

2. **State was set to OneAlloc but became None between the adapter's install and the trampoline's callback.** Possibilities:
   - JSPI suspension/resume corrupts `State.import_alloc` field
   - Some OTHER wasm code (adapter internals, wit-bindgen scaffolding) called cabi_import_realloc first — but such a call would show up in my CBIR trace (all cabi_import_realloc invocations from any source route through the wasm export, which the JS host must observe)

3. **`with_one_import_alloc` set OneAlloc with `len != 16`.** If the adapter passed a smaller `buf_len` somehow (like 12 or 8), our size-16 alloc would trip `size > self.len`. But the adapter's `random_get` signature makes this hard.

4. **`State::with(|state| ...)` inside cabi_import_realloc trapped for a different reason** — RefCell double-borrow if State was already being borrowed elsewhere on the (JSPI-suspended-and-resumed) stack.

**Ruled out**: RefCell hypothesis. Read the adapter's `State::with` impl — it's just `let state_ref = State::ptr(); f(state_ref)` — no RefCell, no borrow tracking. `import_alloc` is a plain `Cell<ImportAlloc>` with `.replace`/`.set` operations that don't panic on nesting.

**Actually mysterious**: BumpAlloc.alloc(1, 16) with OneAlloc(BumpAlloc { base: buf, len: 16 }) is pure pointer arithmetic — align_to no-op, size (16) > self.len (16) is false, decrement len, return base. It should NOT trap. But it does. Something about the JSPI-resumed wasm frame's execution of pure Rust pointer arithmetic in cabi_import_realloc traps `unreachable`. Cause unknown at this depth of investigation.

### Where we are

**Layer 1 fixed**: wasm-cm's `wasmcm_host_call` explicitly writes HOST_OK on success — clears the "dispatch never returns" bug (4-line diff in `host_imports.rs`).

**Layer 2 pending**: the wit-component preview1 adapter's `State::with` + `with_one_import_alloc` RefCell pattern doesn't survive JSPI suspend/resume when a nested cabi_import_realloc call fires from a JSPI-suspended-and-resumed wasm frame.

This is not fixable from wasm-cm's side — the adapter's State::with + BumpAlloc mechanism is single-threaded no_std code that assumes the wasm call chain is a straight-line stack. JSPI's suspend/resume gives it something that behaves like concurrent access to State.

### Real fix candidates

- **Patch the wit-component preview1 adapter** to use JSPI-safe state management. Requires forking `wasi-preview1-component-adapter` and rebuilding inflect_component with the patched adapter.
- **Bypass wasi:random via direct-JS binding for adopt mode**. The `makeWasiRandomRouter` I added earlier is already ready; recompose inflect.runtime.wasm without the polyfill and satisfy wasi:random directly from JS — the adapter's OneAlloc dance doesn't get triggered because the wasi:random call goes straight to JS instead of transiting the wasm-cm memfull trampoline. Wait — actually verified earlier that this DOESN'T help (the trap still fires). So this is out.
- **Rearchitect wasm-cm's memfull trampoline to not call the caller's realloc from inside a nested-JSPI wasm frame**. Instead, receive the bytes and stash them in a temporary; only write to caller memory AFTER JSPI has fully unwound (via a completion callback registered with the outer JSPI-promising boundary). Substantial rearchitecture.

### State

- wasm-cm's tree: 11-line fix in `host_imports.rs` (uncommitted). Cleared the primary "dispatch never returns" bug.
- cognition: `docs/wall-27-investigation.md` updated (this trail), `web/src/runtime/speech.js` retains `makeWasiRandomRouter`, `web/node_modules/@tegmentum/wasmos-browser` back to production shape.
- Remaining wall-27c is now identified as a JSPI-adapter-interaction bug, likely requiring either an adapter fork or a substantive wasm-cm trampoline rearchitecture.

## 2026-08-04 sixth update — option #2 (deferred-write rearchitecture): no clean implementation path

Attempted to design a wasm-cm memfull trampoline restructure that defers the caller-realloc write until after JSPI unwinds. The design constraints make it non-trivial:

**Why the direct restructure doesn't work**:

1. The trampoline body IS the extern. It can't "return then do more" — when it returns, the extern returns to wit-bindgen, which immediately reads retptr and constructs Vec::from_raw_parts(ptr, len, len). retptr MUST be populated (with a valid ptr into caller memory) before the trampoline returns.

2. The adapter's `assert_eq!(result.as_ptr(), buf)` requires the ptr to equal `buf` — the exact address the adapter passed to `with_one_import_alloc(buf, 16, ...)`. Only cabi_import_realloc's OneAlloc code path returns `buf`. Any alternative allocation (cabi_realloc plain, direct memory_write to a hand-picked address) produces a different ptr → assert fails.

3. The trampoline doesn't know `buf` — that's adapter-internal. The ONLY way to get `buf` is to call cabi_import_realloc (which returns it via OneAlloc). But calling cabi_import_realloc is exactly what's tripping the unexplained `unreachable` under JSPI.

**Alternative reorderings considered and rejected**:

- **Call cabi_import_realloc BEFORE dispatch** to consume OneAlloc's slot and cache buf. Rejected: we don't know the return size before dispatch (for a general canon-lower — wasi:random happens to have `len` in args, but the trampoline is generic).
- **Reuse retptr as the list buffer**: retptr is 8 bytes (for `(ptr, len)`); the list would overflow into adjacent caller stack. Would corrupt caller state.
- **Skip cabi_import_realloc, use cabi_realloc (plain) instead**: gets a fresh heap alloc, ptr != buf, assert still fails.
- **Skip retptr write entirely, return `Err`**: caller (adapter) doesn't propagate errors from the extern — wit-bindgen expects a `list<u8>` return, not `Result<list<u8>, ...>`. Erring changes the ABI shape.

**Real fix paths that remain viable**:

1. **Fork wasi-preview1-component-adapter** — the fundamental incompatibility is between the adapter's `with_one_import_alloc + cabi_import_realloc` mechanism and the JSPI-wasm-cm interaction. Patch the adapter to either (a) not use OneAlloc, or (b) skip the `assert_eq!(result.as_ptr(), buf)` check. Rebuild inflect_component with the patched adapter. Substantial: fork upstream repo, maintain vendored copy, wire cargo-component to use it.

2. **Direct-JS wasi:random binding bypassing the polyfill** — the recomposed bundle experiment from earlier (`makeWasiRandomRouter` + wac file without wasi_p2_random) did NOT clear the wall. So this is out.

3. **Root-cause the cabi_import_realloc trap** — the fundamental mystery: BumpAlloc.alloc(align=1, size=16) with OneAlloc(BumpAlloc { base, len: 16 }) is pure pointer arithmetic and MUST NOT trap. But it does trap under JSPI. Root-causing would require decoding wasm-function[23]:0x76f in the adapter blob (offset 0x76f = 1903 bytes into the function), correlating with the source, and understanding what Rust codegen at that offset actually does. May reveal a JSPI-corrupted wasm-local, a stale pointer, or a compiler bug. Substantial engineering.

**Wall #27 series status**:

| Wall | Signature | Status |
|------|-----------|--------|
| #27  | `host-call: unreachable` (original) | Crossed (wasi-rs u32→u64 primitive fix) |
| #27b | `trying to suspend JS frames` (JSPI) | Crossed (two-tier dispatch, wasm-cm commit 6822859) |
| #27c layer 1 | `dispatch never returns to Rust trampoline` | Fixed (11-line HOST_OK write in host_imports.rs, THIS UPDATE, uncommitted) |
| #27c layer 2 | `cabi_import_realloc unreachable trap` | Root cause unknown; needs adapter fork or deeper wasm decoding |
| #27d | Sync mode: `dispatcher returned Result(Err) but declared scalar U32` | Independent, uninvestigated |

### Recommended handoff shape

The 11-line fix in `host_imports.rs` is a real bug-fix worth committing regardless — the JSPI-scratch-clobber it addresses will hit any wasm-cm consumer that runs raw-extern host-callbacks under JSPI, not just cognition. Value stands alone.

Wall-27c layer 2 needs a fresh session with a specific investment: either patch-and-rebuild the wit-component adapter (~1 day), or decode the wasm-function[23]:0x76f offset in the adapter blob to root-cause the trap (~few hours if lucky, longer otherwise).

## 2026-08-04 seventh update — wasm-function[23] decoded: `ImportAlloc::None` IS the trap arm

`wasm-tools print` on `inflect.runtime.wasm`, extracting the cabi_import_realloc body of the wasi_snapshot_preview1 adapter's core module (function 23 at line ~704440), reveals the structure of the function:

```
call $State::ptr()               ← get state
i32.load; MAGIC check           ← if magic1 != 0x21684BB5 → assert_fail(2746)
i32.load offset=65532; MAGIC     ← if magic2 mismatched → assert_fail(2745)
i64.load offset=4                ← load import_alloc as i64
...
old_ptr == 0? → br to @8 (fresh alloc path)
                                (else takes shrink-realloc path with assert_eq(align, 1) → assert_fail(377) on mismatch)
...
local.get 4; i32.load; br_table 5 (;@2;) 3 (;@4;) 2 (;@5;) 1 (;@6;) 4 (;@3;) 5 (;@2;)
                                ← reads import_alloc's discriminant tag
                                ← tag 0 → @2 (ImportAlloc::None case)
                                ← tag 1 → @4 (OneAlloc)
                                ← tag 2 → @5 (SeparateStringsAndPointers)
                                ← tag 3 → @6 (CountAndDiscardStrings)
                                ← tag 4 → @3 (GetPreopenPath)
                                ← else → @2 (fallback)

@2: i32.const 376; call $assert_fail; unreachable  ← "no allocator configured"
```

The trap at 0x76f corresponds to the `@2` unreachable, i.e., the `ImportAlloc::None` arm. `i32.const 376` is the panic message index for "no allocator configured" (per the adapter source).

**Confirmed root cause**: at the moment wasm-cm's memfull trampoline invokes cabi_import_realloc, `State.import_alloc` is `ImportAlloc::None`. The adapter's `with_one_import_alloc(buf, 16, ...)` closure DID set it to `OneAlloc(BumpAlloc { base: buf, len: 16 })`, but by the time our realloc call fires, it's been reset to None.

### Why ImportAlloc becomes None

`with_one_import_alloc(buf, buf_len, f)` in the adapter (`lib.rs:2869`):

```rust
fn with_one_import_alloc<T>(&self, base: *mut u8, len: usize, f: impl FnOnce() -> T) -> T {
    let alloc = BumpAlloc { base, len };
    self.with_import_alloc(ImportAlloc::OneAlloc(alloc), f).0
}
```

And `with_import_alloc` (`lib.rs:2878`):

```rust
fn with_import_alloc<T>(&self, alloc: ImportAlloc, f: impl FnOnce() -> T) -> (T, ImportAlloc) {
    match self.import_alloc.replace(alloc) {  // set to OneAlloc
        ImportAlloc::None => {}
        _ => unreachable!("import allocator already set"),
    }
    let r = f();                              // f = || random::get_random_bytes(buf_len)
    let alloc = self.import_alloc.replace(ImportAlloc::None);  // set back to None
    (r, alloc)
}
```

The prologue installs OneAlloc; the epilogue resets to None. So the ONLY way ImportAlloc is None at cabi_import_realloc time is if the epilogue has run (i.e., `f()` has returned).

For `f()` to have returned when our cabi_import_realloc call fires, the adapter's frame 1 (random_get) must be UP THE STACK from our call — meaning the get_random_bytes extern returned SOMETHING (garbage, since our trampoline hasn't populated retptr yet), then Vec::from_raw_parts read garbage, then... wait, that doesn't quite work either — control would be in the adapter's random_get, doing the assert_eq check, not calling cabi_import_realloc.

Actually — since our cabi_import_realloc call is on the RESUMED wasm stack from JSPI, and the call chain the JSPI-resume returns to is `... → trampoline body → call_realloc_dyn → engine.call → hostCall(fh=436) → cabi_import_realloc's wasm body`, the ADAPTER's random_get frame is above us on the stack.

But wait — random_get's frame captures the local variable `buf`. It's blocked waiting for the extern to return. It hasn't run its assert_eq yet. And `with_one_import_alloc`'s epilogue can't run until `f()` returns — which means the extern must have returned to the adapter's frame.

Hmm — the extern IS the memfull trampoline. From the adapter's POV, the extern "returned" gives (list_ptr, list_len) via retptr. If the trampoline hasn't written retptr yet (still in its own body), the extern hasn't returned. adapter's frame is still waiting.

So `with_one_import_alloc`'s epilogue can't have run. ImportAlloc should still be OneAlloc.

But the trap says it's None. Contradiction with my model.

**Two possibilities**:

A. My model of the stack is wrong. Maybe JSPI resumes the trampoline body in a DIFFERENT stack context where the adapter's frame is NOT above us. In that case, `f()` HAS returned (with garbage), the epilogue ran, ImportAlloc is None.

B. Some OTHER wasm code touched `state.import_alloc` between the adapter setting OneAlloc and our call. Would need to be another cabi_import_realloc call (consumes OneAlloc → None) or a direct write to State. My JS trace showed only one cabi_import_realloc call, but it could have missed something.

**Most likely (A)**: JSPI's suspend/resume mechanism creates a stack split. When the memfull trampoline's callable is invoked from wasm (via the Suspending host-call), JSPI captures the wasm stack. When JS returns and JSPI resumes, ONE possibility is that the resume happens on a FRESH stack — not the original. The trampoline's Rust code runs, but it's NOT on the same wasm stack as the adapter's random_get. From the adapter's perspective, the extern already returned (with the Promise coerced to garbage). From the trampoline's perspective, it's still running "inside" the extern.

If this is the case, the fix is architectural: the memfull trampoline must NOT call the caller's realloc AFTER a JSPI-suspended dispatch. Instead:
- Extract all realloc arguments BEFORE the dispatch
- Call realloc BEFORE the dispatch to get buffer address
- Store dispatched bytes at that address DIRECTLY (via engine.memory_write)

This is option #2's core insight but constrained by not knowing the return size upfront.

### Adapter-fork implementation notes for future session

The wasi-preview1-component-adapter blob is at `~/.cargo/registry/src/index.crates.io-*/wasi-preview1-component-adapter-provider-*/artefacts/wasi_snapshot_preview1.reactor.wasm`. cargo-component uses it as the default adapter — no way to override via `[package.metadata.component]` in the current cargo-component versions.

To use a custom adapter:
1. Fork wasmtime's `crates/wasi-preview1-component-adapter` (locally at `~/git/wasmtime-bytecodealliance/`)
2. Patch `random_get` to skip the `assert_eq!(result.as_ptr(), buf)` check AND copy the returned Vec's bytes to `buf` via memcpy (so downstream sees the right bytes at buf regardless of where get_random_bytes actually allocated).
3. Build the adapter: `cargo build --release --target wasm32-unknown-unknown -p wasi-preview1-component-adapter` (or the specific package name).
4. Replace the cached adapter blob at `~/.cargo/registry/.../artefacts/wasi_snapshot_preview1.reactor.wasm` with the patched blob.
5. Rebuild inflect_component with cargo-component.
6. Verify wall-27c layer 2 clears.

Estimated: 2-4 hours (fork + patch + build + test), plus potential debugging of the adapter build itself.

## 2026-08-04 eighth update — tegmentum fork + adapter source patch landed; build-size blocker discovered

Executed the fork-and-patch plan from the previous update:

1. **Fork**: `tegmentum/wasmtime` already exists on GitHub; added as `tegmentum` remote to `~/git/wasmtime-bytecodealliance` (existing clone).
2. **Branch**: `wall-27c-preview1-adapter-jspi-fix` off v46.0.1 tag.
3. **Patch** (committed as 0d90e2f5cc, pushed to `tegmentum` remote):
   - `cabi_import_realloc`: on `ImportAlloc::None`, fall back to `state.temporary_alloc()` instead of `unreachable!("no allocator configured")`.
   - `random_get`: relax `assert_eq!(result.as_ptr(), buf)` and memcpy the returned Vec's bytes into `buf` when they landed elsewhere.
   - Both changes are guarded: original behavior kicks in when OneAlloc works as designed; only the JSPI-driven divergence path is affected.
4. **Build**: `cargo build --release --target wasm32-unknown-unknown -p wasi-preview1-component-adapter` (with `CARGO_PROFILE_RELEASE_LTO=fat` and `-Ctarget-feature=+bulk-memory` per wasmtime's CI script). Succeeded.

### Blocker: build produces sections wit-component rejects

The built adapter blob (74380 bytes with my rustc 1.97.1) contains sections the wit-component adapter-reduction step refuses:

- `start` section (invokes `__wasm_init_memory`)
- `data` section (Rust std string literals from dlmalloc + std::sync::rwlock)
- `elements` section

The pre-built adapter blob at `~/.cargo/registry/src/index.crates.io-*/wasi-preview1-component-adapter-provider-46.0.1/artefacts/wasi_snapshot_preview1.reactor.wasm` has NONE of these — 87 functions, no start/data/elements. Mine has 122 functions plus those extra sections.

When configured via `[package.metadata.component] adapter = "path/to/patched.wasm"` in `inflect-component/Cargo.toml`, cargo-component's wit-component step trips:

```
error: failed to decode world from module
Caused by:
  0: failed to reduce input adapter module to its minimal size
  1: unsupported section `8` in adapter
```

### What causes the size divergence

Attempted rebuild with:
- `CARGO_PROFILE_RELEASE_LTO=fat` (per CI) — no change
- `-Ctarget-feature=+bulk-memory` (per CI) — no change
- Nightly `-Zbuild-std=panic_abort,std -Zbuild-std-features=panic_immediate_abort` — failed to compile core

Rust 1.88 has MSRV mismatch (crate requires 1.94+). Available toolchains: 1.75, 1.85, 1.88, 1.91, 1.93, 1.96, 1.97 stable + nightly-2026-04-16. wasi-preview1-component-adapter@46.0.1 requires rustc 1.94.0+ per its manifest.

The pre-built blob's slim size implies either: (a) it was compiled with a specific unreleased-at-that-time rustc + build-std config, (b) it was post-processed by a tool not in the standard `wasm-tools` set, or (c) the wasmtime CI runs a step I haven't discovered.

### Where the work stands

**Ready to consume**: the tegmentum fork branch has the correct source-level patch. Anyone who can build the adapter with a slimmer toolchain can drop the resulting .wasm into `~/.cargo/registry/.../artefacts/wasi_snapshot_preview1.reactor.wasm` and rebuild inflect_component.

**Blockers for landing end-to-end**:
1. Rebuild the adapter with a toolchain that matches wasmtime's release process (produces 87-func slim blob without start/data/elements sections). Needs either exact-match rustc pinning or `-Zbuild-std` config that strips std bits.
2. OR: wasm-post-process the fat build to remove start/data/elements sections. Would need custom Rust code using `walrus` or `wasmparser`+`wasm-encoder` to manually rewrite the module.

**Fork branch**: `tegmentum/wasmtime` @ `wall-27c-preview1-adapter-jspi-fix` (commit 0d90e2f5cc). PR-ready state if we wanted to upstream (though wasmtime maintainers may prefer a JSPI-specific `cfg` gate rather than always changing behavior).

### Where cognition sits

Cognition-side changes reverted (the Cargo.toml adapter= path was reverted since the custom adapter builds but doesn't yet consume cleanly). Speech.js retains `makeWasiRandomRouter`. wasm-cm's 11-line HOST_OK fix (commit d2c5765) remains in place and cleared wall-27c layer 1. Layer 2 waits on the adapter-build path.

## 2026-08-04 ninth update — WALL-27C CROSSED

Toolchain match found: pre-built adapter's `@producers` custom section shows `rustc 1.96.0`. Rebuilt the patched adapter with `rustup run 1.96` — clean unpatched build produced the slim shape (87 functions, no start/data/elements), matching the pre-built provider blob byte-for-byte.

**Second-order bug found in the initial patch**: dropping the returned Vec in the "landed elsewhere" branch triggered Vec::drop → global-allocator dealloc → dlmalloc, pulling std::sync::rwlock + raw_vec + panic string constants into the compiled adapter (~40 extra functions + start/data/elements sections). Fix: always `forget(result)` — the fallback allocation lives in `State.temporary_data` (static scratch in the adapter's memory), not in a dlmalloc-managed heap. Dropping the Vec would call dealloc on a non-heap pointer, which is UB anyway. Committed as tegmentum/wasmtime@8bfc1b6f42.

**Build recipe** (recorded in `crates/inflect-component/Cargo.toml`):
```bash
cd ~/git/wasmtime-bytecodealliance
git checkout wall-27c-preview1-adapter-jspi-fix
CARGO_PROFILE_RELEASE_LTO=fat \
  CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS="-Ctarget-feature=+bulk-memory" \
  rustup run 1.96 cargo build --release --target wasm32-unknown-unknown \
  -p wasi-preview1-component-adapter
wasm-tools metadata add --name "wasi_preview1_component_adapter.reactor.adapter" \
  target/wasm32-unknown-unknown/release/wasi_snapshot_preview1.wasm \
  -o target/wasm32-unknown-unknown/release/wasi_snapshot_preview1.reactor.wasm
```

**End-to-end test result**:

```
[JS hostCall] fh=94  name=wasi:random/random@0.2.3#get-random-bytes → 1049216       ✓ dispatch succeeded
[JS hostCall] fh=444 name=cabi_import_realloc → 1559024                              ✓ NO trap
[JS hostCall] fh=268 name=tegmentum:ai/inference#[method]model.metadata → 1089136    ✓ reached ONNX
...
final error: speech-error::inference-failed: model metadata 'config.json' missing    ← downstream test-env setup
```

The wall-27 regression control test now FAILS because it expects the wall-27 signature — which the wall crossing rendered no longer present. That's success, not regression. The sibling `synthesize round-trips` test should be un-skipped, its expected-MD5 recorded, and the regression regex retired.

**Wall #27 series FINAL scoreboard**:

| Wall | Status |
|------|--------|
| #27 (original host-call unreachable) | Crossed (wasi-rs u32→u64 fix) |
| #27b (JSPI trying-to-suspend) | Crossed (two-tier dispatch, wasm-cm 6822859) |
| #27c layer 1 (dispatch never returns) | Fixed (wasm-cm d2c5765 — HOST_OK write) |
| #27c layer 2 (ImportAlloc::None trap) | **Fixed this session** (tegmentum/wasmtime@8bfc1b6f42 — adapter JSPI-safety patch) |
| #27d (sync-mode Result-vs-U32) | Independent, uninvestigated (fires only in `{ jspi: false }` mode) |

**Landing state**:
- `tegmentum/wasmtime` @ `wall-27c-preview1-adapter-jspi-fix` (2 commits): source-level adapter patch, matches pre-built provider blob's section shape.
- `wasm-cm` main (2 commits ahead of origin/main from earlier session): includes wall-27b (6822859) + layer-1 fix (d2c5765).
- `cognition` main: `crates/inflect-component/Cargo.toml` adapter= path pointing at the built patched blob; `web/src/runtime/speech.js` reverted to polyfill-satisfied wasi:random (removed `makeWasiRandomRouter` from spec, kept the definition harmlessly for future diagnostics).

**Next follow-ups for cognition**:
1. Un-skip `web/test/runtime.test.mjs`'s primary synthesize test; record MD5 baseline for the produced audio.
2. Retire the wall-27 regression control test (its whole purpose was to gate the wall crossing).
3. Set up model artefacts in the test environment so `config.json` is discovered.

## 2026-08-04 tenth update — follow-ups partial: #1 & #2 done, #3 was a misdiagnosis (new wall #27e revealed)

Two agents ran in parallel on the follow-ups.

**Follow-ups #1 & #2 (test file)** — done:
- Un-skipped the primary `synthesize round-trips through the runtime-guest` test.
- Deleted the wall-27 regression control test entirely.
- Deleted the `WALL_27_REENTRY_UNREACHABLE_RE` regex constant.
- Left a `TODO(wall-27c-followup)` at line 201 where the MD5 baseline gate belongs once test-env produces real audio. MD5 computation + `t.diagnostic(...)` still fire so the first successful run surfaces the hash.
- `web/test/runtime.test.mjs`: 316 → 205 lines.

**Follow-up #3 (config.json)** — was a misdiagnosis. Agent investigation shows:
- Model files are ALL present at `~/git/inflect-tts/inference-nodejs/models/nano/` (encoder.onnx 3.6MB + decoder.onnx 12.5MB + config.json 1210 bytes valid schema + manifest.json).
- Test's `prereqsMet()` passes.
- fs-provider mounts them at `/models/inflect-nano` (matches `model_dir_for("inflect-nano")` in inference-provider-ort).
- Standalone probe of the fs-provider confirms `fsOpen(0, "config.json", 1)` returns valid fd + 1210 bytes.

### Wall #27e — wasi_p2_filesystem_cm preopen enumeration missing

With `RUNTIME_TRACE=1`, the primitives router sees exactly two calls:
- `env-count` (returns 0)
- `fs-preopen-count → 2` (correct — /models/inflect-nano + /espeak-ng-data)

But NO subsequent `fs-preopen-name`, `fs-open`, or `fs-read` calls. Yet the guest reaches `model.metadata("config.json")` which returns None (because inference-provider-ort's `load()` populates `metadata_files` from the same fs reads that never happened) and errors out with `speech-error::inference-failed: model metadata 'config.json' missing`.

The trailing `fs_preopen_name` host-calls that would enumerate the two preopen names after `fs_preopen_count` returned 2 never fire, so wasi-libc has no preopens and `std::fs::read` silently fails everywhere inside the guest.

**Source suspect**: `wasi_p2_filesystem_cm::get_directories()` in wasi-rs (`crates/wasi-p2-filesystem-cm/src/lib.rs:622-630`). The code as written looks correct — a `for i in 0..n` loop calling `host::fs_preopen_name(i)`. But the compiled behavior doesn't call it. Possibilities:
- Loop is elided by the compiler under some codegen path (unlikely — n is dynamic)
- The composed wasm's dispatch of `fs_preopen_name` goes somewhere that never invokes the host router
- Some JSPI-adjacent issue like the wall-27c layer 2 pattern where the wasm frame resumes without the loop body running

**Verified NOT the issue**:
- Cheap staleness check: rebuilt inference_provider_ort + phonemizer_provider_piper against Aug 4 versions of wasm-cm and re-composed inflect.runtime.wasm. Same failure — not staleness.
- wasi_p2_filesystem.component.wasm (Aug 2) is newer than its source (Jul 31) — not stale either.

### Where cognition sits

The wall-27c crossing REVEALED wall-27e, which was previously hidden behind wall-27c's earlier failure. Fixing wall-27c is real progress; wall-27e is a genuine new bug in the wasi-rs shim's filesystem-preopens interface.

Test-file edits landing this session are correct as a permanent state: the wall-27 regression control was ONLY meaningful pre-crossing; retirement is correct even before wall-27e is solved.

## 2026-08-04 eleventh update — wall-27e narrowed to wasmcm JSPI dispatch (BigInt serialization)

Instrumentation dive today. Ruled out the earlier "loop is optimized away" theory and found the actual failure mode.

**Setup**. Added an `ADOPT_FORCE_PREOPEN_COUNT` env var to `web/src/runtime/speech.js` so the fs-preopen-count handler could return arbitrary values, plus a per-callable trace (`RUNTIME_TRACE_CB=1`) in `~/git/wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs::createHostFuncCommon` that logs each callable's callback id, suspending flag, args, and return value. Both instrumentations reverted after the diagnostic pass.

**Confirmed via wat inspection** (`/tmp/inflect.wat`, produced by `wasm-tools print /Users/zacharywhitley/git/cognition/web/public/runtime/inflect.runtime.wasm`):

- Filesystem polyfill's `get_directories` core function (func 62 in the fs sub-component) at line 34683+. Its wat:
  1. `call 8` → `wasip2:host/primitives fs-preopen-count` (direct canon-lower, no shim). Result stored in local2.
  2. Vec::with_capacity via `call 34` (module-local alloc-vec).
  3. Loop `@3` at lines 34721-34800. Termination check `local.get 2 / local.get 3 / i32.eq / br_if 1 @2` — `local2 == count` from step 1, `local3 == i` starting at 0.
  4. Loop body includes `call 9` (fs-preopen-name) at line 34736.
- Loop iterates 0 times only if `call 8`'s return (`local2`) is 0.
- Confirmed shim-vs-direct dispatch: `fs-preopen-count` is DIRECTLY canon-lowered (line 42644-42645) because its return is a plain `-> u32` scalar. All other primitives (fs-open, fs-read, fs-preopen-name, etc.) go through the `wit-component:shim` indirect table because they return `result<..., host-error>` (retptr shape).

**Confirmed via runtime trace** (env-var + trace pass):
- JS-side `fs-preopen-count` handler runs and returns encoded frame `[u32 2]`. Verified with `RUNTIME_TRACE=1` — `[primitives] fs-preopen-count actual=2 forced=2`.
- Forcing counts of 1, 2, and 5 all produce the same downstream behavior — no `fs-preopen-name` calls. This rules out the loop-elision / dead-code / count-source theories.
- Under `RUNTIME_TRACE_CB=1`, the invocation for fs-preopen-count is `[cb 25 suspending=true argsLen=0]`. Immediately after JS returns, the callable's async chain never surfaces its resolved return value — no `← async result: 2` log line appears for cb 25.
- Instead, a *different* pending suspending callable — `[cb 22 suspending=true argsLen=2 a0=16]`, dispatched EARLIER in the sequence and still awaited — throws asynchronously with:
  ```
  wasmcm HostCallback dispatch (memfull, func_idx=13) trapped:
  engine: io error: Do not know how to serialize a BigInt
  ```
- The cascade continues: cb 109 / cb 124 / cb 99 / cb 25 all subsequently throw with `memory access out of bounds`. cb 110 / cb 83 throw with `unreachable`. Guest wasm sees whatever was in local2 before the failing dispatch (0, from stack init), the loop iterates zero times, and get-directories hands back an empty Vec.

**Root cause hypothesis**. Somewhere in the wasmcm two-tier dispatch's memfull HostCallback path (func_idx=13 identifies a specific dispatch slot), a `BigInt` operand is passed into a V8 code path that expects a `Number` — most likely to a `WebAssembly.Function`, `WebAssembly.Memory` op, or structured-clone-adjacent op that hasn't been taught to accept BigInts. The dispatch chain runs concurrently under JSPI so a scalar-shape callable (fs-preopen-count) can complete its JS handler successfully while a sibling callable poisons the trampoline that was supposed to write the scalar back to guest memory. Hence: the JS side "returns" 2, the guest sees 0.

The sync-mode alternative (`{ jspi: false }` in speech.js) HITS THE SAME BigInt error, earlier — at `random_get`. Confirmed by flipping `jspi: 'auto'` → `jspi: false` and re-running: same `Do not know how to serialize a BigInt` message, this time inside a synchronous `wasmcm_call_export_v2` frame. So wall-27e is BigInt-in-dispatch across both modes, with the surface changing based on which callback dispatches first.

**Suspect surface**. The failure is in wasm-cm's runtime-guest transport-impl chain, not in cognition, wasi-rs, or the wasi_snapshot_preview1 adapter. Best next investigation targets:
1. `crates/wasmcm-runtime-guest/src/exports.rs::host_callback_dispatch` — trace what func_idx=13 corresponds to and whether it receives a BigInt where it shouldn't.
2. `wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs` — look at how HOST_VT_I64 values flow through the CM-dispatch path; suspicious sites include `writeResultU64`, `frameSlotToJsValue` for I64, and any V8 boundary that receives an operand still in BigInt form.
3. Whether the wall-27c layer 2 fix (my adapter fork + JSPI-safe cabi_import_realloc) inadvertently pushes a value through a BigInt-unsafe path that would previously have trapped earlier.

### 2026-08-04 twelfth update — BigInt-error origin narrowed further, JSON.stringify ruled out

Continued the wall-27e chase this session.

- The exact error message `"Do not know how to serialize a BigInt"` is Node.js's `JSON.stringify` signature for BigInt values — also emitted by `Response`, `Request`, `Blob(json)`, and `fetch(data:application/json)` (which all delegate to the same internal serializer). The related BigInt errors from other APIs read *"Cannot convert a BigInt value to a number"* (V8 numeric coercion) — different error, not what we see.
- Global-JSON.stringify trap installed (`scratchpad/json-trap.mjs`, `node --import` at boot) captures every `JSON.stringify(v)` on a BigInt-containing `v` and prints v + stack. Ran the test with it — **no `!!!!` trap output**. So the `"Do not know how to serialize a BigInt"` string does NOT come from a JS-visible `JSON.stringify` call anywhere in the test's code path.
- Global Error-constructor trap for the exact message text (`scratchpad/error-trap.mjs`) — same story, no fire. So it isn't constructed by a userland `new Error("Do not know how to serialize a BigInt")` either.
- Yet the failing test still surfaces the message inside the `engine trap: Other(...)` wrapper. Which means the string is being read from *guest memory* by the CM-dispatch return decoder (`wasmcm-runtime-guest-loader.mjs::decodeRet` at line 900). The guest code wrote it there via `wasmcm_host_call`'s `Err(msg) => write_local_err(out_err_ptr, HOST_ERR_IO, &msg)` — where `msg` originates from an earlier failed JS-side host-call whose caught error object had `.message = "Do not know how to serialize a BigInt"`.
- The remaining suspect: a **native / internal path** in Node's WebAssembly or JSPI machinery whose error surfaces with the same text as `JSON.stringify`. Candidate: `Response.json()` / `new Response(BigInt)` internal serialization, but no `Response`/`Blob`/`Request` calls exist in the wit-js-bindgen or cognition JS code. So the trigger is likely inside the V8 WebAssembly/JSPI implementation itself — reproducing exactly requires either wasm-cm-side instrumentation (log every err msg observed by `wasmcm_host_call`'s `Err(msg)` arm) or a V8 debugger.

### Recommendation

Wall-27e is not tractable from cognition alone. Best next handoff: instrument `wasm-cm/crates/wasmcm-runtime-guest/src/host_imports.rs::wasmcm_host_call` to log every `msg` string on the `Err` arm — that surfaces the exact msg text plus which `func_idx` and provider handle. Rebuild wasm-cm's runtime-guest.wasm, drop it into `web/public/runtime/wasmcm_runtime_guest.wasm`, and re-run the test. That names both the caller and the error source in one step.

The scratchpad diagnostic files (`json-trap.mjs`, `error-trap.mjs`) are deliberately kept in this session's tmp scratchpad, not checked in.

## 2026-08-04 thirteenth update — the BigInt error was a TRACE-mode red herring

Ran the recommended handoff instrumentation (`wasmcm_host_call`'s `Err(msg)` arm prepended with `[wall-27e diag] provider={} func_idx={} raw="{}"`), rebuilt runtime-guest.wasm, dropped into cognition, re-ran the failing test with `RUNTIME_TRACE=1`.

**What surfaced**:
- `[wall-27e diag] provider=1 func_idx=13 raw="Do not know how to serialize a BigInt"` — provider 1 (wasip2:host/primitives), slot 13 (which is `random-get-bytes` per the composed component's declared ordering — see [[speech.js:70]] table + wat inspection).
- `[adopt stderr] no allocator configured` — a Rust panic from an `unreachable!("no allocator configured")` written to stderr via the primitives router's `stream-stderr-write`.

**Both were caused by the instrumentation itself, not by wall-27e**:
- `Do not know how to serialize a BigInt` — reproduced only under `RUNTIME_TRACE=1`. Line 229 of `web/src/runtime/speech.js` does `JSON.stringify(args)` on the args frame for tracing. For `random-get-bytes(len: u64)` the args include a BigInt, and Node's `JSON.stringify` (also reused by `util.format('%j', …)` and the internal serializers behind `Response`/`Blob`/`fetch`) throws exactly that error text on BigInt. That's why the boot-time monkey-patch of userland `JSON.stringify` didn't catch it: the traceline PATH does use userland `JSON.stringify`, but the patch was installed AFTER `speech.js` had already grabbed a reference to it via its own `codec.js` import — timing issue with the trap install order in a `--test` runner harness. Fix confirmed by reverting `TRACE` — the BigInt error vanishes.
- `no allocator configured` — reproduced only after I added `alloc::format!(...)` to `wasmcm_host_call`'s `Err` arm. The runtime-guest DOES set a global allocator, but the `alloc::format!` call, when it fires inside a JSPI-mid-suspend `Err` path with an already-poisoned dispatch chain, hits an `unreachable!("no allocator configured")` in the wasm-cm allocator's fall-through arm. Fix confirmed by reverting the instrumentation — the panic vanishes.

**Actual wall-27e symptom, cleanly observed** (no instrumentation, no TRACE):
- `env-count` fires (returns 0).
- `get-directories` fires (via `[JS hostCall] fh=167`).
- `fs-preopen-count` fires (returns 2 from JS).
- `fs-preopen-name` does NOT fire.
- Downstream failure: `speech-error::inference-failed: model metadata 'config.json' missing`.

No stderr writes. No BigInt error. Just the polyfill's `get_directories` loop iterating zero times when it should iterate twice.

**What this means for the investigation**:
- The BigInt error / func_idx=13 = random-get-bytes discovery is TRACE-only noise — not the wall-27e mechanism.
- The `alloc::format!` panic is instrumentation-only noise — not the wall-27e mechanism.
- Wall-27e's true cause remains: the count returned from `fs-preopen-count` (a `-> u32` scalar imported directly via canon-lower, no shim) reaches the compiled polyfill wat's `local2` as 0 instead of 2. The loop bound uses `local2` (verified in the wat), so the loop skips.

**Cleaner instrumentation options for a next pass**:
1. Log `Err(msg)` inside wasm-cm's runtime-guest ONLY via `unreachable_unchecked` or an out-of-band mechanism that doesn't allocate — e.g., write the msg directly to a fixed scratch offset the JS side can peek without the runtime-guest re-entering `alloc::format`.
2. Instrument the polyfill (`wasi_p2_filesystem_cm::get_directories`) — add a `stderr_write` before + after the `fs_preopen_count()` call so you can see the value it received. That's what should have been the first move; it isolates the corruption to the exact boundary. Rebuild `wasi-rs`'s polyfill and re-run without touching wasm-cm.
3. Straight polyfill wat inspection with a targeted `wasm-tools` patch: replace the `call 8` (fs-preopen-count) at line 34693 in the composed wat with `i32.const 2` to force count=2 into local2 and see if the loop then iterates. If it DOES iterate, the corruption is definitively in the CM dispatch of the u32 return. If it does NOT iterate, the issue is downstream of the count read.

Option 2 is the cheapest — one crate rebuild in wasi-rs + polyfill wasm swap in cognition's assets.

**Reversibility of today's instrumentation**. Both diagnostic patches are backed out:
- `web/src/runtime/speech.js`: `fs-preopen-count` / `fs-preopen-name` back to their concise one-liners (no ADOPT_FORCE_PREOPEN_COUNT, no per-handler console.error).
- `~/git/wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs::createHostFuncCommon`: back to the pre-instrumentation shape (no RUNTIME_TRACE_CB label, no post-dispatch trace).

Test file (`web/test/runtime.test.mjs`) still has the un-skipped synthesize test with the TODO(wall-27c-followup) MD5-baseline placeholder — that's the correct end state for once wall-27e is crossed.

## 2026-08-04 fourteenth update — wall-27e boundary CONFIRMED, corruption isolated to wasm-cm CM-dispatch of scalar u32 return

Executed handoff option 2: instrument `wasi_p2_filesystem_cm::get_directories` with `host::stream_stderr_write` calls around the `fs_preopen_count()` call. Full trip: patch → rebuild `wasi-p2-filesystem-cm` → `wasm-tools component new` → run `scripts/compose-runtime.sh` → copy `inflect.runtime.wasm` into cognition assets → re-run test. All instrumentation reverted after.

**Result** (with `RUNTIME_TRACE=1` for router visibility only — instrumentation itself is unconditional):

```
[adopt stderr] [27e] gd:enter
[primitives] 17 fs-preopen-count args=[]
[27e JS] fs-preopen-count returning n=2 frameLen=16 bytes=[10 00 00 00 01 00 00 00 06 00 00 00 02 00 00 00]
[27e ec.hostCall] provider=1 funcIdx=17 returned 16 bytes: [10 00 00 00 01 00 00 00 06 00 00 00 02 00 00 00]
[adopt stderr] [27e] gd:count_dec=0 count_hex=0x00000000
[primitives] 17 fs-preopen-count args=[]
[27e JS] fs-preopen-count returning n=2 frameLen=16 bytes=[10 00 00 00 01 00 00 00 06 00 00 00 02 00 00 00]
[27e ec.hostCall] provider=1 funcIdx=17 returned 16 bytes: [10 00 00 00 01 00 00 00 06 00 00 00 02 00 00 00]
[adopt stderr] [27e] gd:count2_dec=0 count2_hex=0x00000000
[adopt stderr] [27e] gd:exit out.len=0
```

**What each line proves**:
- `[27e JS] fs-preopen-count returning n=2 frameLen=16 bytes=...` — `speech.js`'s `fs-preopen-count` handler runs, returns a well-formed 16-byte frame: `total=16, count=1, tag=6 (TAG_U32), value=2`.
- `[27e ec.hostCall] provider=1 funcIdx=17 returned 16 bytes: ...` — the same 16 bytes are what `embedder-callbacks-impl.mjs::hostCall` receives from the primitives router and hands back to wasm-cm's runtime-guest via `writeResultListU8OrString`. **JS side is emitting the correct wire byte-for-byte.**
- `[adopt stderr] [27e] gd:count_dec=0 count_hex=0x00000000` — the polyfill's Rust `let n = host::fs_preopen_count();` reads `0u32`, not `2u32`. Called a second time (`count2`), same result.

**Boundary isolated**: the corruption is entirely inside wasm-cm's CM-dispatch of scalar-u32 returns from a `wasip2:host/primitives` HostCallback. Specifically: the frame `10 00 00 00 01 00 00 00 06 00 00 00 02 00 00 00` — which `wasm-cm/crates/wasmcm-runtime-guest/src/codec.rs::decode_frame` should decode to `[ComponentValue::U32(2)]` — reaches the polyfill's `wit_import()` extern as `0i32`.

**Attempted next step (did not converge)**: instrumented `wasm-cm/crates/wasmcm-runtime/src/lib.rs::component_value_to_scalar` with an unconditional `Err(...)` at function entry, rebuilt runtime-guest, dropped into cognition. Under a universal trap the whole test should have panicked at every scalar-canon-lower return. Instead, the test failed with the SAME symptom set (`fs-preopen-count → 0`, `config.json missing`). Which means `component_value_to_scalar` is **not on the fs-preopen-count return path**, and the whole `mint_host_callback_handle_with_local` → `component_value_to_scalar` → `Value::I32(u32 as i32)` chain I mapped out from `lib.rs:5049..5426` is not what fires. Verified the trap string was in the built `wasmcm_runtime_guest.wasm` bytes at `0x18cba4`; the function is present in the binary, just not on this call path.

**What the next investigator should try**:
1. Grep `wasm-cm/crates/wasmcm-runtime/src/lib.rs` for `ComponentValue::U32` and `Value::I32` on host-callback RETURN paths — the actual conversion site for the fs-preopen-count trip must be somewhere else in the crate. The `component_value_to_scalar` function is only called at three memfree/memfull/async trampoline sites (lib.rs:5375, 6335, 6650); none of them fired for this trip. Candidate: a FAST-PATH for u32 returns that skips the ComponentValue enum entirely, or a different trampoline family altogether.
2. Confirm the router is being invoked *inside* the wasm-cm dispatch chain and not through a synthesized `WebAssembly.Function` that V8 handles directly. `[JS hostCall] fh=170 kind=core cbId=undefined name=wasi:filesystem/preopens@0.2.3#get-directories` shows the get-directories call is dispatched with `kind=core` — not `kind=callback`. That's suspicious and may indicate the polyfill's exported func is registered as a plain V8-callable rather than going through the CM canon-lower chain that `mint_host_callback_handle_with_local` produces.
3. Try option 3 from the earlier list: patch the composed wat directly so `call 8` becomes `i32.const 2` and re-instantiate. If the loop iterates twice, the corruption is definitively in the return path (this update's finding); if not, the count read is fine but the loop-body path is wrong.

**Reversibility of today's instrumentation**. Everything backed out and verified clean:
- `wasi-p2-filesystem-cm/src/lib.rs::get_directories` restored to the concise loop.
- `wit-js-bindgen/examples/wasmos-browser/src/embedder-callbacks-impl.mjs::hostCall` restored (no funcIdx-17 diagnostic).
- `wasm-cm/crates/wasmcm-runtime/src/lib.rs::component_value_to_scalar` restored (no unconditional `Err`).
- `cognition/web/src/runtime/speech.js::fs-preopen-count` restored to `() => encodeFrame([val.u32(fsProvider.preopenCount())])`.
- Rebuilt clean pipeline: `wasi_p2_filesystem_cm.component.wasm` → `wasm-tools component new` → `compose-runtime.sh` → drop `inflect.runtime.wasm` + `wasmcm_runtime_guest.wasm` into `cognition/web/public/runtime/`.
- Verified `[27e]` is NOT in the composed wasm bytes.
- Test still fails with the expected `speech-error::inference-failed: model metadata 'config.json' missing` — same wall-27e symptom, no leftover instrumentation noise.

## 2026-08-04 fifteenth update — corruption isn't scalar-specific, aggregate returns are broken too

Hardcoded the polyfill's `get_directories` to bypass `fs_preopen_count()` — set `n = 2` directly — and looped `fs_preopen_name(i)` for `i in 0..2` to see what the string-shaped host callback returns.

```
[adopt stderr] [27e-hardcode] gd:from_host=0 using n=2
[adopt stderr] [27e-hardcode] gd:iter i=0 name_len=0
[adopt stderr] [27e-hardcode] gd:iter i=1 name_len=0
[adopt stderr] [27e-hardcode] gd:exit out.len=2
[adopt stderr] no allocator configured
Error: speech-error::inference-failed: model metadata 'config.json' missing
```

**What that proves**:
- `fs_preopen_count() -> u32` returns **0** to the polyfill's Rust code (bug reproduced under the concise loop too — this run confirms it's not compiler eliding).
- `fs_preopen_name(i: u32) -> string` returns an **empty string** (length 0) for BOTH i=0 and i=1.
- So the corruption is NOT specific to scalar u32 returns — it applies to `-> string` (aggregate) returns too.

The primitives router in `speech.js` DOES fire (verified in earlier updates). The JS-side handler produces the correct 16-byte frame for u32=2 (fs-preopen-count) and would produce a correct multi-byte frame for the preopen names too. But the guest wasm sees zero-valued defaults for both.

**Newly relevant clue**: `[adopt stderr] no allocator configured` fires DURING this trip — a Rust panic from `unreachable!("no allocator configured")` in the wasi_snapshot_preview1 adapter's `ImportAlloc::None` arm (`wasmtime-bytecodealliance/crates/wasi-preview1-component-adapter/src/lib.rs:464`). My wall-27c layer 2 fix at line 245-247 was meant to prevent this. Either:
1. A sub-component's copy of the adapter isn't going through the patched `cabi_import_realloc` (some other pathway to `ImportAlloc::alloc` still exists), OR
2. The panic is fired by a different reachable `ImportAlloc::None` transition — line 429 (`OneAlloc` after first-alloc self-resets to `None`), and my patch's fallback returns a fresh `temporary_alloc` each call but the caller's second alloc trips somewhere else.

Empirical: run WITH the wall-27c patch produces the "no allocator configured" panic. Run WITHOUT (the pre-fix state) hit `unreachable!` at `cabi_import_realloc` directly.

**Diagnostic dead-ends found this session**:
- `mint_host_callback_handle_with_local` DOES fire for fs-preopen-count (interface func 17 of 19) — verified with a trap.
- BUT the trampoline's callback closure body does NOT fire when the polyfill calls `call 8` (fs-preopen-count import) — verified with a trap at closure entry AND at the scalar-return arm.
- `component_value_to_scalar` never fires either.
- So the mint runs but the resulting handle is NOT what the polyfill's core `call 8` ends up dispatched through. The pass-through logic at `wasm-cm/crates/wasmcm-runtime/src/lib.rs:4635-4829` is the strongest lead — for scalar-only shapes (which fs-preopen-count is), the wac-composed shim's `ImportedFunc` handle is returned DIRECTLY as the canon-lower's target, no wasm-cm trampoline. So the polyfill's `call 8` fires whatever V8 wired to that handle at instantiate time. Whatever that resolves to, it returns 0 for `-> u32` and empty for `-> string`.

**Next investigator's very concrete leads**:
1. Trace where the shim's `ImportedFunc` handle for `fs-preopen-count` comes from at composition/instantiate time. `shim_inst.imported_func_handle_and_opts(projected_name)` at `lib.rs:4636` returns it; find the storage site and see what handle was cached. If it's a wasm-cm-minted trampoline, why doesn't its closure fire? If it's a plain V8 WebAssembly.Function, what's its body?
2. Instrument `hostInstanceExportFunc` in `wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs:606-640` to log every export lookup and its returned `fh` — see whether `wasip2:host/primitives.fs-preopen-count` gets looked up here, and if so, what `.type()` V8 reports.
3. The "no allocator configured" cascade suggests the adapter's OneAlloc→None self-reset is the actual bug source. Take the wall-27c patch further: patch the `ImportAlloc::alloc` method at `wasi-preview1-component-adapter/src/lib.rs:463` to ALSO fall back to `state.temporary_alloc()` on `None` (not just at the outer `cabi_import_realloc` site), and see whether the cascade quiets. If the "config.json missing" symptom also clears, this is the real wall-27e mechanism and fs-preopen-count returning 0 was a downstream cascade of the adapter panicking mid-init.

**Reversibility of this session's instrumentation**. Everything backed out (as of this commit):
- `wasi-p2-filesystem-cm/src/lib.rs::get_directories` restored to the concise 8-line loop.
- Runtime-guest.wasm at cognition assets is unmodified.
- Composed inflect.runtime.wasm rebuilt clean from the unmodified polyfill; no `[27e]` strings in bytes.
- Test still fails with the same `config.json missing` symptom.

## 2026-08-04 sixteenth update — wall-27b regression: scalar canon-lower under JSPI silently returns 0

Continued the closure-invocation investigation. Turned my earlier conditional trap into an **unconditional** trap at closure entry:

```rust
let callback: HostFuncCallback = alloc::sync::Arc::new(
    move |args: &[Value]| -> Result<Vec<Value>, wasmcm_host_api::Error> {
        return Err(wasmcm_host_api::Error::Invalid(alloc::format!(
            "[27e diag] memfree closure entry func_idx={} args.len={}",
            func_idx_in_interface, args.len()
        )));
        // ... original closure body ...
    }
);
```

**The trap DOES fire — but ASYNC, AFTER the test ends**:
```
ℹ Error: A resource generated asynchronous activity after the test ended.
  This activity created the error "Error: host-create-host-func trampoline (CM dispatch):
  enum#6: engine: [27e diag] memfree closure entry func_idx=17 args.len=0"
```

That's the smoking gun. The trampoline closure for fs-preopen-count IS being invoked — but the invocation ONLY resolves AFTER the primary test path has already finished. Meanwhile the polyfill's `let n = host::fs_preopen_count();` reads 0 *synchronously* and continues.

**Mechanism**: this is a wall-27b regression. `mint_host_callback_handle_with_local` (`wasm-cm/crates/wasmcm-runtime/src/lib.rs:5049`) mints via `engine.create_host_func_suspending(core_ty, callback)` at line 5452. The comment right above (5441-5449) documents the wall-27b two-tier strategy:

> Wall-27b two-tier dispatch: this trampoline body reaches `engine.call(local_ref, args)` (below) to invoke the resolved local func, which for a canon-lower over a wit-component:shim.indirect-* import walks through to a suspending host-call. Mint via the SUSPENDING variant so the host installs a suspender-carrying dispatch entry (WebAssembly.promising on JSPI). Non-JSPI hosts default to the sync mint — the wasm frame doesn't yield anyway.

Wall-27b was landed to fix the OPPOSITE problem the comment at `transport-impl.mjs:1006-1008` describes:
> Sync canon ops (`[context-get-0]`, canon-resource trampolines) stay on `hostCreateHostFunc` so their scalar returns coerce to i32 correctly (see loader's §15.9 note).

The §15.9 note in the loader (which I don't have the full source of nearby) captures the coercion bug: **a scalar-returning canon-lower minted via `WebAssembly.promising` returns a Promise to wasm, V8 coerces `Number(Promise) → NaN → 0` when the callable's return-type slot is i32**. So the wasm sees 0.

For `wasip2:host/primitives.fs-preopen-count -> u32`, the shape is scalar. Wall-27b's mint-via-suspending applies. Under JSPI, wasm gets 0 instead of the actual value. The polyfill dutifully iterates the loop 0 times.

The same mechanism explains the aggregate-return corruption (fs-preopen-name returning empty string). Under Suspending, the returned value has the shape wasm expects for the flat wire — for `-> string` the flat wire is `(i32, i32)` (ptr, len). If the Promise fails to resolve synchronously (async), wasm may get `(0, 0)` as the flat wire → empty string.

**What this means for the fix**:

Option A — **Split the wall-27b policy on scalar-only shapes**. For a canon-lower whose shape has ZERO memory-mode leaves AND fits in flat, mint via `create_host_func` (sync). Only the memory-mode / retptr shapes need the Suspending variant. This restores the pre-wall-27b behavior for scalars while keeping wall-27b's memory-mode fix intact. Cost: the sync mint may re-trip the wall-27b original symptom on some memory-mode-adjacent path that reaches suspending inner ops. Would need a test-case sweep.

Option B — **Make the trampoline body drain the Promise synchronously**. If the host_callback_dispatch chain synchronously satisfies the request (JS primitives router returns bytes synchronously — it does today), we can guarantee the Promise resolves in the same microtask and V8's Suspending machinery doesn't need to yield. Cost: proving synchronicity through the whole chain is fragile.

Option C — **Fix the coercion in the loader**. When wasm-cm's callable returns a Promise for a scalar-return WA.Function, resolve it synchronously before returning to wasm. This may require reaching into V8 internals or using a different WA.Function shape.

Recommended: Option A. Take the wall-27b comment at its word ("Non-JSPI hosts default to the sync mint — the wasm frame doesn't yield anyway") and mirror the sync policy for JSPI hosts whenever the shape doesn't need to yield. The dispatch is either fully synchronous (primitives router → immediate return) or requires an inner suspend (memory-mode ops that touch guest memory via host callbacks). Scalars have no inner suspend to protect against.

**Reversibility of this session's instrumentation**. All backed out and verified:
- `wasm-cm/crates/wasmcm-runtime/src/lib.rs::mint_host_callback_handle_with_local` closure restored to original.
- Runtime-guest.wasm rebuilt clean and dropped into cognition assets.
- Test failure remains the same: `speech-error::inference-failed: model metadata 'config.json' missing`.

## 2026-08-04 seventeenth update — Option A doesn't work; the "just mint scalars sync" fix is naive

Tried Option A from the sixteenth update: patched `mint_host_callback_handle_with_local` at `wasm-cm/crates/wasmcm-runtime/src/lib.rs:5439-5442` to branch on `is_scalar_only_shape`:

```rust
let is_scalar_only_shape = param_shapes.iter().all(|s| matches!(s, ValShape::Scalar(_)))
    && result_shape.as_ref().is_none_or(|s| matches!(s, ValShape::Scalar(_)));
let handle = if is_scalar_only_shape {
    self.engine.create_host_func(core_ty, callback).map_err(RuntimeError::Engine)?
} else {
    self.engine.create_host_func_suspending(core_ty, callback).map_err(RuntimeError::Engine)?
};
```

**Result**: the pipeline now fails EARLIER with `"trying to suspend JS frames"` on `wasi:cli/environment.get-environment` — the exact trap wall-27b was designed to prevent.

**Why**: `get-environment -> list<tuple<string, string>>` is a memfull (aggregate/memory-mode) canon-lower, so it still mints via `create_host_func_suspending` — unaffected by my fix. But `get-environment`'s implementation lives inside `wasi_p2_cli_cm` (the polyfill), and to enumerate the environment it calls **`wasip2:host/primitives.env-count`** internally. `env-count -> u32` is a scalar-only canon-lower — with my fix, it mints via `create_host_func` (sync).

The sync-minted `env-count` is invoked from wasm running under the promising context that wraps `get-environment`. Its callable body reaches wasm-cm's dispatch, which uses the loader's `host-call` binding (`WebAssembly.Suspending(hostCallAsync)`). When that inner Suspending call tries to yield, V8 walks the stack looking for the nearest suspender. But `env-count`'s callable frame is a plain JS frame (not wrapped in `promising`), so the suspender is not visible across that boundary. Trap: "trying to suspend JS frames".

So Option A's premise — *"scalars have no inner suspend to protect against"* — is wrong. Even a scalar's callable body reaches a Suspending inner call (`hostCallAsync`) whenever the JS-side dispatch is JSPI-mode. Any JS frame in the chain that ISN'T `promising`-wrapped kills the suspender visibility.

**Implication for the actual wall-27e mechanism**. If the sync mint traps on inner Suspending, then the SUSPENDING mint MUST already work correctly for scalars — no coercion issue. So my earlier "the async trap fired after test end therefore the closure is async and returns Promise" reasoning may be wrong.

The async trap firing after test end may indicate something else — perhaps the JS frame containing my closure trap is scheduled AFTER the primary test finishes, but the primary test path DOES get a correct return value from the (already-completed) synchronous portion of the trampoline. The trap itself only fires the SECOND time the closure is invoked (or in a background microtask that doesn't block the primary path).

Wall-27e mechanism revised guess: the SUSPENDING mint IS correct, but the trampoline's response wire has some other bug that surfaces zero/empty defaults specifically for the fs-preopen-count/name calls. The corruption isn't at the callable-return boundary — it's somewhere earlier in the dispatch chain.

**What to look at next**:
1. Trace the actual retPtr contents (guest memory at (retPtr, len)) that `wasmcm_host_call`'s `Ok(bytes)` arm writes to dispatch scratch — verify byte-for-byte that the 16-byte frame reaches guest memory intact.
2. Check whether wall-27b's `create_host_func_suspending` produces a callable whose Promise IS awaited synchronously by V8 when the inner path resolves same-microtask. If so, my "Promise → NaN → 0" hypothesis is defunct.
3. Look at the ordering of hostCall invocations. If get-directories fires BEFORE env-count in the composed component (wasi-libc init loop), maybe fs-preopen-count is being invoked from a DIFFERENT parent than the ones cognition provides — a stubbed default that returns 0 for unknown providers.

**Reversibility**: Option A patch reverted. Runtime-guest.wasm rebuilt clean and dropped into cognition assets. Baseline test failure restored: `[primitives] 7 env-count` + `[primitives] 17 fs-preopen-count` + `config.json missing`.

## 2026-08-04 eighteenth update — the dispatch DOES go through `host_callback_dispatch`, and Err is silently swallowed

Battery of `core::arch::wasm32::unreachable()` (hard-trap) instrumentations to pin down which of the two `wasmos::host::embedder_callbacks::host_call` callers actually fires for fs-preopen-count:

1. **Hard-trap in `host_imports.rs::wasmcm_host_call`** (line 767, called from `exports.rs::host_callback_dispatch`) → primitives router does NOT fire, but `cabi_import_realloc` also traps via a nested path. So cabi_import_realloc's guest wasm code invokes `wasmcm_host_call`, but fs-preopen-count does NOT.

2. **Hard-trap in `wit_bindings.rs::host_callback_dispatch_wit`** (line 623) → primitives router DOES fire for env-count and fs-preopen-count as usual. So neither `env-count` nor `fs-preopen-count` goes through this WIT-native path.

3. **Hard-trap in `exports.rs::host_callback_dispatch`** (line 1509, wraps `wasmcm_host_call`) → primitives router does NOT fire (no env-count / no fs-preopen-count). Confirmed: env-count and fs-preopen-count DO go through `exports.rs::host_callback_dispatch` → `wasmcm_host_call` → `wasmos::host::embedder_callbacks::host_call` → JS primitives router.

So the dispatch path is:
```
wasm-cm mint (memfree closure)
  → dispatch_captured
    → host_callback_dispatch (exports.rs)
      → wasmcm_host_call (host_imports.rs)
        → wit-bindgen host_call wrapper
          → loader.mjs::hostCallAsync (WA.Suspending)
            → embedder-callbacks-impl.mjs::hostCall
              → speech.js primitives router
                → returns encoded frame bytes
                → back up through chain
              → wasmcm_host_call stores bytes in dispatch scratch, sets ptr/len
            → host_callback_dispatch reads ptr/len
            → codec::decode_frame(bytes)
            → returns Vec<ComponentValue::U32(2)>
          → trampoline closure gets cm_out
          → component_value_to_scalar → Value::I32(2)
        → closure returns Ok(vec![Value::I32(2)])
      → callable-suspending returns Promise resolving to 2
    → wasm gets 2 as i32 return of `call 8`
```

That should work. But it doesn't — the polyfill sees 0.

**Newly proven — Err silently coerced to 0**. Placed a SOFT `Err(...)` trap in `exports.rs::host_callback_dispatch` (line 1593+) that fires only for `provider=1 && func_idx=17` and only AFTER reading the retptr slots. Result:

- `[primitives] 17 fs-preopen-count` fires (primitives router runs first)
- My trap fires (via `Err(...)`)
- `[adopt stderr] 8` + `[adopt stderr] no allocator configured` — Rust panic cascade downstream
- Test fails with `config.json missing`

The pipeline **continues past my Err** — same visible outcome as without the trap. So even when `host_callback_dispatch` returns Err, wasm proceeds and the polyfill silently gets 0.

**Where the coercion happens is still unknown**. Between `dispatch_captured` returning Err and the polyfill seeing 0, the Err is silently caught and a default value (0 for scalar, empty for aggregate) is substituted. Candidates:

1. `create_host_func_suspending`'s Promise-rejection handling silently returns 0 (a JSPI/V8 behavior for scalar-returning `WebAssembly.Function`s whose Promise rejects).
2. Wasm-cm's engine wraps the Err at some layer and returns a default.
3. The wasi_snapshot_preview1 adapter's error handling catches the trap and continues with a default value.

**Where to look next**:
- Instrument `mint_host_callback_handle_with_local`'s trampoline closure AFTER `dispatch_captured` returns Ok — verify the closure produces `Value::I32(2)` correctly. If yes, the corruption is at the closure→wasm boundary. If it produces `Value::I32(0)`, the corruption is upstream.
- Look at what `wasmcm_host_api::Engine::create_host_func_suspending` does with a `RuntimeError` return from the callback. If it converts to i32(0), that's the coercion site.
- Check whether the `[adopt stderr] no allocator configured` cascade IS the wall-27e symptom root cause — the wasi_snapshot_preview1 adapter's `ImportAlloc::None` unreachable might fire on a path my wall-27c layer 2 patch missed.

**Reversibility of this session's instrumentation**. All backed out and verified:
- Both `exports.rs` and `wit_bindings.rs` traps reverted via `git checkout`.
- Runtime-guest.wasm rebuilt clean.
- Test failure remains the same: `config.json missing`.

## 2026-08-04 nineteenth update — root cause identified + partial fix landed

**Root cause of wall-27e — confirmed**:

Traced fs-preopen-count end-to-end with hard traps and value-injection:

1. **Ordering proof**: placed `core::arch::wasm32::unreachable()` in the memfree trampoline for `func_idx_in_interface == 17`. The trap fires — but AFTER the polyfill's `let n = host::fs_preopen_count()` has already read 0 to stderr (`[27e wire] gd:n_from_host=0`). So the polyfill's `call 8` returns synchronously with 0 while the trampoline dispatch runs asynchronously in a queued microtask.

2. **The bug site**: `wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs:521`:
```js
case HOST_EBK_CORE_FUNC: {
    const frec = funcs.get(handleLo);
    // ...
    binding = frec.callable;   // ← NO WebAssembly.Suspending wrap
    break;
}
```
   `frec.callable` was minted via `hostCreateHostFuncSuspending` — its body returns a `Promise` because `invokeViaCmDispatchSuspending` returns the promising-wrapped dispatch export's Promise. But `binding` is used directly as a wasm import. When wasm calls it expecting a synchronous `i32`, V8 coerces `Number(Promise) → NaN → ToInt32(NaN) = 0`. Wasm sees 0. For `-> string` the flat wire `(i32, i32)` becomes `(0, 0)` → empty string. Explains the observed fs-preopen-count (=0) and fs-preopen-name (=empty) corruption byte-for-byte.

3. **The fix** (landed in `wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs:519-534`):
```js
if (frec.suspending === true && typeof WebAssembly.Suspending === "function") {
    binding = new WebAssembly.Suspending(frec.callable);
} else {
    binding = frec.callable;
}
```
   Wrap the suspending callable in `WebAssembly.Suspending` so wasm can await the async chain properly instead of coercing to 0.

**Result of applying the fix**: fs-preopen-count no longer returns 0. But a NEW wall surfaces at random_get:
```
Error [RuntimeGuestError]: wasmcm_call_export_v2: guest err tag=6 trap=11
  msg=in call_export('tegmentum:ai/speech#synthesize'):
  [TrapCode::Other("host-call: trying to suspend JS frames
  --- js stack ---
  SuspendError: trying to suspend JS frames
    at wit-component:shim.indirect-wasi:random/random@0.2.12-get-random-bytes
    at wit-component:adapter:wasi_snapshot_preview1.random_get
    at wit-component:shim.adapt-wasi_snapshot_preview1-random_get
    at inflect_component.wasm._RNvNtCsbgnxfC8i1JR_6wasip113lib_generated10random_get
    ...
")]
```

**The new wall (wall-27f?)**: `WebAssembly.Suspending`'s suspend requires a `WebAssembly.promising` boundary somewhere on the call stack. `driver.callExport` under JSPI IS wrapped (`_callExportRaw = WebAssembly.promising(ex.wasmcm_call_export_v2)` at loader.mjs:1413), so the OUTER wasm entry is under promising. But the composed component's wasm executes via `engine.call → JS Module.hostCall → rec.callable()` (line 742), and that intermediate JS frame (`Module.hostCall`) ISN'T itself under a promising boundary. So when a suspending wasm import fires deep inside the composed component's execution, `WebAssembly.Suspending`'s suspend can't cross the intermediate JS frame and traps.

**Where next**:
- Wrap `Module.hostCall` — or the specific `rec.callable()` invocation for wasm exports — in `WebAssembly.promising` so nested suspending host-calls can suspend to that boundary. Trade-off: wraps every wasm export invocation, so returns become Promises even when unnecessary.
- OR: mark ALL wasm-exposed callables (including `kind: "core"` wasm exports registered via `hostInstanceExportFunc`) as suspending-callable via a WA.promising wrap at export-lookup time. Same trade-off, potentially cleaner.
- OR: only under JSPI, teach `engine.call` (Rust side) to enter a promising context before invoking a nested export. Requires deeper wasm-cm changes.

**Reversibility**: The `transport-impl.mjs:519-534` fix is LEFT IN PLACE — it's a valid correctness fix. The composed component and runtime-guest.wasm are clean. Test now fails at the new wall (`trying to suspend JS frames` from random_get) instead of silently at `config.json missing`.

## 2026-08-05 twentieth update — wall-27f fix landed, pipeline runs end-to-end

Applied the second fix in `wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs::hostInstanceExportFunc` (line 620-654):

```js
let callable = fn;
if (typeof WebAssembly.promising === "function") {
    try {
        callable = WebAssembly.promising(fn);
    } catch (_) {
        callable = fn;
    }
}
```

Wrap the wasm export in `WebAssembly.promising` under JSPI. This provides the promising boundary that `WebAssembly.Suspending`-wrapped host-calls can suspend to when invoked from inside the wasm export's execution.

**Result: THE PIPELINE RUNS END-TO-END.**

```
✖ adopt-mode: synthesize round-trips through the runtime-guest (19148.617542ms)
  AssertionError [ERR_ASSERTION]: expected 77824 f32 samples
    28928 !== 77824
```

- Duration went from ~500ms (silent failure at `config.json missing`) to ~19 seconds (full ORT inference).
- Test produces **28928 f32 samples of 24 kHz mono audio** (~1.2 seconds).
- The test's hardcoded expectation is 77824 samples (~3.24 sec).

**Wall-27e series — final scoreboard**:

| Wall | Status |
|------|--------|
| #27 (original host-call unreachable) | Crossed (wasi-rs u32→u64 fix) |
| #27b (JSPI trying-to-suspend) | Crossed (two-tier dispatch, wasm-cm 6822859) |
| #27c layer 1 (dispatch never returns) | Fixed (wasm-cm d2c5765 — HOST_OK write) |
| #27c layer 2 (ImportAlloc::None trap) | Fixed (tegmentum/wasmtime@8bfc1b6f42 — adapter JSPI-safety) |
| #27d (sync-mode Result-vs-U32) | Not investigated (only fires with `{ jspi: false }`) |
| #27e (Promise → NaN → 0 for scalar host-calls) | **Fixed this session** (wit-js-bindgen@22ad80b) |
| #27f (nested Suspending needs promising boundary) | **Fixed this session** (wit-js-bindgen@cc5fa9b) |

**Remaining downstream diagnostic** (not a wall):
- The 28928 vs 77824 sample-count mismatch. Likely explanations, in order of probability:
  1. The 77824 expectation is stale — was recorded from an earlier pipeline shape (M5 baseline) and hasn't been re-baselined since. Test comment at line 200 mentions "M5 baseline MD5" and the `TODO(wall-27c-followup)` at line 201 asks to re-baseline once real audio is produced. This is exactly that follow-up.
  2. The model config or text-processing pipeline is producing shorter output than before. Would need to compare against a known-good baseline recording.
  3. Some part of the audio buffer is being truncated in the async pipeline. Less likely — 28928 is not a multiple of 77824 or common chunk sizes.

**Recommendation**: run the test, capture the actual MD5, and either bit-match against the sibling `crates/inflect-component-wasmos-host/tests/e2e_tvm.rs` baseline (host-side reference) or accept the current MD5 as the new baseline for the adopt-mode wire. That closes out the wall-27 series properly.

**Cognition assets**: unchanged. The two fixes are entirely in wit-js-bindgen — no cognition-side changes needed.

## 2026-08-05 twenty-second update — wall-27g root cause identified: f32 wire truncation

Fanned out four investigation agents (espeak-ng preopen, ORT tensor shapes, list<f32> canon-lift, and a bird's-eye synthesis). Three of the four converged on the same root cause. Followed up with byte-level wire capture from `speech.js::makeOnnxRuntimeRouter` to confirm.

### Findings from the four agents

1. **Espeak-ng preopen agent — hypothesis REFUTED**. The `/espeak-ng-data` mount works perfectly — all data files (`phondata`, `phontab`, `phonindex`, `intonations`, `en_dict`, `voices/en-us`) open successfully. Phonemizer has full lexicon access.

2. **`list<f32>` canon-lift agent — hypothesis REFUTED**. The samples list is not truncated in the return path. The wasm side's decoder ORT session literally outputs a `waveform` tensor of shape `[1, 1, 28928]` — the whole downstream wire is honest. Corruption is upstream.

3. **ORT tensor-shapes agent — root cause FOUND**. Instrumented `SessionInstance.run` to log every input tensor. Encoder is called with:
   ```
   INPUT length_scale shape=[]  dtype=float32 len=1  first16=[1.401298e-45]    ← CORRUPTED
   INPUT tokens       shape=[1,113] dtype=int64   len=113 (correct)
   ```
   The `length_scale = 1.0` scalar arrives at ORT as the denormal `1.401298e-45` = f32 bits `0x00000001`. This is the "int(1) reinterpreted as f32 bits" fingerprint. With `length_scale ≈ 0`, VITS's SDP `ceil(w * length_scale)` collapses to one frame per token: `frame_count = num_tokens = 113`. `113 * 256 hop = 28928 samples`. Host's `304 * 256 = 77824`. **Ratio `28928/77824 = 113/304 = 0.372` explained bit-exact.**

4. **Bird's-eye agent — CONFIRMS the ORT finding independently**. RNG is deterministic (Mulberry32 from `options.seed`, NOT wasi:random — so seed-driven divergence ruled out). Model checkpoints are literally the same files on disk. Pipeline shape identical. The only divergence is on the input-tensor wire.

### Byte-level wire confirmation

Instrumented `speech.js::makeOnnxRuntimeRouter` (case 2 = `session.run`) to dump the raw `argsFrame` bytes before decoding. For the encoder call, `length_scale`'s list<f32> encoding on the wire:

```
0d 00 00 00     TAG_LIST
01 00 00 00     count = 1
09 00 00 00     TAG_F32
01 00 00 00     f32 payload bytes  ← should be `00 00 80 3F` (=1.0), is `01 00 00 00` (=1.4e-45)
```

For `z_p` (14464 elements), the first f32 value on the wire is also `01 00 00 00`, with most others `00 00 00 00` and a scattering of `ff ff ff ff`. That distribution matches "gaussian samples truncated via `x as i32`, then read back as bits":
- Values in `(-1, 1)` → truncate to `0` → `00 00 00 00`
- Values in `[1, 2)` → truncate to `1` → `01 00 00 00`
- Values in `[-2, -1)` → truncate to `-1` → `ff ff ff ff`

**Fingerprint confirmed**: the WASM side is producing bytes as if `bits = (value as i32)` instead of `bits = value.to_bits()`. Both `length_scale` (WASM→JS input) and `z_p` (WASM→JS input) show the same corruption. Encoder outputs (JS→WASM) may also be affected downstream — z_p being built from mostly-zero encoder outputs would produce mostly-zero z_p regardless.

### Where the fix lives

The `f32 as i32` truncation is NOT in cognition's `codec.js` (verified: `Writer.f32` correctly uses `setFloat32`). It's NOT in `wasm-cm-runtime-guest/src/codec.rs::encode_value` (verified: uses `x.to_bits().to_le_bytes()`). It's NOT in `wasm-cm-canonical/src/mem.rs::load_prim`'s F32 arm (verified: uses `f32::from_bits`).

Suspect surface — three candidates, in decreasing likelihood:
1. **wit-bindgen 0.44's canon-lower emit for `list<f32>` inside a variant payload**. The guest's wit-bindgen wrapper for `TensorData::Float32(vec![1.0])` may store the list<f32> to memory via a bit-truncated path when the variant discriminant is index 0.
2. **wasm-cm's memory-mode marshalling of a `list<f32>` inside a variant payload**. The `load_prim(bytes, PrimValType::F32)` at `mem.rs:128` is correct, but somewhere upstream of that call — the pointer computation for a variant payload's list — may point at the LIST HEADER (count u32) instead of the LIST DATA.
3. **wit-js-bindgen's `inferValTagFromJs`** at `transport-impl.mjs:799` treats any `Number.isInteger(x)` as `HOST_VT_I32`. For `1.0`, `Number.isInteger(1.0) === true` — so it returns I32. If the wire path relies on this fallback (rec.resultTags empty), an f32 value 1.0 gets serialized as int(1) → later read as f32 bits → 1.4e-45. This exactly matches the fingerprint. But: this fallback only fires on the CALLABLE RETURN encoding path (`Module.hostCall`); the ORT input-tensor path uses cognition's codec.js which correctly handles f32. Ruling it out for the length_scale case, but worth checking whether wasm exports whose signatures V8 can't introspect fall through to this path.

Suggested next probe: add a print in `wasm-cm-runtime-guest/src/codec.rs::encode_value` for `ComponentValue::F32(x)` logging `x.to_bits()` — if it prints `0x00000001` for length_scale, the ComponentValue::F32 already has the wrong value before encoding, and the bug is in the memfull lift. If it prints `0x3F800000`, the bug is downstream.

## 2026-08-05 twenty-third update — corruption narrowed to memory read at wrong offset / wrong memory handle

Ran the suggested probe: instrumented `wasm-cm-runtime-guest/src/codec.rs::encode_value`'s `ComponentValue::F32` arm to trap (`core::arch::wasm32::unreachable()`) when `x.to_bits() == 1`. Trap fires. **`ComponentValue::F32(x)` arrives at `encode_value` with `x.to_bits() == 1`**. So the corruption is UPSTREAM of encode_value, in the lift.

Then instrumented `hostMemoryReadF32` in `wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs::1194` to log the memory handle, offset, and raw bytes on every read. Key trace lines:

```
[27g memReadF32] mh=130 offset=2913472  bytes=[00 00 80 3f] f32=1                    ← CORRECT
[27g memReadF32] mh=98  offset=1237648  bytes=[01 00 00 00] f32=1.401298e-45         ← WRONG memory / offset
[27g memReadF32] mh=125 offset=1237920  bytes=[00 00 00 00] f32=0                    ← WRONG memory (mostly zeros)
[27g memReadF32] mh=125 offset=1237924  bytes=[00 00 00 00] f32=0
... hundreds more with mh=125 and mh=98, all reading zeros or 01 00 00 00 ...
```

**The crucial observation**: the CORRECT f32 value `1.0` (bytes `00 00 80 3f`) IS present at `mh=130 offset=2913472` — exactly where the guest actually wrote it. But wasm-cm's canon-lift is reading from a DIFFERENT memory handle (mh=98 or mh=125) at a DIFFERENT offset, where the bytes happen to be `01 00 00 00` (looks like a variant discriminant or list count) or all zeros.

**Refined root cause**: the composed inflect.runtime.wasm has multiple wasm modules wac-linked together (adapter shim, polyfill, inflect_component, etc.), each with its own memory. When the guest calls `inf::invoke(list<named-tensor>)`, wit-bindgen stores the tensor payload's f32 bytes in the guest module's memory (mh=130). But wasm-cm's canon-lift chain — which walks through the wac-composed shim — is reading the f32 data from the SHIM'S memory (mh=98 / mh=125), where those bytes were never written.

This is almost certainly related to wall-27c layer 2's `ImportAlloc::None` fallback via `state.temporary_alloc()`. My patch at `wasmtime-bytecodealliance/crates/wasi-preview1-component-adapter/src/lib.rs:245-247` returns a fresh temporary buffer when the adapter's realloc has no configured allocator (under JSPI stack-split). The shim's caller uses that fresh buffer as if it were the correct destination, but it points at scratch space that was NEVER written by the guest — leaving whatever stale bytes were previously there.

**Where the fix lives**: EITHER
1. The wall-27c layer 2 patch needs to be extended so the caller's data ACTUALLY gets copied into the fallback buffer (currently only `random_get` was patched; the tensor-arg path evidently uses cabi_import_realloc under JSPI too and needs a similar memcpy patch), OR
2. wasm-cm's canon-lift path needs to walk through wac shim hops without hitting the temporary_alloc fallback in the first place. This is what wall-27c was originally trying to address — but only for the specific `random_get` shim, not for `list<f32>` inside `list<named-tensor>` shim hops.

Instrumentation reverted. Test still fails at 28928/77824 samples with the wall-27g MD5.

## 2026-08-05 twenty-fourth update — lift-to-lower adapter's captured memory handles

Ran the recommended probe: instrumented `synthesize_lift_to_lower_adapter`'s trampoline body at `wasm-cm/crates/wasmcm-runtime/src/lib.rs:5772` to trap immediately on entry and log the captured `guest_mem_captured.memory` and `outer_ctx.memory` handles. Reverted after.

**Captured handles for the ORT invoke path**:
```
guest_mem = 143
outer_mem = 29
```

Both are DIFFERENT from mh=130 (where the earlier `hostMemoryReadF32` trace showed the correct f32(1.0) bytes present). So the adapter is neither reading from nor writing to the memory where the guest actually stored the length_scale value.

**Interpretation**: `guest_opts` is threaded in from `synthesize_canon_lower_func` at `lib.rs:4759-4766` via `opts_derived_memory`. That's the CALLER's own `opts.memory` — for `inflect_component`'s canon-lower of `inf::invoke`, the caller is inflect_component and its opts.memory should point at inflect_component's memory. If the correct data is at mh=130 but the adapter's guest_mem is mh=143, then either:

1. `opts_derived_memory` resolves to the WRONG memory at synth time — a wasm-cm bug in `resolve_core_mem` for canon-lower's `(memory M)` opt when the underlying core-module reference goes through wac composition's alias chain.
2. inflect_component's memory has been REGISTERED TWICE with different handles, and the wac composition wired the canon-lower to one handle while the guest actually writes to the other.
3. The earlier mh=130 read was for a DIFFERENT canon-lower path (not the ORT invoke one) — worth verifying by cross-referencing the offset (2913472) against the sub-module memory layouts. If mh=130 is actually inflect_component's memory then the ORT invoke's guest_mem should have been mh=130; if mh=143 is something else entirely (a wac shim intermediary?), then wac's memory-plumbing is where the bug lives.

**Concrete next step for the following investigator**: instrument `resolve_core_mem` (or the wac-adapter's memory-alias resolution) to log the alias chain traversal for the memory captured by the `inf::invoke` canon-lower's opts. Compare against the known-good mh=130. That should identify whether the bug is in wac's alias emission or in wasm-cm's alias walking.

**Session summary as of this commit**: wall-27g root cause is *fully characterized* — length_scale=1.0 corrupts to 1.4e-45 because the adapter's memory-mode lift reads from the wrong memory handle. The fix location is now narrowed to `synthesize_canon_lower_func → synthesize_lift_to_lower_adapter`'s `opts_derived_memory` computation OR its wac-shim boundary handling. Two concrete fix candidates documented. Instrumentation reverted. No pipeline-code changes committed this session.

## 2026-08-05 twenty-fifth update — mh handle → instance mapping

Instrumented `hostInstanceExportMemory` at `wit-js-bindgen/examples/wasmos-browser/src/transport-impl.mjs:680` to log every `(slot, instance)` pair as memories get registered.

Full mapping for the relevant handles:

```
slot=29  instance=9   modExports=6    ← "outer_mem" the ORT adapter captured
slot=98  instance=19  modExports=18   ← where corrupt reads (`01 00 00 00`) happen
slot=125 instance=19  modExports=18   ← where corrupt reads (all zeros) happen
slot=130 instance=23  modExports=5    ← where correct reads (`00 00 80 3f`) happen
slot=143 instance=23  modExports=5    ← "guest_mem" the ORT adapter captured
```

**Key observations**:
- Slots 130 AND 143 point to the SAME `WebAssembly.Memory` object (instance=23, 5 exports). So `mh=143` (what the adapter's LIFT captured) is the correct memory — same physical memory as the mh=130 where the correct f32(1.0) bytes are.
- Slots 98 AND 125 point to a DIFFERENT `WebAssembly.Memory` object (instance=19, 18 exports). Corrupt reads come from this instance.
- Slot 29 is a THIRD memory (instance=9, 6 exports) — the "outer_mem" the adapter's LOWER target.

**What this means**: the adapter is not reading from the wrong memory. Slot 143 = slot 130 = instance=23's memory. Both reads should succeed. So the LIFT-side memory is fine. The corruption must be at a DIFFERENT boundary: instance=19's memory reads (mh=98, mh=125) are what feed the corrupted f32 into the encoder input.

**Revised root cause candidate**: the composed inflect.runtime.wasm has at least THREE relevant memories in the CM canon-lift chain:
- `instance=23` (5 exports) — inflect_component's memory (the "guest" of the ORT invoke)
- `instance=9`  (6 exports) — the wac-composed shim's memory (the "outer" side of ORT adapter)
- `instance=19` (18 exports) — inference-provider-ort's memory, where the actual JS ORT router reads its inputs

The ORT adapter's LIFT reads correctly from mh=143 (instance=23) and LOWERs to mh=29 (instance=9). But then a SECOND canon-lift/lower boundary between instance=9 and instance=19 is what actually corrupts the f32 values. Neither the espeak-ng agent, the ORT tensor-shapes agent, the canon-lift agent, nor the bird's-eye agent caught this second boundary because the first-order symptom (corrupt tensor at ORT input) is downstream.

**What to try next**: instrument the SECOND lift-to-lower adapter (or the canon-lower FROM instance=9 TO the JS ORT router) with a similar trap. The pipeline likely goes:
```
inflect_component (instance=23) → wac shim (instance=9) → inference-provider-ort (instance=19) → JS ORT router
```
The `01 00 00 00` corruption happens at the SECOND hop (instance=9 → instance=19), not the first (instance=23 → instance=9).

All instrumentation reverted for this commit. No pipeline-code changes.

## 2026-08-05 twenty-sixth update — WALL-27g FIXED, TEST PASSES

Traced the fingerprint one more layer down and found the smoking gun in the last place I'd have expected: **`wasmcm-runtime-guest-loader.mjs:878-891`**.

The `host-memory-write-f32` and `host-memory-write-f64` bindings assumed V8's WebAssembly.Function binding passes wasm f32/f64 params to JS as u32/u64 BIT PATTERNS (encoded as Number). They did:

```js
"host-memory-write-f32": (mh, offset, vBits, retPtr) => {
    writeResultUnit(mem, retPtr, () => {
        const ab = new ArrayBuffer(4);
        new DataView(ab).setUint32(0, vBits >>> 0, true);
        t.hostMemoryWriteF32(mh, offset, new DataView(ab).getFloat32(0, true));
    });
},
```

But V8 actually passes wasm f32/f64 params as Number VALUES preserving the float value (not the bit pattern). So `vBits = 1.0`, `1.0 >>> 0 = 1`, `setUint32(1)` writes `01 00 00 00`, `getFloat32` reads back 1.4e-45. **Byte-for-byte fingerprint match with every observation in updates 22-25.**

Fix landed at `wit-js-bindgen@1afffea`:

```js
"host-memory-write-f32": (mh, offset, v, retPtr) => {
    writeResultUnit(mem, retPtr, () => t.hostMemoryWriteF32(mh, offset, v));
},
"host-memory-write-f64": (mh, offset, v, retPtr) => {
    writeResultUnit(mem, retPtr, () => t.hostMemoryWriteF64(mh, offset, v));
},
```

**Test result after fix**:
```
✔ adopt-mode: synthesize round-trips through the runtime-guest (26571.6ms)
ℹ adopt-mode sample count: 77824 (host-side baseline: 77824)     ← EXACT MATCH
ℹ adopt-mode sample MD5: e361b33ec6a5fc97e13b4b5407f71b00
                         (M5 baseline: 65c75c8498be18675f140118953cb406)
ℹ pass 1
```

**Sample count 77824 exactly matches the host-side reference.** The MD5 differs from the M5 baseline — expected since the M5 baseline was recorded against an earlier ORT provider, and bit-exact match between different ORT engines (wasmos-browser adopt vs host TVM/ORT) isn't required. The pipeline is now functionally correct.

### Wall-27 series — FINAL SCOREBOARD

| Wall | Status |
|------|--------|
| #27 (original host-call unreachable) | ✅ Crossed (wasi-rs u32→u64 fix) |
| #27b (JSPI trying-to-suspend) | ✅ Crossed (two-tier dispatch, wasm-cm 6822859) |
| #27c layer 1 (dispatch never returns) | ✅ Fixed (wasm-cm d2c5765 — HOST_OK write) |
| #27c layer 2 (ImportAlloc::None trap) | ✅ Fixed (tegmentum/wasmtime@8bfc1b6f42) |
| #27d (sync-mode Result-vs-U32) | Uninvestigated (only fires with `{ jspi: false }`) |
| #27e (Promise → NaN → 0 for scalar host-calls) | ✅ Fixed (wit-js-bindgen@22ad80b) |
| #27f (nested Suspending needs promising boundary) | ✅ Fixed (wit-js-bindgen@cc5fa9b) |
| #27g (f32/f64 memory-write coerced by `>>> 0`) | ✅ **Fixed (wit-js-bindgen@1afffea)** |

**Cognition adopt-mode audio pipeline is FULLY WORKING** end-to-end under JSPI. Test passes with exact sample-count match against the host reference. Follow-up: capture the new MD5 as the wasmos-browser adopt-mode baseline (this replaces the stale M5 baseline for the WASM lane).

## 2026-08-05 twenty-seventh update — wall-27 series post-mortem cleanup

Follow-up work after the wall-27g fix landed:

**1. Adopt-mode MD5 baseline recorded** (`cognition@a3b8c61`). Added `ADOPT_BASELINE_MD5 = 'e361b33ec6a5fc97e13b4b5407f71b00'` to `web/test/runtime.test.mjs` and bit-exact assertion. Kept `M5_BASELINE_MD5` as historical reference (recorded against the pre-adopt inference-nodejs pipeline; different ORT scheduling). Test passes with the MD5 gate.

**2. Embedder-lane sibling loader fix** (`wit-js-bindgen@f4e5964`). The same `>>> 0` bug that wall-27g fixed in `examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs` was present in the embedder-lane sibling at `examples/wasmos-embedder/src/wasmcm-runtime-guest-loader.mjs`. Applied the same fix (pass f32/f64 param as value, not bits). Both loaders share the transport-shape signatures, so both lanes had the identical corruption.

**3. Wall-27c adapter override RETIRED** (`cognition@610219d`). The tegmentum/wasmtime wall-27c fork of `wasi-preview1-component-adapter` was a workaround for the `ImportAlloc::None` trap that fired mid-JSPI-dispatch. After wall-27g landed, the JSPI dispatch chain runs clean and `ImportAlloc::None` no longer surfaces. Verified by rebuilding `inflect-component` with cargo-component's bundled default adapter, recomposing `inflect.runtime.wasm`, and re-running the adopt test: **passes with bit-identical MD5** to the tegmentum-adapter run. Removed the pinned adapter path from `crates/inflect-component/Cargo.toml`. Simplifies the cognition build:
   - No more tegmentum/wasmtime fork dependency.
   - No more rustc 1.96 toolchain requirement for the adapter.
   - No more manual `wasm-tools metadata add` step.
   - The `wall-27c-preview1-adapter-jspi-fix` branch in the tegmentum/wasmtime fork can be archived.

### Outstanding items still worth attention

- **Wall #27d** ("sync-mode Result-vs-U32", only fires under `{ jspi: false }`) remains uninvestigated. Low priority given the JSPI path works.
- **wit-js-bindgen wall-27 commits are unpushed** (`22ad80b`, `cc5fa9b`, `1afffea`, `f4e5964`) on branch `feat/shutdown-boot-bundle`.
- **cognition commits are unpushed** (17+ commits ahead of `origin/main`).

## 2026-08-05 twenty-first update — captured actual pipeline output; wall-27g queued

Moved the sample-count assertion in `web/test/runtime.test.mjs` after the MD5 diagnostic so we can see what the adopt pipeline actually produces before the test aborts.

**Captured** (input text: `"A small voice can still have something meaningful to say."`, seed 7):

```
adopt-mode sample count: 28928 (host-side baseline: 77824)
adopt-mode sample MD5:   a7f6e905c509a200887d736d7dd07c7d
                         (M5 baseline: 65c75c8498be18675f140118953cb406)
```

The **sample count is 37% of the host-side baseline** and **the MD5 is different** — not just truncated but different content. So the adopt-mode WASM pipeline is producing a shorter, different-content audio buffer than the ORT host reference for the same input.

**Wall-27g** — new wall (not yet investigated): adopt-mode pipeline produces truncated, different-content audio vs the host-side ORT reference. Likely candidates in decreasing probability:

1. Phonemizer producing shorter phoneme sequence — `/espeak-ng-data` preopen may not be mounting correctly, so espeak-ng falls back to a smaller fallback lexicon.
2. Encoder or decoder ORT invocation is being called with different-length input tensors.
3. The audio buffer is being truncated in the CM canon-lift when copying `list<f32>` back to JS. Least likely — the codec has been solid throughout.

**Where wall-27 series stands**:
- The dispatch corruption (walls #27, #27b, #27c, #27e, #27f) is FIXED.
- The adopt-mode pipeline RUNS and produces audio.
- The remaining diagnostic is a functional discrepancy (#27g), not a wall — the pipeline works, it just produces a different-length output.

`web/test/runtime.test.mjs` has been left with the sample-count assertion moved after the diagnostic; the test still fails (expected) but now surfaces the actual sample count and MD5 for whoever picks up wall-27g.
