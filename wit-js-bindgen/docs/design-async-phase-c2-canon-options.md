# Phase C — C2 canonical-option reader (distilled)

Scope-focused excerpt from `docs/design-async-phase-c.md` for the C2 PR.
Cross-links back to the parent doc where amendments live.

## Goal

Extend the canonical-option reader and the `CanonFunctionWiring` enum to
observe the full P3 wasmparser surface (`PostReturn`, `Async`,
`Callback`, `StringEncoding` variants) without wiring downstream
consumers yet. This is a **preparation PR** — it proves the wasmparser
surface is reachable and adds snapshot-inspect coverage; no fixture
re-blessing.

Per parent `docs/design-async-phase-c.md` §Sequencing:

> **C2 — canonical-option reader.** Extend `read_canon_options` and
> `CanonOptions` per §"Emitter changes" step 1. Extend
> `CanonFunctionWiring` per step 2. No downstream consumer yet — proves
> the wasmparser surface is reachable, unblocks further work. Adds
> snapshot-inspect coverage that a P3 wat surfaces `Async` / `Callback`
> / `PostReturn` correctly.
>
> **Expected fixture delta**: 0 fixtures re-blessed.

## Baseline

- Baseline: `main` at tip `5c9d7ef merge(async): Task #16 export auto-wrap…`
- Depends on: C0 (`#[non_exhaustive]`), C1 (`JS_P3_WAITABLES`) — both
  landed on main.

## Actual anchors on main (verify with `rg -n`)

Line numbers below were confirmed against main at `5c9d7ef`. The parent
design doc's anchors (`L2392-2400`, `L857-861`, `L844-855`) are pre-C0
and drift by ~350-500 lines; use the numbers here as the ±30 hints.

- `struct CanonOptions` — `src/emit/transpile.rs:1215`
- `enum CanonFunctionWiring` — `src/emit/transpile.rs:1203`
- `fn read_canon_options(opts: &[CanonicalOption]) -> CanonOptions` —
  `src/emit/transpile.rs:2894`
- `CanonicalOption::Memory / Realloc / …` match arm — begins at
  `src/emit/transpile.rs:2898`

## Step 1 — Extend `CanonOptions` and `read_canon_options`

Current shape (paraphrased from main):

```rust
#[derive(Debug, Clone, Default)]
struct CanonOptions {
    memory_core_index:  Option<u32>,
    realloc_core_index: Option<u32>,
}

fn read_canon_options(opts: &[CanonicalOption]) -> CanonOptions {
    let mut co = CanonOptions::default();
    for o in opts {
        match o {
            CanonicalOption::Memory(idx)  => co.memory_core_index  = Some(*idx),
            CanonicalOption::Realloc(idx) => co.realloc_core_index = Some(*idx),
            _ => {}
        }
    }
    co
}
```

New shape (verbatim from parent design §Emitter changes step 1, aside
from field-ordering-friendly Rust idioms):

```rust
#[derive(Debug, Clone, Default)]
struct CanonOptions {
    memory_core_index:      Option<u32>,
    realloc_core_index:     Option<u32>,
    /// Phase C — canonical async ABI wiring.
    post_return_core_index: Option<u32>,
    is_async:               bool,
    callback_core_index:    Option<u32>,
    /// Phase C — record string encoding. Today the emitter silently
    /// assumes UTF-8; recording the discipline keeps a future UTF-16
    /// lane possible without another sweep.
    string_encoding:        StringEncoding,
}

fn read_canon_options(opts: &[CanonicalOption]) -> CanonOptions {
    let mut co = CanonOptions::default();
    for o in opts {
        match o {
            CanonicalOption::Memory(i)     => co.memory_core_index      = Some(*i),
            CanonicalOption::Realloc(i)    => co.realloc_core_index     = Some(*i),
            CanonicalOption::PostReturn(i) => co.post_return_core_index = Some(*i),
            CanonicalOption::Async         => co.is_async               = true,
            CanonicalOption::Callback(i)   => co.callback_core_index    = Some(*i),
            CanonicalOption::UTF8          => co.string_encoding = StringEncoding::Utf8,
            CanonicalOption::UTF16         => co.string_encoding = StringEncoding::Utf16,
            CanonicalOption::CompactUTF16  => co.string_encoding = StringEncoding::CompactUtf16,
            CanonicalOption::CoreType(_) | CanonicalOption::Gc => {}
        }
    }
    co
}
```

