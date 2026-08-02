# Phase 1 Session Notes

State of the WasmOS–Elena Reactive UI Integration.

**Session 13 update (2026-08-02) — COUNTER WORKS END-TO-END:** The
parser-level type-resolution fix (path #1 from the earlier
diagnosis) landed in wasm-cm. `node packages/browser/src/spike.mjs`
now runs cleanly through the full lifecycle:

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

Fix: in `wasmcm-runtime/src/lib.rs`, `build_resource_id_index` and
`instantiate_with_ref_imports` now accept an optional
`ParentInstantiationContext`. When a nested component (the
wit-bindgen 0.60 shim-component) is instantiated, its
`SharedResourceRegistry` is shared (`Arc::clone`) with the outer's,
and its `type_idx_to_id` entries for `Origin::Import`-flavoured
resource types map to the outer's real `ResourceId` — not to a
synthetic `component_scope=u32::MAX` id. Method self-args lowered
via the shim now hit the SAME `ResourceTable` the guest's
`resource.new` populates. All 73 wasmcm-runtime tests still pass.

**Session 3+ update (2026-08-02):** wasm-cm gained (in order):
- tier-B task-id-keyed context store on `AsyncTaskTable` (commit `cf5080a`)
- M12e-alpha callback-return decode + per-instance wake queue (`06dffb4`)
- nested-reentry hardening for begin_task via depth counter (`a421e30`)
- JSPI-safe TRACE ring + wasmcm_trace_dump export (`ed812ae`)

All landed regression-clean in wasmtime (73 wasmcm-runtime tests +
all binaries green). The trace ring was the diagnostic breakthrough —
see "Current wall" for the concrete evidence it produced.

