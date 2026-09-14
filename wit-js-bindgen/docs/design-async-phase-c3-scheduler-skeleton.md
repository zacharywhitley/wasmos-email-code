# Phase C — C3 scheduler skeleton (distilled)

Scope-focused excerpt from `docs/design-async-phase-c.md` for the C3 PR.
Cross-links back to the parent doc where amendments live.

## Goal

Add a `JS_P3_SCHEDULER` static-JS prelude constant to `src/marshal.rs`
that carries the full scheduler surface (event/callback codes, WK_*
kind constants, `_unpackCallback`, `_packSubtaskResult`, `Task`,
`Waitable`, `WaitableSet`, `Scheduler` classes). Emit gated on
`ctx.async_surface_seen` in both consumer/implementer (`src/emit/js.rs`)
and transpile (`src/emit/transpile.rs`) roles, right after
`JS_P3_WAITABLES`. Nothing in the emitter wires bodies to it yet — the
scheduler is called from wrapper code first at C5a. Layer-1 unit tests
lock the emitted-surface presence for fixture-40-shape and absence for
fixture-03-shape (mirrors C1 test pattern).

Per parent `docs/design-async-phase-c.md` §Sequencing:

> **C3 — scheduler skeleton.** New `JS_P3_SCHEDULER` constant in
> `src/marshal.rs`. Static JS only; no emit-side wiring yet. The
> constant is appended to `out` only when `ctx.async_surface_seen`.
> Layer-1 unit tests only. Independent of Phase A/B.

**Note on fixture delta.** The parent design's "0 async fixture
re-bless" clause for C3 is inconsistent with the C1 landing pattern.
C1's `JS_P3_WAITABLES` gated block is currently pushed into `out` at
consumer/transpile roles when `async_surface_seen` — verified against
`tests/expected/40-future-scalar/w.mjs:373` on main tip. C3 follows the
same append-when-seen discipline, so the 5 async fixtures (40-44)
**will** re-bless with an additive scheduler block. Sync-only invariant
still holds: **0** sync fixtures re-bless. If reviewers prefer the
"don't-emit-until-referenced" reading, C5a becomes a much larger
diff — spread the load across C3/C5a/C5b rather than concentrating it.

## Baseline

- Baseline: `main` at tip `fabfdad merge(async): Phase C C2 …`
- Depends on: C1 (`JS_P3_WAITABLES`) — landed on main; the C3 emission
  slots in immediately after the C1 emission call.
- Independent of: Phase A, Phase B, C2 (C2 wires structs, C3 wires
  static JS — no source-file overlap).

## Actual anchors on main (verify with `rg -n`)

Line numbers below were confirmed against main at `fabfdad`. The parent
design's `L156` for "after JS_RUNTIME" is pre-C0 numbering.