### `StringEncoding` enum

Introduce in `src/emit/transpile.rs` near `CanonOptions`:

```rust
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum StringEncoding {
    #[default]
    Utf8,
    Utf16,
    CompactUtf16,
}
```

Do NOT emit any behaviour change from `Utf16` / `CompactUtf16` — the
emitter still assumes UTF-8. C2 only records the discipline. Any
non-UTF-8 fixture would be an implicit widening; keep the emitter
silent for now (a `debug_assert!` on `Utf8` at each string-emission
site is out of scope for C2 and would be added in a later cleanup PR).

### Confirm all wasmparser variants are named exhaustively

The design shows `CanonicalOption::CoreType(_) | CanonicalOption::Gc =>
{}` as the catch-all. Confirm those are the only remaining unhandled
variants in the wasmparser version pinned by `Cargo.toml` before
committing — grep the wasmparser crate for `enum CanonicalOption` and
audit. If any additional variants exist that the design omits, add
them as `=> {}` arms with a `// TODO(C3+):` comment noting they're
intentionally unwired at C2 and expected to become active in later PRs.

## Step 2 — Extend `CanonFunctionWiring`

Current shape (from main, `src/emit/transpile.rs:1203`):

```rust
enum CanonFunctionWiring {
    Lift  { core_func_index: u32, options: CanonOptions },
    Lower { options: CanonOptions },
    Other,
}
```

New shape (from parent design §Emitter changes step 2):

```rust
enum CanonFunctionWiring {
    Lift  { core_func_index: u32, options: CanonOptions },
    Lower { options: CanonOptions },
    /// Phase C — any of the wide P3 intrinsic set.
    AsyncIntrinsic {
        kind: AsyncIntrinsicKind,
        core_func_index: u32,
        options: CanonOptions,
    },
    Other,
}

#[derive(Debug, Clone)]
enum AsyncIntrinsicKind {
    TaskReturn,
    TaskCancel,
    SubtaskDrop,
    SubtaskCancel { async_: bool },
    BackpressureInc,
    BackpressureDec,
    ContextGet { ty: u8, slot: u32 },
    ContextSet { ty: u8, slot: u32 },
    ThreadYield { cancellable: bool },
    WaitableSetNew,
    WaitableSetDrop,
    WaitableJoin,
    WaitableSetWait { cancellable: bool, memory_core_index: u32 },
    WaitableSetPoll { cancellable: bool, memory_core_index: u32 },
    FutureNew,
    FutureRead,
    FutureWrite,
    FutureCancelRead { async_: bool },
    FutureCancelWrite { async_: bool },
    FutureDropReadable,
    FutureDropWritable,
    StreamNew,
    StreamRead,
    StreamWrite,
    StreamCancelRead { async_: bool },
    StreamCancelWrite { async_: bool },
    StreamDropReadable,
    StreamDropWritable,
    ErrorContextNew,
    ErrorContextDebugMessage,
    ErrorContextDrop,
}
```

### Wire `AsyncIntrinsic` variants into `extract_wiring`

Locate the `CanonicalFunction::*` match arm in `extract_wiring` (grep
`main:src/emit/transpile.rs` for `CanonicalFunction::` — this was at
`L866-2388` in the pre-C0 numbering; the concrete site on main will be
shifted).

For each `AsyncIntrinsicKind` variant, add a match arm that pattern-
matches the wasmparser `CanonicalFunction::*` variant and produces
`CanonFunctionWiring::AsyncIntrinsic { kind, core_func_index, options }`.
Fields on the wasmparser side (`cancellable`, `async_`, `ty`, `slot`,
`memory`) map directly to the enum fields above.

