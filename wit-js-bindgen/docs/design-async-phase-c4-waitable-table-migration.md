# Phase C — C4 waitable table migration (distilled)

Scope-focused excerpt from `docs/design-async-phase-c.md` for the C4 PR.
Cross-links back to the parent doc where amendments live.

## Goal

Add scheduler-owned **endpoint tables** and **endpoint methods** for
future/stream/error-context surfaces, plus the corresponding scheduler
class methods (`futureNew`, `futureRead`, `futureWrite`,
`futureDropReadable`, `futureDropWritable`, `streamNew`, `streamRead`,
`streamWrite`, `streamCancelRead`, `streamCancelWrite`,
`streamDropReadable`, `streamDropWritable`, `errorContextNew`,
`errorContextIncRef`, `errorContextDecRef`). All additive — the
existing `_futureTable` / `_streamTable` / `_errCtxTable` primitives in
`JS_RUNTIME` stay byte-identical so the sync-only invariant holds; the
new endpoint machinery lives entirely in `JS_P3_WAITABLES` (endpoint
tables) and `JS_P3_SCHEDULER` (scheduler methods).

**Wrapper emit sites are NOT touched.** C5a wires wrapper bodies onto
`_scheduler.futureNew` / `_scheduler.futureWrite` / etc. C4 delivers
the surface those wrappers will call.

Per parent `docs/design-async-phase-c.md` §Sequencing:

> **C4 — waitable table migration.** Switch `_futureTable` /
> `_streamTable` semantics from opaque Promise / AsyncIterable to
> scheduler-owned endpoints per §"future<T> and stream<T>". Re-bless
> 40-44 in an intermediate state that swaps table contents but keeps
> the wrapper shape — one shape-diff per fixture, easy to review.

**Design deviation flagged.** The parent design's phrasing implies
mutating `_futureTable` / `_lowerFuture` / `_liftFuture` in-place.
Those live in unconditional `JS_RUNTIME` (Option A choice locked in at
C1 — verified against `src/marshal.rs:116-155` on main and
`tests/expected/03-string-in/w.mjs:122-155` which contain
byte-identical copies). Any in-place mutation would re-bless every
one of the ~60 sync-only fixtures — a direct violation of the
"sync-only worlds: no output change" invariant restated as
"cumulative invariant" at parent §M10. This C4 distilled design
therefore takes the safe additive path: new endpoint machinery in
gated `JS_P3_WAITABLES` + `JS_P3_SCHEDULER`, legacy primitives
untouched. Wrapper migration lands at C5a where the wrapper shape
itself changes anyway.

## Baseline

- Baseline: `main` at tip `10a8917 merge(async): Phase C C3 …`
- Depends on: C1 (`JS_P3_WAITABLES` gated prelude) + C3 (`JS_P3_SCHEDULER`
  with `Scheduler` class + `_registerWaitable` / `_lookupWaitable`).
  Both landed on main.

## Actual anchors on main (verify with `rg -n`)

- Legacy primitives in `JS_RUNTIME` (**untouched**) —
  `src/marshal.rs:116-155`
- End of `JS_P3_WAITABLES` const (bridge stub `_bridgeEndpoint`) —
  `src/marshal.rs:~835`
- `class Scheduler` opening — grep for `class Scheduler {` in
  `src/marshal.rs` (post-C3; expect ~L1140)
- `_registerWaitable` / `_lookupWaitable` methods — `src/marshal.rs:1152-1157`
- `_dropWaitable` — grep for `_dropWaitable(idx)` in `src/marshal.rs`
- Layer-1 prelude tests location — `src/emit/mod.rs:~1300` (adjacent
  to `p3_scheduler_prelude_*` tests landed at C3)

## Step 1 — Endpoint tables in `JS_P3_WAITABLES`

Extend `JS_P3_WAITABLES` (currently ends at `src/marshal.rs:835`) with
scheduler-owned endpoint tables and a helper to allocate paired
readable/writable endpoints. These live alongside the existing
`_makeReadableFuture` / `_makeWritableFuture` stubs.

Add at the tail of `JS_P3_WAITABLES` (before the closing `"#;`):