Path 1a (narrow the counter's async mount body) was falsified:
wit-bindgen 0.60 wraps EVERY async-fn body in a task-machine that
yields once, regardless of content.

Path 1c (sync-WIT downgrade) was PARTIAL: it makes mount succeed but
uncovers a wasm-cm-side resource-handle marshalling bug (see the
path-1c note below).

Path 1b (M12e-alpha decode + wake queue) landed the runtime-side
event loop but the elena-wasm counter's async mount still traps at
the pre-tier-B PC. Panic-instrumentation on the synthesized
`canon.context.get` trampoline did NOT surface in the browser trap
log, meaning the counter's `(import "$root" "[context-get-0]")` is
not actually being routed through the trampoline in the
runtime-guest.wasm-in-browser path — a resolution-shape issue
upstream of what tier-B/M12e-alpha can fix. See §"Current wall".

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

## Current wall (session 3+ close — GROUND TRUTH)

**§15.9 JSPI-safe trace ring landed** (wasm-cm commit `ed812ae`):
static ring in wasm-cm, `wasmcm_trace_dump(ptr, len)` export in
runtime-guest, `LiveInstance.dumpTrace()` in the browser package,
spike prints entries post-panic. Trace of the counter mount call
(session 3):

```
[#0] BEGIN  task=1 slot=1 value=0x0        ← begin_task, fresh alloc
[#1] GET-en task=0 slot=0 value=0x0        ← trampoline entry
[#2] GET    task=1 slot=0 value=0x0        ← in-store read (empty)
[#3] GET-ret task=0 slot=0 value=0x0       ← return 0 (start_task's null-assert passes)
[#4] SET-en task=0 slot=0 value=0x110180   ← trampoline entry
[#5] SET    task=1 slot=0 value=0x110180   ← in-store write
[#6] GET-en task=0 slot=0 value=0x0        ← 2nd get trampoline entry
[#7] GET    task=1 slot=0 value=0x110180   ← in-store returns the pointer we set
[#8] GET-ret task=0 slot=0 value=0x110180  ← return 0x110180 (non-null!)
[#9] END    task=1 slot=0 value=0x0        ← end_task on lift exit
```

**Confirmed:** tier-B storage IS correct. `context.set(0x110180)`
followed by `context.get()` returns 0x110180 faithfully. Task-id is
stable across the whole lift (task=1 throughout). No nested
begin_task. `!state.is_null()` at wit-bindgen-rt-0.44 async_support.rs:390
(and equivalent in wit-bindgen-0.60) MUST pass — state is 0x110180.

**CONFIRMED ROOT CAUSE (session 6 wasm bytecode analysis):**

The panic IS `assert!(!state.is_null())` firing on line 578 —
BECAUSE the guest sees the return value as 0, even though wasm-cm's
trampoline returned 0x110180.

Evidence: `wasm-tools print` on the counter shows callback
(wasm-function[224]) as:

```wasm
call context_get::get       ;; returns from JS import
local.tee 4                 ;; state = returned value
i32.eqz                     ;; 1 if state == 0
br_if 0 (;@1;)              ;; branch to panic block if state == 0
i32.const 0
call context_set::set       ;; would fire only if state != 0 (NEVER DOES)
...
;; @1 end (panic):
i32.const 1055412  ;; ptr to "assertion failed: !state.is_null()"
i32.const 34       ;; strlen
i32.const 1055448  ;; caller location
call panicking::panic
unreachable         ;; ← PC 0x10989
```

Trace op #8 (GET-ret 0x110180) proves wasm-cm's trampoline RETURNS
0x110180 to JS. Bytecode + trap PC prove the guest SEES 0. Something
between JS and wasm zeros the value.

**The bug: JSPI/Promise mismatch on the wasm import boundary.**
Under JSPI mode, `frec.callable` (the JS binding for the counter's
`[context-get-0]` import) returns a `Promise<value>` (via
`invokeViaCmDispatch` → JSPI-promising-wrapped `dispatchHostCallbackCm`).
The counter's wasm expects a sync i32 return. WebAssembly coerces
the Promise via `Number(promise)` → `NaN` → `0` for i32. Guest
reads 0. `assert!(!state.is_null())` panics.

Attempted fix (`WebAssembly.Suspending(frec.callable)` at
transport-impl.mjs:521) reverted — the fix triggers
`SuspendError: trying to suspend JS frames` because the call chain
between runtime-guest and the counter has intermediate JS frames
(runtime-guest's `host-call` extern → JS → `counterInstance.exports[...]`
→ counter wasm) that block JSPI's suspend propagation.

**Real fix requires**: promising-wrapping the intermediate JS
bridge OR restructuring the invocation path so pure wasm-to-wasm
JSPI suspension is possible. Deep wit-js-bindgen architecture work.

**Actual location.** Between GET-ret (#8) and END (#9), NO further
context ops fire and NO trampoline entry appears. Meaning the panic
fires INSIDE wit-bindgen's `pub unsafe fn callback` body AFTER
`context_get()` returned but BEFORE `context_set(ptr::null_mut())`
runs. Between those in the source is only `assert!(!state.is_null())`
— which we've ruled out.

Working hypothesis: the panic is INSIDE `(*state).callback(event0,
event1, event2)` — which is inlined into wit-bindgen's callback in
the backtrace. Extended trace instrumentation on
waitable-set.{new, poll, wait, drop}, waitable.join, and stream.new
(wasm-cm commit `82ca873`) confirms: **none of these ops fire during
mount**. That falsifies the "leftover waitables from wit_stream::new
in mount body" sub-hypothesis. The panic is not from `!remaining_work`
in the poll loop because `waitables.is_empty()` is trivially true.

**FIX LANDED (session 6+):**

Path 2 variant took hold with a one-line change: in
`~/git/wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs`
line 915, changed the JSPI-mode `registerDispatchHostCallback` from
`async (…) { await rawFn(…) }` to a plain sync callback that invokes
the RAW (non-promising-wrapped) `dispatchHostCallbackCm` export
directly. Result: `invokeViaCmDispatch` in transport-impl.mjs
returns a sync value under JSPI for scalar canon ops, WebAssembly
coerces to i32 correctly, guest sees the real pointer.

Spike run post-fix (2026-08-02):

```
[spike] mountView OK — viewId=
[spike] metadata: id= applicationInstance=counter-app- version=0 placement=browser
[spike] snapshot: version=0 rootId=counter:root nodeCount=5
[spike] initial counter value: '0'
```

Mount + metadata + snapshot all succeed. Snapshot returns a real
5-node tree with the counter's display text ("0"). Second fix:
wasm-cm commit `44680cc` changes `ResourceCtx::wire_of` to return
the REP (guest's internal rep value) instead of the opaque host
handle — path 1c's diagnosis, empirically confirmed once the JSPI
Promise wall was cleared.

**IMPORTANT interaction (session 7):** upstream wit-js-bindgen commit
`34544ce fix(wasmos-browser): wrap "callback" kind bindings in
WebAssembly.Suspending` lands the "wrap frec.callable in Suspending"
approach — same idea I tried and reverted earlier this cycle. That
commit alone REGRESSES the working state: Suspending fires
SuspendError even for sync callables when the caller isn't in a
promising root, and the runtime-guest→counter bridge has
intermediate JS frames that break the promising chain. The correct
approach is my sync-dispatch bypass (loader.mjs line 915) — which
makes `frec.callable` return sync so Suspending-or-not, the value
passes through cleanly. To make the elena-wasm demo work with
current upstream wit-js-bindgen, revert `34544ce` locally OR keep
BOTH fixes (revert Suspending wrap + apply sync-dispatch bypass in
loader.mjs). Ships the sync-lift methods
on `view-session` (metadata, snapshot). Two follow-up walls remain:

1. **`command` (async fn method) traps with
   `RuntimeError: table index is out of bounds`** at
   `wasm-function[126]:0x7aa0` inside the counter's
   `__export_method_view_session_command_cabi`. Stack shows it's
   through `TaskState::callback → FuturesUnordered::poll_next`.
   Likely a `call_indirect(0)` on a bad function-table index.

2. **Empty `view_id` in metadata + `version=0` even after setting
   `Cell::new(0xDEAD_BEEF_u64)` sentinel** — session-7 diagnostic
   confirmed metadata reads from ZEROED memory, not the actual
   CounterSession that mount created. Both walls #1 and #2 are
   likely the same root cause: the rep passed to the guest for
   `borrow<view-session>` isn't the address of the guest's real
   Box<CounterSession>. Guest dereferences → reads zeros → all
   fields empty → command's `call_indirect(0)` traps because
   the StreamWriter/RefCell vtable pointers inside the zeroed
   struct are 0.

   `wire_of` was already fixed to return the rep (44680cc), but
   the rep-to-CounterSession mapping in wit-bindgen 0.60's guest
   code appears to expect something wasm-cm isn't storing right.
   Attempted `resource.new` fix (return the minted handle instead
   of echoing the input rep) — reverted because it changed guest
   behavior in a way I couldn't fully verify without more time.

   **Session-8 diagnosis (wasm-cm `dfb0144`):** trace-instrumented
   `resource.new` + `resource.rep` trampolines. Full mount+command
   trace pinned the root cause:

```
[#13] RES-new  task=45 slot=0 value=0x1101c0   ← guest passes rep=0x1101c0
[#14] RES-h    task=45 slot=0 value=0x1101c0   ← handle=0 minted for rep
...NO RES-rep entries during command...
```

   **CORRECTION mid-session-8:** the initial "wit-bindgen uses
   arg-buffer memory" diagnosis was WRONG. Reading
   `wit-bindgen-rust-0.36.0/src/interface.rs` line 1957 shows the
   generator DOES use `Box::into_raw(Box::new(val))`. Address-range
   overlap with `cabi_realloc` results just means both use the
   same dlmalloc heap — nothing more.

   Added `resource.drop` trace op 22 (wasm-cm `32c8f47`). Result:
   **NO RES-drop entries during command**. The Box is not being
   freed via canon.resource.drop.

   Also: `Borrow::get<T>()` at wit-bindgen-rust 0.36 line 2047-2048
   does `(*ptr).as_ref().unwrap()`. `unwrap()` on `None` would
   panic (visible in trap output). We don't see that panic — so
   the Option's `Some` discriminant IS still present at the rep
   address. Only the INNER `CounterSession` fields are zero.

   That's an unusual state: `Box<Some(zeroed_CounterSession)>`.
   Consistent with either (a) some machinery zeroed the fields
   in-place after the Box was allocated, or (b) the Box's memory
   was allocated Some(uninit) and the field-populate pass never
   ran or wrote to a different location.

   **Real root cause: unknown.** Testable next-session hypotheses:
   - `wit-bindgen` 0.60 async-lift wrapper doesn't correctly
     complete the Box's field initialization under the JSPI path
   - dlmalloc double-allocates the same address for cabi_realloc
     arg scratch AND for Box::new; arg cleanup zeroes the Box
   - The traced rep 0x1101c0 isn't what the guest dereferences
     when methods are called (some downstream pointer recomputation)

**Session-9 result: hypothesis 3 CONFIRMED.**

Modified counter's `metadata()` to return `SELF={self as *const _}`
in view_id and `VID_ADDR / VID_LEN / VID_PTR` in
application_instance. Spike output:

```
metadata: id=SELF=0x1 applicationInstance=VID_ADDR=0x31 VID_LEN=0 VID_PTR=0x0
```

The guest sees `self` at address **`0x1`** — the raw host handle,
NOT the traced `RES-new rep=0x1101c0`. Some lowering path passes
the raw handle=1 straight from JS host frame to guest arg
without going through wire_of.

Traced additional wire_of/wire_of_by_id paths (wasm-cm `42105f2`,
ops 23-26). **None fire during metadata's call.** Ruled-out paths:
`lower_flat_value`, `plan::lower_via_plan`, and
`wire_of_by_id`'s WALL-17 escape.

The bypass site is unpinned — some other lowering in
`call_export_core` handles method args (borrow arg specifically)
without translating rep vs handle. Whichever path it is, fixing
it (call wire_of, pass rep instead of handle) should close both
remaining walls at once — view_id would show "counter-1", and
command's `call_indirect` would dispatch via valid vtable pointers.

Counter's `metadata()` still returns SELF={addr} as its view_id
(the diagnostic surface). Revert to `self.view_id.clone()` after
the underlying bypass is fixed.

**Session-10 result: bypass site definitively pinned.**

Added wasm-cm trace ops 27-30 (commit `00a0855`):
- op 27 fires with `task=22 (TAG_BORROW) slot=1 value=0x1` for
  every metadata call — confirms `call_export_core` receives
  arg[0] as `ComponentValue::Borrow(1)`. Good.
- op 28 fires with `task=172 value=0xFFFFFFFE` — **`wire_of`'s
  imported-scope early-return path (line 519) fires**. The
  host-facing TypeIdx 172 resolves to a synthetic imported id
  (`component_scope == u32::MAX`).
- op 30 (attempted search-all-tables fallback) does NOT fire —
  meaning handle=1 exists nowhere in wasm-cm's outer tables.
  So `adopt_wire_handle_by_ty` on the mount return ALSO took the
  imported-scope early-return and never stored the resource.

The RES-new trace (op 19) shows the guest's own resource.new
stored under **TypeIdx 45** — a different type-idx than 172. Both
refer to the same view-session, but wasm-cm's type-idx→id
resolution produces different ids for guest-defined vs.
host-facing views of the same resource.

**Real fix requires one of:**

1. Fix the type-idx→resource-id resolution so a guest-exported
   resource's host-facing TypeIdx (172) resolves to the same
   id as the guest-facing TypeIdx (45), not to imported-scope
   u32::MAX.
2. Have `adopt_wire_handle_by_ty` on guest-return of `own<T>`
   store the entry under a real accessible id (skip the imported
   early-return for guest-defined types), so wire_of can look
   it up.

Either fix would make `wire_of(handle=1)` return `rep=0x1101c0`,
and command's `call_indirect` would dispatch through valid vtable
pointers. Both walls would close.

**Session-11: further narrowed — WRONG REGISTRY.**

Added wasm-cm trace ops 31 (n_tables) and 33 (per-table live entry
scan). Result:

```
[#31] WIRE-scan task=172 slot=1 value=0x1    ← n_tables = 1
                                              (only one table in scanned registry)
```

Brute-force scan of handles 0..=8 in that one table fires ZERO
`op 33` hits. The table is either empty or all its entries have
generation bits that plain `pack_handle(slot, 0)` doesn't match.

Yet `RES-new task=45 slot=0 value=0x1101c0` (op 14) shows the
guest's `resource.new` DID successfully store an entry with
handle=0 rep=0x1101c0 via the SAME `reg.new_own` API. Same registry
NAME (`reg`), but different registry INSTANCE.

**Definitive root cause:** the two operations run against different
`SharedResourceRegistry` instances. The counter's mount body runs
inside a guest-scope RuntimeInstance whose registry has the entry.
The host-facing wire_of for method args uses a different
RuntimeInstance (outer or nested-shim) whose registry has the
"imported" TypeIdx→id map but no actual resource table entries.

**Real fix requires:** walking the component's instance graph to
find which SharedResourceRegistry actually owns the guest-defined
view-session resource, then routing wire_of there instead of the
imported-scope pass-through. This is deeper architectural work in
wasm-cm's cross-instance resource-handle marshalling — probably
touches `instantiate_with_ref_imports` and the shared-registry
Arc-threading pattern.

Session-11 leaves the diagnostic ops (27-33) in place. Local
counter diag also stays (SELF=... in view_id) as a fast signal
for whether the fix worked in future sessions.

**Session-12 result: architectural scoping of the fix.**

Read the §15.7 Arc-sharing pattern for AsyncTaskTable and traced
the parallel for `SharedResourceRegistry`:

- `SharedResourceRegistry` is created **fresh per RuntimeInstance**
  at `lib.rs:2394` — inside `instantiate_with_ref_imports`. Each
  nested (shim) instance gets its own registry with its own
  `type_idx_to_id`, `tables`, `owner`, etc.
- `async_task` is shared via `Arc::clone(&self.async_task)` at
  `lib.rs:3102` — that's the §15.7 fix pattern.

Naïve "Arc-clone the outer's resources into nested" doesn't fix
the wall: the `type_idx_to_id` map is per-instance, so even with
shared tables, TypeIdx 172 (host-facing method self-arg) still
resolves to imported-scope in the host-facing instance's map, and
the imported-scope early-return still fires.

**Real fix requires one of:**

1. **Parser-level type-resolution fix**: When wasmcm-parser
   builds `type_idx_to_id`, method self-arg TypeIdx (172) should
   resolve to the same id as the guest-side resource declaration
   TypeIdx (45), not to imported-scope u32::MAX. This is a
   wasmcm-parser change — the `type_idx_to_id` for method self-
   args on guest-EXPORTED resources should point at the real
   guest-scope id.

2. **Runtime cross-registry lookup**: Thread a
   `parent_resources: Weak<Mutex<SharedResourceRegistry>>` into
   nested RuntimeInstances. On the imported-scope early-return
   in wire_of, walk the parent chain looking for a matching
   type-id in any parent's `type_idx_to_id` and then use that
   parent's table.

3. **Adopt-time promotion**: When `adopt_wire_handle_by_ty` hits
   an imported-scope id but the wire value is a valid rep from
   a nested instance, promote the entry into the outer instance's
   registry under a real host-scope id. Requires the outer to
   know which nested instance owns the resource.

All three are substantial architectural work (days, per the
original session-3 estimate for M12e-tier-A). Session-11 traced
enough to make any of them concretely designable in a future
sitting.

**Cumulative diagnostic infrastructure landed** across sessions
8-12 (wasm-cm commits `dfb0144`, `44680cc`, `32c8f47`, `42105f2`,
`00a0855`, `d66b0bb`): trace ops 18-33 covering resource.{new,
rep, drop}, wire_of {enter, returning, imported/no-table
escapes, per-table live scan, n_tables}, call_export_core arg
kind. Anyone taking up the fix in a future session has enough
observability to verify progress at each step.

**Fix paths (session 9+):**

1. **Sync-WIT downgrade** (path 1c from session-3 fanout) —
   sidesteps the whole async-lift path where the field-zeroing
   happens. Drops `async` from the WIT so wit-bindgen doesn't
   generate the async-lift wrapper at all. Path 1c worktree
   preserved at `.claude/worktrees/agent-a0bfb055872aa9d68/`.
   Fastest to a shipped demo. Ships regardless of what the actual
   async-lift bug is.

2. **Deep-dive wit-bindgen 0.60 async-lift codegen.** Trace the
   compiled counter's `[async-lift]#mount` at wasm-function[104]
   to see the exact sequence of memory writes between
   `resource.new(rep=0x1101c0)` and mount's return. Compare against
   what wit-bindgen 0.60 generates for a sync fn that returns the
   same resource — the delta pinpoints the bug.

3. **Test with a non-async fn variant** — clone the reactive-view
   WIT with a `sync-mount: func(...)` alongside `async mount:`,
   compare rep-content behavior. If sync works, confirms async-lift
   is the differentiator and localizes the fix to that codegen path.

**Uncommitted:** the wit-js-bindgen loader.mjs change is local
(~5 LOC). Considered a workaround; a proper wit-js-bindgen fix
would maintain the raw sync path for scalar ops while preserving
the promising wrap for ops that legitimately yield. Documented in
wit-js-bindgen loader.mjs comment at line 891.

Historical (pre-trace) hypotheses retracted. All mitigations are
known-correct in the in-process wasmtime test path (all wasmcm-runtime
binaries green, 70+ tests including 6 tier-B and 5 wake-queue tests).

**What the wire actually shows.** A JS-side log added to
`invokeViaCmDispatch` (temporary; reverted) captured the three canon
calls the counter makes during mount before the panic:

- Call 1: cbId=1 (context.get; 0 args) → returns
- Call 2: cbId=2 (context.set; 1 u64 arg) → returns
- Call 3: cbId=1 (context.get again) → panic before Call 4

Corresponding wit-bindgen 0.60 sequence:

```rust
// [async-lift]#mount inlines start_task + callback:
let state = Box::new(TaskState::new(user_future));   // guest allocs FutureState
assert!(context_get().is_null());                     // Call 1 → assert passes
context_set(state.cast());                            // Call 2
// inline: callback(EVENT_NONE, 0, 0)
let state = context_get().cast::<TaskState>();        // Call 3
assert!(!state.is_null());                            // PANIC HERE
```

The mount body reaches Call 3, so tier-B's set→get round-trip on the
same task apparently returns 0 instead of the pointer stashed by
Call 2. That is what would trigger `assert!(!state.is_null())`.

**Where the diagnostic broke down.** JS-side logs of the Promise-
resolved return bytes read stale wasm memory — the buffer view gets
reused between JSPI resumes, so return bytes captured after the
panic show later state, not the value the guest actually observed.
Confirming set→get round-trip needs instrumentation that survives
JSPI (e.g. wasm-cm writes diagnostic bytes to a fixed guest-memory
address the JS host reads synchronously).

**Working hypothesis.** Under JSPI, `context.set(state)` on Call 2
and `context.get()` on Call 3 may not share the same `current_task`
inside `AsyncTaskTable`. Something between the two suspend/resume
boundaries either mutates `current_task` or the two calls dispatch
through different Runtime instances. Tier-B assumes single-task
in flight per Runtime (documented in §15.8) — if JSPI causes a
nested `call_export_async_core` entry between Call 2 and Call 3,
the release-mode `debug_assert!` in `begin_task` would be silently
elided and current_task would flip to a fresh id with empty context.

**Diagnostic path for next session:**

1. Add a diagnostic-memory buffer in runtime-guest.wasm that
   `context.set`/`context.get` write a trace-log entry to
   `(task_id, slot, value, op)` and export a JS-visible reader.
2. Run the spike; dump the buffer after the trap. This will show:
   - Are set and get keyed by the same task_id?
   - Does begin_task fire between them?
3. If task_id differs: fix `begin_task` to not silently allocate
   when a task is in flight (return existing id or trap loudly).
4. If task_id is the same but get still returns 0: the bug is in
   set/get's TaskEntry lookup or storage — audit `AsyncTaskTable::tasks`.

## Historical trap diagnosis (retracted)

Session 2's initial diagnosis pointed at `waitable_set.as_ref().unwrap()`
in `async_support.rs:211`. Path 1b's research report flagged this as
"best guess" and predicted the true trap might be earlier. The wire
evidence above pins the trap at line 578 (`assert!(!state.is_null())`
in callback), not at the poll path. Retracted.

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

- **wasm-cm branch `m12c-follow-up`, commit `06dffb4`**
  (`feat(runtime): M12e-alpha callback decode + per-instance wake queue`)
  — 2 files, +316/-47. Decodes wit-bindgen 0.44's CALLBACK_CODE_EXIT/
  YIELD/WAIT/POLL from the callback return; adds a per-instance
  `BTreeMap<u32 set, VecDeque<(ordinal, waitable, code)>>` wake queue
  drained by the loop and populated by `fire_wake_on_sets`. Documented
  in `docs/m12c-call-export-async-lift.md` §15.9.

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

## Remaining walls to a working browser demo (session 2 close)

1. **canon.context.get resolution in runtime-guest.wasm-in-browser**
   (new wall discovered while investigating M12e-alpha). The
   counter's `[context-get-0]` import (backed by `canon context.get
   i32 0` re-exported through a `core instance $$root`) does not
   appear to route through wasm-cm's synthesized trampoline in the
   browser-instantiate path — see "Current wall" for evidence.
   Blocks the async WIT path entirely; the tier-B / M12e-alpha work
   sits behind this wall.

2. **1c PARTIAL alternative: wire_of resource-handle bug**. If the
   sync-WIT downgrade path is chosen instead, mount succeeds and the
   next wall is `wasmcm-runtime/src/marshal.rs::ResourceCtx::wire_of`
   returning `handle.as_u32()` (0) instead of the resource's rep
   (per path-1c agent's finding — see the 1c worktree). ~5 LOC fix
   in wasm-cm. From that point the counter's method calls (metadata,
   snapshot, command) proceed.

3. **Step 7** (example wiring + Playwright test) — blocked on (1)
   OR (2) depending on which path is chosen.

4. **`packages/protocol/src/generated/`** — regenerated on any WIT
   change via `just gen-protocol`. Currently checked in and up to
   date with the merged single-interface WIT.

## Next-session starting points

- Run `node packages/browser/src/spike.mjs` to see the current
  canon.context.get routing wall.
- `cd ~/git/wasm-cm && git checkout m12c-follow-up && cargo test -p
  wasmcm-runtime` — full crate test suite green, our upstream
  contributions (M12c/M12d + tier-B + M12e-alpha).
- **Investigation on the async path.** Follow §"Current wall"'s
  diagnostic path — dump runtime-guest's host-func table at
  instantiate time to confirm whether the counter's `[context-get-0]`
  import is bound to wasm-cm's synthesized trampoline OR is being
  shortcut through a shim.
- **If choosing the pragmatic sync-WIT path:** the 1c agent's worktree
  at `.claude/worktrees/agent-a0bfb055872aa9d68/` has the full
  elena-wasm-side patch (WIT + regenerated protocol bindings + sync
  fn mount/command + poll-patch + browser TS shim). Integrate that
  onto main, then land ~5 LOC in
  `wasm-cm/crates/wasmcm-runtime/src/marshal.rs::ResourceCtx::wire_of`
  to fix the resource-handle rep vs handle bug the 1c agent
  identified. From that point the full flow (mount → metadata →
  snapshot → command → snapshot → detach) should complete.

## Task list at close (session 2)

28 tasks tracked (session 1 + tier-B follow-up + M12e-alpha follow-up).
All completed except:
- #5 (end-to-end verification) — BLOCKED on the canon.context.get
  routing wall (see "Current wall").
- #17 (JS host task-id preservation) — deleted as falsified by task
  #14's audit.
- #19–#24 (tier-B track) — completed in session 2.
- #25–#28 (M12e-alpha + hygiene track) — completed in session 2.

## Alternative path considered ~10 times but not taken

Sync-WIT downgrade — dropping `async` and `stream` from the WIT to fit
wasm-cm's current milestone-complete surface. Would ship Phase 1 in
~2 hours with a fully working end-to-end demo. Deferred each time in
favor of pushing on the async path. The upstream contributions to
wasm-cm (M12c/M12d in session 1 + tier-B in session 2) remain valid
whichever path resumes next session.