The `AsyncIntrinsic` arm is **inert** at C2 — no downstream consumer.
Any call-site that iterates `wiring.canon_functions` and does not
already handle `AsyncIntrinsic` must add a match arm that produces no
JS output and no wiring entry (a `bail!` or a silent `continue` is
acceptable; pick whichever is symmetric with how `Other` is handled
today). Add a `// TODO(C3+): wire AsyncIntrinsic emission` comment at
each such site so the follow-up PRs can grep for them.

## Step 3 — Tests

Add three snapshot-inspect tests to `tests/transpile.rs` (or a new
`tests/canon_options.rs` if the transpile file is already close to
character budget). Each writes a small hand-written `.wat` fixture
under `tests/fixtures/wat/` with an unambiguous P3 canon.lift shape,
runs `transpile_component`, and asserts on properties of the returned
JS module or on the internal wiring.

Fixture skeletons (real bytes to be generated with `wasm-tools parse`
during implementation):

- `50-canon-post-return.wat` — `canon lift (func $f) memory (core memory 0) (realloc (core func 1)) (post-return (core func 2))`
  Assert: emitted JS contains `post_return_core_index: Some(2)` in the
  wiring dump (or an equivalent observable — the exact assertion depends
  on what the transpile output exposes; if the wiring is not observable
  externally, add a `#[cfg(test)] pub` accessor or a `snapshot_wiring`
  helper).

- `51-canon-async.wat` — `canon lift (func $f) memory ... realloc ... async (callback (core func 3))`
  Assert: `is_async: true` and `callback_core_index: Some(3)`.

- `52-canon-string-utf16.wat` — `canon lift ... string-encoding=utf16`
  Assert: `string_encoding: StringEncoding::Utf16` in the wiring.

If exposing wiring internals to tests is too invasive at C2, an
acceptable alternative is a **transpile-and-diff-nothing** test: run
`transpile_component` on the P3 fixture, assert transpilation
succeeds without error, and assert the emitted output does **not**
contain a synthesised JS body for the async intrinsic (grep for
`task.return`, `future.new`, etc. — none should appear until C5a/b).

Prefer the internal-wiring test if adding a `#[cfg(test)] pub` accessor
is a two-line change. This is the coverage discipline the parent design
calls "snapshot-inspect coverage that a P3 wat surfaces Async /
Callback / PostReturn correctly."

## Step 4 — Sync-only invariant regression check

Run the whole `snapshots.rs` suite without `BLESS`. Expected result:
**zero** snapshot files change. If any snapshot changes, C2 has broken
the sync-only invariant and the change must be reverted or investigated
before commit.

```bash
cd <worktree> && cargo test --test snapshots
```

## Commits (one per step)

1. `feat(emit): Phase C C2 Step 1 — extend CanonOptions to observe post-return / async / callback / string-encoding`
2. `feat(emit): Phase C C2 Step 2 — CanonFunctionWiring::AsyncIntrinsic { AsyncIntrinsicKind } for the P3 intrinsic set`
3. `test(emit): Phase C C2 Step 3 — canon-option reader snapshot-inspect fixtures 50-52`

Any additional wire-through cleanup or `TODO(C3+)` bail! sites should
land as a single follow-up commit named
`chore(emit): Phase C C2 Step 2b — mark AsyncIntrinsic sites for C3+ follow-up`.

## LoC estimate

- Step 1: ~40 lines added (struct + reader + StringEncoding enum).
- Step 2: ~80 lines added (enum arms + wasmparser mapping in
  extract_wiring + no-op consumer bails).
- Step 3: ~120 lines added (3 fixtures + 3 tests).
- Total: ~240 lines added. If actual is >720 lines, note in
  `unexpected_findings` — the design may have missed something.

## Out of scope for C2

- Any downstream consumer of `AsyncIntrinsic` (deferred to C3-C5b).
- Emitting scheduler task launcher for `is_async` on a Lift (deferred
  to C5a).
- Emitting scheduler subtask driver for `is_async` on a Lower (deferred
  to C5b).
- Any `.d.ts` change (deferred to C5a).
- Any fixture re-bless (parent design explicitly says 0 fixtures at C2).