```js
// -----------------------------------------------------------------
// Phase C C4 — scheduler-owned endpoint tables.
//
// Kept separate from the C1 endpoint accessor stubs above. Populated
// and consumed by the scheduler methods in JS_P3_SCHEDULER (this same
// gated prelude group). C5a wires the wrapper emit sites onto these;
// at C4 the tables exist and the scheduler exposes futureNew / read /
// write / drop methods but nothing in wrapper bodies references them.
// -----------------------------------------------------------------

// Endpoint record shapes:
//   Future readable: { kind: WK_FUTURE_READ,  side: "readable", state, pending, elemLift }
//   Future writable: { kind: WK_FUTURE_WRITE, side: "writable", state, pending, elemLower }
//   Stream readable: { kind: WK_STREAM_READ,  side: "readable", state, pendingRead,  elemLift }
//   Stream writable: { kind: WK_STREAM_WRITE, side: "writable", state, pendingWrite, elemLower, closedCode }
// state values: "open" | "closing" | "closed"
// pending / pendingRead / pendingWrite: null or { ptr, cap, resolve }

// Error-context refcount slot: { message: string, refcount: i32 }
// Distinct from _errCtxTable in JS_RUNTIME (which is refcount-less;
// C5a-b will migrate wrapper sites to this refcounted table).

const _errCtxRefcountTable = _makeHandleTable();
```