- `pub const JS_P3_WAITABLES` — `src/marshal.rs:794`
- End of `JS_P3_WAITABLES` const literal — `src/marshal.rs:835`
  (end-of-file on main; C3's new const goes AFTER this)
- `use crate::marshal::{JS_P3_WAITABLES, JS_RUNTIME, …}` in consumer/
  implementer — `src/emit/js.rs:12`
- C1 emission site in consumer/implementer —
  `src/emit/js.rs:67-68` (`if ctx.async_surface_seen { out.push_str(JS_P3_WAITABLES); }`)
- `use crate::marshal::{JS_P3_WAITABLES, JS_RUNTIME, …}` in transpile —
  `src/emit/transpile.rs:120`
- C1 emission site in transpile —
  `src/emit/transpile.rs:331-334` (`if ctx.async_surface_seen { out.push_str(JS_P3_WAITABLES); … }`)
- `Ctx::async_surface_seen` field — `src/emit/mod.rs:266`
- C1 prelude tests (`p3_waitables_prelude_emitted_for_fixture_40_shape`,
  `p3_waitables_prelude_absent_for_fixture_03_shape`) —
  `src/emit/mod.rs:1290-1310` area; C3 tests should sit adjacent.
- Runtime-guest role — grep shows **no** JS_P3_WAITABLES emission in
  `src/emit/runtime_guest.rs`. C3 should also skip runtime-guest — that
  role's scheduler needs will land in a later C-series step if at all.

## Step 1 — `JS_P3_SCHEDULER` constant in `src/marshal.rs`

Append a new `pub const` after `JS_P3_WAITABLES` (i.e. after L835 on
main; the file has no trailing blank line so add one).

Contents (verbatim from parent design §"Event codes and callback codes",
§"Task class", §"Waitable and WaitableSet", §"Scheduler top-level"):

- Wire constants: `EVENT_NONE`, `EVENT_SUBTASK`, `EVENT_STREAM_READ`,
  `EVENT_STREAM_WRITE`, `EVENT_FUTURE_READ`, `EVENT_FUTURE_WRITE`,
  `EVENT_TASK_CANCELLED`.
- Callback codes: `CALLBACK_EXIT`, `CALLBACK_YIELD`, `CALLBACK_WAIT`,
  `CALLBACK_POLL` (§F1).
- Waitable-kind discriminants: `WK_SUBTASK`, `WK_STREAM_READ`,
  `WK_STREAM_WRITE`, `WK_FUTURE_READ`, `WK_FUTURE_WRITE`,
  `WK_WAITABLE_SET` (§F4).
- Task states (add as `STATE_STARTING`, `STATE_STARTED`,
  `STATE_RETURNED`, `STATE_CANCEL_PENDING`, `STATE_DROPPED`; the design
  uses these names in `Task.state` comparisons — introduce them
  explicitly so the emitted body is grep-verifiable).
- Helpers: `_unpackCallback`, `_packSubtaskResult`.
- Handle-table helper: `_makeHandleTable` (needed by Scheduler
  constructor; if not already in `JS_RUNTIME`, ship a minimal
  implementation inside `JS_P3_SCHEDULER`: `{ insert, get, remove }`
  with monotonic i32 keys and a `Map` backing store).
- Classes: `Task` (§F23, F29), `Waitable` (§F5, F7), `WaitableSet`
  (§F5, F6, F8), `Scheduler` (§F1, F2, F4, F9, F10, F28).

Wrap the whole block in a header comment matching the C1 style:

```rust
/// Phase C P3 scheduler skeleton — gated on `async_surface_seen`.
///
/// The full scheduler surface (Task / Waitable / WaitableSet /
/// Scheduler classes + wire constants + helpers). Emitted after
/// [`JS_P3_WAITABLES`] but unreferenced from wrapper bodies at C3;
/// C5a wires async-lift emit onto `Scheduler.callAsyncExport` and
/// C5b wires async-lower emit onto `Scheduler.liftHostImport`. See
/// docs/design-async-phase-c.md §"The scheduler".
///
/// Byte-invisible to every sync-only fixture. Additively re-blesses
/// the 5 async fixtures (40-44) — no wrapper-code change, just the
/// new scheduler prelude appearing after the C1 waitables block.
pub const JS_P3_SCHEDULER: &str = r#"// -----------------------------------------------------------------
// Phase C P3 scheduler (gated on async_surface_seen).
//
// Task / Waitable / WaitableSet / Scheduler classes plus wire codes.
// Unreferenced from wrapper bodies at C3; wired from lift/lower emit
// at C5a / C5b. Keeping the scheduler in a gated prelude preserves the
// sync-only invariant (no snapshot drift on any world without a
// future / stream / async surface).
// -----------------------------------------------------------------

const EVENT_NONE           = 0;
const EVENT_SUBTASK        = 1;
// … (full body per §"Event codes and callback codes", §"Task class",
//    §"Waitable and WaitableSet", §"Scheduler top-level").
"#;
```

### Behavioural discipline while writing the JS body

- **DO NOT** invoke `Scheduler` from anywhere in the emitted output
  yet. That's C5a's job. Grep `src/emit/js.rs` and `src/emit/transpile.rs`
  after landing this step: **no** occurrences of `new Scheduler(` or
  `_scheduler.callAsyncExport` should exist yet.
- **DO** ship `_makeHandleTable` even if a nearly-identical helper
  exists elsewhere (`_futureTable`, `_streamTable` in `JS_RUNTIME`
  are on-brand for the C4-migration seams). The scheduler needs its
  own handle table for the unified `_waitables` (§F4), and colocating
  it inside `JS_P3_SCHEDULER` keeps C4's migration diff surgical.
- **DO** keep the JS body eval-clean but NOT executed anywhere at
  C3. Layer-2 (Node) integration tests come at C5a and C8.
- **DO NOT** invoke any browser/Node-specific API not on the portable
  list (see §"The scheduler" preamble): only `Promise`, `queueMicrotask`,
  `AbortController`, `DOMException`, `WebAssembly.RuntimeError`, `Map`,
  `Set`, `Array` are permitted. No `Promise.race`, no `setImmediate`,
  no `setTimeout(..., 0)`, no `Promise.resolve().then(cb)` for
  internal enqueuing.

## Step 2 — Emit the constant gated in js.rs + transpile.rs

### 2a. `src/emit/js.rs`

Update the import at L12:

```rust
use crate::marshal::{JS_P3_SCHEDULER, JS_P3_WAITABLES, JS_RUNTIME, JS_SUSPENSION_REGISTRY};
```

Update the C1 emission block at L67-70 to also push the scheduler:

```rust
if ctx.async_surface_seen {
    out.push_str(JS_P3_WAITABLES);
    writeln!(out)?;
    // Phase C C3 — scheduler skeleton (Task / Waitable / WaitableSet /
    // Scheduler classes). Emitted after the waitables block so
    // scheduler-side handle-table helpers can reference the endpoint
    // accessors declared above. Unreferenced from wrapper bodies at
    // C3; wired at C5a / C5b.
    out.push_str(JS_P3_SCHEDULER);
    writeln!(out)?;
}
```

### 2b. `src/emit/transpile.rs`

Update the import at L120 symmetrically. Update the C1 emission block
at L331-334 with the same additional `out.push_str(JS_P3_SCHEDULER);
writeln!(out)?;` after the waitables push.

### 2c. runtime-guest role — no change

Grep confirms `src/emit/runtime_guest.rs` does not push JS_P3_WAITABLES
today. C3 does not add the scheduler there either. If a later
runtime-guest async surface emerges, a follow-up PR will cover it.

## Step 3 — Layer-1 prelude tests in `src/emit/mod.rs`

Add two tests adjacent to the C1 prelude tests
(`src/emit/mod.rs:~1290` — `p3_waitables_prelude_emitted_for_fixture_40_shape`
and `p3_waitables_prelude_absent_for_fixture_03_shape`).

```rust
#[test]
fn p3_scheduler_prelude_emitted_for_fixture_40_shape() {
    let js = emit_js(
        r#"
            package local:demo;
            world w {
                export do-work: async func() -> future<u32>;
                import produce: async func() -> future<u32>;
            }
        "#,
        "w",
    );
    // Scheduler surface: class names, wire constants, callback loop.
    for needle in [
        "class Scheduler",
        "class Task",
        "class Waitable",
        "class WaitableSet",
        "const EVENT_NONE",
        "const CALLBACK_EXIT",
        "const WK_WAITABLE_SET",
        "_unpackCallback",
        "_packSubtaskResult",
        "Phase C P3 scheduler",
    ] {
        assert!(
            js.contains(needle),
            "fixture-40-shape emit must contain scheduler surface marker `{needle}`"
        );
    }
    // Sanity: scheduler emitted AFTER waitables (order-load-bearing so
    // scheduler references to _makeReadable* / _makeWritable* resolve).
    let waitables_pos = js.find("_makeReadableFuture").expect("waitables emitted");
    let scheduler_pos = js.find("class Scheduler").expect("scheduler emitted");
    assert!(
        scheduler_pos > waitables_pos,
        "scheduler prelude must be emitted AFTER waitables (waitables_pos={waitables_pos}, scheduler_pos={scheduler_pos})"
    );
}

#[test]
fn p3_scheduler_prelude_absent_for_fixture_03_shape() {
    let js = emit_js(
        r#"
            package local:demo;
            world w {
                export log: func(msg: string);
            }
        "#,
        "w",
    );
    for needle in [
        "class Scheduler",
        "class Task",
        "class Waitable",
        "class WaitableSet",
        "Phase C P3 scheduler",
        "const CALLBACK_EXIT",
        "const WK_WAITABLE_SET",
    ] {
        assert!(
            !js.contains(needle),
            "sync-only emit must NOT contain scheduler marker `{needle}` — leaks JS_P3_SCHEDULER into every sync fixture"
        );
    }
}
```

Optional third test (recommended): assert the scheduler class body
compiles as a JS syntax check by using the `swc_ecma_parser` or `oxc`
crate — but neither is in `Cargo.toml` today and adding one is out of
scope for C3. Defer the syntax check to a Node-driven Layer-2 test in
C5a.

## Step 4 — Re-bless 5 async fixtures

Expected fixture files that will re-bless:

- `tests/expected/40-future-scalar/w.mjs`
- `tests/expected/41-stream-bytes/w.mjs`
- `tests/expected/42-stream-record/w.mjs`
- `tests/expected/43-async-cancel/w.mjs`
- `tests/expected/44-error-context/w.mjs`

Change per fixture: additive scheduler block appearing after the
existing C1 waitables block; ~500 lines of scheduler JS + a blank
line. `.d.ts` unchanged (verified by design — scheduler is JS-only).
Wrapper bodies unchanged (scheduler not yet referenced).

Snapshot regeneration:

```bash
cd <worktree> && BLESS=1 cargo test --test snapshots
```

Before committing the re-blessed files, run `git diff tests/expected/`
and confirm:

1. Only the 5 files listed above changed.
2. Each diff is exclusively additive lines starting after the C1
   `_bridgeEndpoint(...)` block's closing `}`.
3. No wrapper-code lines changed inside `instantiate(...)` bodies.
4. No `.d.ts` files changed.
5. No sync-only fixture (00-39, 45-99) changed. Failing #5 means the
   emit gate is broken.

## Step 5 — Sync-only invariant regression check

```bash
cd <worktree> && cargo test --test snapshots
```

Expected: 58/58 pass (same count as post-C2). Only the 5 async fixtures
changed on disk from the BLESS step; running without BLESS after the
BLESS commit must be clean.

## Commits (one per step)

1. `feat(marshal): Phase C C3 Step 1 — JS_P3_SCHEDULER static-JS prelude constant (Task/Waitable/WaitableSet/Scheduler)`
2. `feat(emit): Phase C C3 Step 2 — emit JS_P3_SCHEDULER after JS_P3_WAITABLES in consumer/implementer + transpile roles, gated on async_surface_seen`
3. `test(emit): Phase C C3 Step 3 — Layer-1 prelude tests locking scheduler-surface presence for fixture-40-shape and absence for fixture-03-shape`
4. `test(snapshots): Phase C C3 Step 4 — re-bless 40-44 with additive scheduler block (5 fixtures, ~500 lines each, wrapper bodies unchanged)`

## LoC estimate

- Step 1: ~500 lines added (marshal.rs — the scheduler JS body itself).
- Step 2: ~30 lines added (two 15-line push blocks across js.rs +
  transpile.rs).
- Step 3: ~80 lines added (mod.rs tests).
- Step 4: ~2500 lines added across 5 files (`.mjs` diffs, wholly
  additive).
- Total: ~3100 lines added. Step 4 dominates by count and is
  mechanical. If actual Step 1 is >1500 LoC, note in
  `unexpected_findings` — the design may have missed something in the
  scheduler surface.

## Out of scope for C3

- Any downstream consumer of `Scheduler` / `Task` / etc. (deferred to
  C4-C5b).
- Any `.d.ts` change (scheduler is JS-only until C5a's `SchedulerOptions`
  type reaches the imports contract).
- Any change to `_futureTable` / `_streamTable` semantics — that's
  C4's waitable-table migration.
- Any change to `EmitOptions` shape or CLI surface.
- Any runtime-guest emission.

## Cross-check against previous session's C1 landing

C1 landed via 2 impl commits + fixtures 40-44 re-bless. C3 mirrors:
1 marshal-side commit (the constant), 1 emit-side commit (two push
sites), 1 test commit (Layer-1 prelude tests), 1 snapshot-bless
commit (40-44). Verify-agent's "step-completeness" check should map
these 4 commits 1:1 against the 4 subject lines above.