The endpoint records themselves live inside the scheduler's per-instance
`_waitables` handle table (unified table established at C3), NOT in
per-shape side tables. This matches §critique F4 ("one unified
`_waitables` table") and avoids the split-table hazard the parent
design flagged. Only `_errCtxRefcountTable` needs its own module-scope
allocation because error-contexts are not owned by any single
scheduler activation.

## Step 2 — Scheduler endpoint methods in `JS_P3_SCHEDULER`

Extend the `Scheduler` class (opened at C3 in `src/marshal.rs`) with
the P3 endpoint methods. Insert after the existing `_dropWaitable`
method and before `backpressureInc`.

### Future methods

```js
// canon future.new — allocate a paired (readable, writable) endpoint,
// register both under the scheduler's unified _waitables table, and
// return the two handles as a two-element array.
// elemDesc is a { elemLift, elemLower } pair pinned at type-lower time
// by the C5a-emitted wrapper.
futureNew(elemDesc) {
    const rec = {
        state: "open",
        pending: null,             // { ptr, cap, resolve } | null
        peer: null,                // filled below to cross-link ends
        elemLift: elemDesc.elemLift,
        elemLower: elemDesc.elemLower,
    };
    const readable = Object.assign(new Waitable(WK_FUTURE_READ),  { side: "readable", rec });
    const writable = Object.assign(new Waitable(WK_FUTURE_WRITE), { side: "writable", rec });
    readable.peer = writable;
    writable.peer = readable;
    return [
        this._registerWaitable(WK_FUTURE_READ,  readable),
        this._registerWaitable(WK_FUTURE_WRITE, writable),
    ];
}

// canon future.read — reader posts a { ptr, cap } and either takes a
// parked write immediately or parks awaiting one.
futureRead(readHandle, ptr, cap) {
    const w = this._lookupWaitable(readHandle, WK_FUTURE_READ);
    if (w.rec.state === "closed") return Promise.resolve({ code: 0, closed: true });
    // If writer already parked, rendezvous immediately.
    if (w.peer.rec.pending) {
        const src = w.peer.rec.pending;
        w.rec.elemLift(this.memory, src.ptr, ptr);  // copy elem
        const resolveW = src.resolve;
        w.peer.rec.pending = null;
        // Signal the writer's completion and our own.
        w.peer.signal(1);          // EVENT_FUTURE_WRITE payload code=1
        resolveW({ code: 1, closed: false });
        return Promise.resolve({ code: 1, closed: false });
    }
    // Otherwise park.
    return new Promise((resolve) => {
        w.rec.pending = { ptr, cap, resolve };
    });
}

// canon future.write — mirror of futureRead.
futureWrite(writeHandle, ptr, cap) {
    const w = this._lookupWaitable(writeHandle, WK_FUTURE_WRITE);
    if (w.rec.state === "closed") return Promise.resolve({ code: 0, closed: true });
    if (w.peer.rec.pending) {
        const dst = w.peer.rec.pending;
        w.rec.elemLower(this.memory, ptr, dst.ptr);
        const resolveR = dst.resolve;
        w.peer.rec.pending = null;
        w.peer.signal(1);          // EVENT_FUTURE_READ payload code=1
        resolveR({ code: 1, closed: false });
        return Promise.resolve({ code: 1, closed: false });
    }
    return new Promise((resolve) => {
        w.rec.pending = { ptr, cap, resolve };
    });
}

// canon future.drop-readable / drop-writable
futureDropReadable(readHandle) {
    const w = this._lookupWaitable(readHandle, WK_FUTURE_READ);
    w.rec.state = "closed";
    if (w.peer && w.peer.rec.state !== "closed") w.peer.signal(0); // n=0 CLOSED
    this._dropWaitable(readHandle);
}
futureDropWritable(writeHandle) {
    const w = this._lookupWaitable(writeHandle, WK_FUTURE_WRITE);
    w.rec.state = "closed";
    if (w.peer && w.peer.rec.state !== "closed") w.peer.signal(0);
    this._dropWaitable(writeHandle);
}
```

### Stream methods

Structurally identical to the future methods, but with `pendingRead` /
`pendingWrite` per-side and per-call `n` counts. Follow the parent
design's §"Worked example — writable-stream lift" for the rendezvous
model (§F20). No host-side ring buffer; the writer parks until a
matching reader posts.

```js
streamNew(elemDesc) { /* mirror of futureNew, WK_STREAM_READ / WK_STREAM_WRITE */ }
streamRead(readHandle, ptr, cap)  { /* rendezvous match with pendingWrite; return { n, closed } */ }
streamWrite(writeHandle, ptr, n)  { /* rendezvous match with pendingRead; return { n, closed } */ }
streamCancelRead(readHandle)      { /* wake pendingRead with CANCELLED sentinel, keep endpoint alive */ }
streamCancelWrite(writeHandle)    { /* symmetric */ }
streamDropReadable(readHandle)    { /* mirror of futureDropReadable, signal writer with n=0 + CLOSED */ }
streamDropWritable(writeHandle)   { /* mirror of futureDropWritable, signal reader with n=0 + CLOSED */ }
```

### Error-context methods

```js
// canon error-context.new — allocate a fresh refcount=1 entry.
errorContextNew(msg) {
    return _errCtxRefcountTable.insert({ message: String(msg ?? ""), refcount: 1 });
}
// canon error-context.debug-message — read-only accessor.
errorContextDebugMessage(handle) {
    const e = _errCtxRefcountTable.get(handle);
    return e ? e.message : "";
}
// canon error-context.drop — decrement, free at refcount=0.
errorContextDrop(handle) {
    const e = _errCtxRefcountTable.get(handle);
    if (!e) return;
    e.refcount--;
    if (e.refcount <= 0) _errCtxRefcountTable.remove(handle);
}
// Internal (called by wrapper lift/lower at C5a): increment refcount
// when the same handle is duplicated across the wire.
errorContextIncRef(handle) {
    const e = _errCtxRefcountTable.get(handle);
    if (e) e.refcount++;
}
```

## Step 3 — Layer-1 prelude tests

Adjacent to the C3 tests (`src/emit/mod.rs:~1300`), add two tests
locking the new scheduler-endpoint surface presence for fixture-40-shape
and absence for fixture-03-shape.

```rust
#[test]
fn p3_c4_endpoint_methods_present_for_fixture_40_shape() {
    let js = emit_js(/* fixture-40 WIT */ ..., "w");
    // Scheduler methods emitted at C4.
    for needle in [
        "futureNew(elemDesc)",
        "futureRead(readHandle",
        "futureWrite(writeHandle",
        "futureDropReadable(readHandle)",
        "futureDropWritable(writeHandle)",
        "streamNew(elemDesc)",
        "streamRead(readHandle",
        "streamWrite(writeHandle",
        "streamDropReadable(readHandle)",
        "streamDropWritable(writeHandle)",
        "errorContextNew(msg)",
        "errorContextDebugMessage(handle)",
        "errorContextDrop(handle)",
        "errorContextIncRef(handle)",
        "_errCtxRefcountTable = _makeHandleTable()",
        "Phase C C4 — scheduler-owned endpoint tables",
    ] {
        assert!(js.contains(needle),
            "fixture-40-shape emit must contain C4 endpoint marker `{needle}`");
    }
}

#[test]
fn p3_c4_endpoint_methods_absent_for_fixture_03_shape() {
    let js = emit_js(/* fixture-03 WIT */ ..., "w");
    for needle in [
        "futureNew",
        "futureRead",
        "streamNew",
        "streamRead",
        "errorContextNew",
        "_errCtxRefcountTable",
        "Phase C C4",
    ] {
        assert!(!js.contains(needle),
            "sync-only emit must NOT contain C4 endpoint marker `{needle}`");
    }
}
```

## Step 4 — Re-bless the 5 async fixtures

Expected re-bless: only 40/41/42/43/44's `w.mjs`. Each grows with the
Step 1 endpoint-tables block (~15 lines) and the Step 2 scheduler
endpoint-methods block (~200-300 lines added inside the Scheduler
class body). Total per-fixture: ~250-350 additive lines. **No**
`.d.ts` change. **No** wrapper-body change (grep for
`_wasmImports["$root"]["produce"]` and confirm the surrounding lines
match main).

```bash
cd <worktree> && BLESS=1 cargo test --test snapshots
```

Before committing, diff-check that:

1. Only 40-44's `w.mjs` changed.
2. Each diff is wholly additive within the JS_P3_WAITABLES + JS_P3_SCHEDULER
   blocks; no legacy `_lowerFuture` / `_liftFuture` / `_lowerStream` /
   `_liftStream` / `_lowerErrorContext` / `_liftErrorContext` bytes
   changed anywhere.
3. Wrapper bodies inside `instantiate(...)` unchanged.
4. No `.d.ts` changes.
5. No sync-only fixture (00-39, 45-99) changed.

## Step 5 — Sync-only invariant regression check

```bash
cd <worktree> && cargo test --test snapshots
```

Expected: 58/58 pass with no drift. If any sync-only fixture diffs,
C4 has broken the invariant; revert and fix.

## Commits (one per step)

1. `feat(marshal): Phase C C4 Step 1 — _errCtxRefcountTable + endpoint tables comment header in JS_P3_WAITABLES`
2. `feat(marshal): Phase C C4 Step 2 — Scheduler.{futureNew,futureRead,futureWrite,futureDropReadable,futureDropWritable,streamNew,streamRead,streamWrite,streamCancelRead,streamCancelWrite,streamDropReadable,streamDropWritable,errorContextNew,errorContextDebugMessage,errorContextDrop,errorContextIncRef}`
3. `test(emit): Phase C C4 Step 3 — Layer-1 prelude tests locking endpoint-method presence for fixture-40-shape and absence for fixture-03-shape`
4. `test(snapshots): Phase C C4 Step 4 — re-bless 40-44 with additive endpoint tables + scheduler endpoint methods`

## LoC estimate

- Step 1: ~30 lines added (marshal.rs — tables + header comment).
- Step 2: ~200-300 lines added (scheduler endpoint methods).
- Step 3: ~80 lines added (mod.rs tests).
- Step 4: ~1250-1750 lines added across 5 files (~250-350 each).
- Total: ~1600-2200 lines added. If Step 2 actual is >600 LoC, note
  in `unexpected_findings`.

## Out of scope for C4

- Wrapper-body rewire (deferred to C5a). The wrappers keep calling
  legacy `_lowerFuture` / `_liftFuture` at C4.
- Any change to `_futureTable` / `_streamTable` / `_errCtxTable` in
  `JS_RUNTIME`. Those bytes stay identical.
- `.d.ts` changes (deferred to C5a where `SchedulerOptions` and the
  single-return-array unwrap reach the imports contract).
- `$scheduler.drain()` observation method (deferred to C5a per parent
  design §Migration & compat — Public-behaviour break).
- Any CLI surface change.
- Cross-scope trampoline for future/stream (deferred to C6).
- Backpressure queue integration on futureNew/streamNew (deferred to
  C5b — the backpressure counter lives on Scheduler already, but no
  endpoint intake is gated on it at C4).
- Interaction with `_bridgeEndpoint` (still throws per the C1 stub;
  C6's job to implement).

## Pre-release note

Parent design flags a pre-release cut of `0.1.0-p3.1` off the tip of
C4. Since this distilled C4 is a preparation PR (surface added, no
wrappers rewired), the actual "async-lift/lower behavior end-to-end"
milestone doesn't ship until C5a. The `0.1.0-p3.1` tag should either:
(a) shift to the C5a tip, or (b) still tag C4 as an "internal
technology preview" of the surface. Recommend (a); make explicit in
the CHANGELOG entry that accompanies C7.
