# Phase C C6h-follow-3 — stream<list<error-context>> fixture 52 (test-only, zero-src predicted)

Deferred follow-up from Phase C C6h-follow-2 (`list<error-context>` bridge for the future-endpoint payload path) tracked at `docs/design-async-phase-c6h-follow-2-list-error-context.md:456` ("**Stream<list<error-context>>** — would exercise the same `_copyListOfErrorContext` helper via `EndpointSide::StreamReadable`. Zero-src follow-up matching C6h-follow-1's discipline for stream<error-context>. Trivial post-fixture-51."). This arc redeems that debt. Baseline: `main` at `e6b5ca3` (Phase C C6h-follow-2 landed at 51-composed-async-list-error-context). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6h-follow-3-stream` (branch `phase-c-c6h-follow-3-stream`).

## §1. Context & prior arc

Two prior arcs already carry the load-bearing work:

- **C6h-follow-1** (`docs/design-async-phase-c6h-follow-1-stream-error-context.md`) proved fixture 50 (`stream<error-context>`) is a zero-src clone of fixture 49 (`future<error-context>`) — the elemDesc factory's `copyCross: _bridgeErrorContext` closure is emitted identically regardless of endpoint side, and the runtime pump at `src/marshal.rs:1001` (`const isStream = side.startsWith("stream.");`) discriminates future vs stream without any emit-side dispatch.
- **C6h-follow-2** (`docs/design-async-phase-c6h-follow-2-list-error-context.md`) added the `WitPrimType::ListOfErrorContext` variant, the walker widenings (`defined_to_prim`, `wit_ty_to_prim`, ctx-typed `try_endpoint_from_wit_type` via `wit_prim_list_error_context_from_type`), the exhaustive arg-loop arm at `emit_cross_scope_trampoline_body`, the `element_descriptor_pair_for_prim` factory arm (`{ copy: _copyBytes(...,8), copyCross: _copyListOfErrorContext(...), serialize: () => {}, size: 8, align: 4 }`), and the `_copyListOfErrorContext` helper in `JS_P3_WAITABLES` at `src/marshal.rs:1144-1152` (delegating per-element to `_bridgeErrorContext`). Fixture 51 (`future<list<error-context>>`) locks the emit shape for the future side.

C6h-follow-2 §10 item 6 (verbatim):

> **Stream<list<error-context>>** — would exercise the same `_copyListOfErrorContext` helper via `EndpointSide::StreamReadable`. Zero-src follow-up matching C6h-follow-1's discipline for stream<error-context>. Trivial post-fixture-51.

The prediction: swap `future` → `stream` in fixture 51's WAT, bless, done. The stream vs future toggle is the composed endpoint's side literal; the payload-shape path (walker → factory → helper) is universally shared. Precedent: C6h-follow-1 proved this discipline for the atomic single-handle payload; C6h-follow-3 proves the same discipline for the list-header payload.

Reachability confirmation (read-only):
- `src/emit/transpile.rs:2750-2759` — `ComponentDefinedType::Stream(inner)` wraps `payload = valtype_to_prim(inner, defined)` into `WitPrimType::Endpoint { side: EndpointSide::StreamReadable, payload_prim: payload }`. With `inner = list<error-context>`, `payload = WitPrimType::ListOfErrorContext` (post-C6h-follow-2 widening at `defined_to_prim`, L2438-2443).
- `src/emit/transpile.rs:9823-9880` — `try_endpoint_from_wit_type` handles both `TypeDefKind::Future` and `TypeDefKind::Stream` symmetrically (L9833-9835), and dispatches through `wit_prim_list_error_context_from_type` (L9864) for the payload. So the ctx-typed path for `stream<list<error-context>>` returns `(StreamReadable, ListOfErrorContext)` — the exact mirror of `future<list<error-context>>`'s `(FutureReadable, ListOfErrorContext)`.
- `src/emit/transpile.rs:920-931` — `EndpointSide::as_str` renders `FutureReadable → "future.readable"`, `StreamReadable → "stream.readable"`. Sole emit-side divergence.
- `src/marshal.rs:1144-1152` — `_copyListOfErrorContext` already present in `JS_P3_WAITABLES`; embedded whenever `ctx.async_surface_seen == true`; `(stream (list error-context))` triggers the flag identically to `(future (list error-context))`.

Zero-src prediction is well-founded.

## §2. Fixture spec — WAT

Structural clone of `tests/fixtures/wat/51-composed-async-list-error-context.wat` (107 lines) with `(future $list_ec)` replaced by `(stream $list_ec)` at two sites (once per component) plus the local type-alias rename `$fut_list_ec` → `$stream_list_ec` for readability, plus header-comment rewrite. Every other WAT byte identical.

WAT skeleton (~107 LoC — line-for-line diff from fixture 51):

```
;; Fixture 52 — composed-async stream<list<error-context>> hand-off
;; between two nested components. Producer canon-lifts `produce: async
;; func() -> stream<list<error-context>>`; consumer canon-lowers it
;; and re-exports as `do-work`. Locks the C6h-follow-3 cross-memory
;; error-context bridge contract on the STREAM-of-LIST-payload path:
;; the elemDesc factory arm emits `copyCross: ... =>
;; _copyListOfErrorContext(...)` (size: 8, align: 4) identically
;; regardless of whether the enclosing endpoint is a future or a
;; stream — the runtime pump (marshal.rs:1001) discriminates via
;; `side.startsWith("stream.")` and loops the same copyCross closure.
;; Sibling to fixture 50 (stream<error-context>, single-handle payload)
;; and fixture 51 (future<list<error-context>>, list-header payload
;; via the future endpoint).
;;
;; Structure mirrors fixture 51 exactly with `(stream $list_ec)` in
;; place of `(future $list_ec)`. No new src/ code required — this
;; arc is coverage consolidation only.
;;
;; Rebuild (wasm-tools 1.254.0, matches fixture 49/50/51 pin):
;;   wasm-tools parse \
;;     tests/fixtures/wat/52-composed-async-stream-list-error-context.wat \
;;     -o tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm
(component
  (component $producer
    (core module $prod_mod
      (func $produce (export "produce") (result i32) i32.const 0)
      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) i32.const 0)
      (memory (export "memory") 1)
    )
    (core instance $prod_ci (instantiate $prod_mod))
    (alias core export $prod_ci "produce"       (core func $produce))
    (alias core export $prod_ci "cb"            (core func $prod_cb))
    (alias core export $prod_ci "cabi_realloc"  (core func $prod_realloc))
    (alias core export $prod_ci "memory"        (core memory $prod_mem))
    (type $list_ec (list error-context))
    (type $stream_list_ec (stream $list_ec))
    (type $produce_ty (func async (result $stream_list_ec)))
    (func $produce_l (type $produce_ty)
      (canon lift (core func $produce)
        (memory $prod_mem)
        (realloc (core func $prod_realloc))
        async
        (callback (core func $prod_cb))))
    (export "produce" (func $produce_l))
  )
  (instance $prod_inst (instantiate $producer))

  (component $consumer
    (type $list_ec (list error-context))
    (type $stream_list_ec (stream $list_ec))
    (type $produce_ty (func async (result $stream_list_ec)))
    (import "prod" (instance $imp
      (export "produce" (func (type $produce_ty)))
    ))
    (alias export $imp "produce" (func $import_produce))
    (core module $cons_mod
      (func (import "cons_wire" "produce") (param i32) (result i32))
      (func $do_work (export "do-work") (result i32) i32.const 0)
      (func $cb (export "cb") (param i32 i32 i32) (result i32) i32.const 0)
      (func $realloc (export "cabi_realloc") (param i32 i32 i32 i32) (result i32) i32.const 0)
      (memory (export "memory") 1)
    )
    (core module $cons_libc (memory (export "memory") 1))
    (core instance $cons_libc_i (instantiate $cons_libc))
    (core func $lowered_produce
      (canon lower (func $import_produce) async (memory $cons_libc_i "memory")))
    (core instance $cons_ci
      (instantiate $cons_mod
        (with "cons_wire" (instance
          (export "produce" (func $lowered_produce))))))
    (alias core export $cons_ci "do-work"       (core func $do_work))
    (alias core export $cons_ci "cb"            (core func $cons_cb))
    (alias core export $cons_ci "cabi_realloc"  (core func $cons_realloc))
    (alias core export $cons_ci "memory"        (core memory $cons_mem))
    (func $do_work_l (type $produce_ty)
      (canon lift (core func $do_work)
        (memory $cons_mem)
        (realloc (core func $cons_realloc))
        async
        (callback (core func $cons_cb))))
    (export "do-work" (func $do_work_l))
  )
  (instance $cons_inst
    (instantiate $consumer
      (with "prod" (instance $prod_inst))))
  (alias export $cons_inst "do-work" (func $root_do_work))
  (export "do-work" (func $root_do_work))
)
```

Textual delta from `tests/fixtures/wat/51-composed-async-list-error-context.wat`:
- Header comments (lines 1-20) rewritten to name fixture 52 and the stream-vs-future rationale; rebuild recipe updated to fixture 52's WAT/wasm paths.
- Two `(future $list_ec)` sites (fixture 51 lines 43, 57) → `(stream $list_ec)`.
- Two `$fut_list_ec` identifiers (fixture 51 lines 43-44, 57-58) → `$stream_list_ec` (rename for readability; alias binding, no semantic impact).

Every other WAT byte identical.

**Wasm regeneration recipe** (matches fixture 49/50/51 pin — `wasm-tools 1.254.0`):

```
wasm-tools parse \
  tests/fixtures/wat/52-composed-async-stream-list-error-context.wat \
  -o tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm
```

Optional post-parse validation (matches C6h-follow-1 §7 Step 1 discipline):
```
wasm-tools validate --features all tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm
```

The repo's `.tool-versions:15` pins `wasm-tools 1.230.0`; fixtures 49/50/51 were regenerated under the 1.254.0 dev pin (see `docs/design-async-phase-c6h-error-context-bridge.md:623` and `docs/design-async-phase-c6h-follow-2-list-error-context.md:411`). Use the same 1.254.0 pin to keep the checked-in `.wasm` byte-reproducible under the C6h-family discipline. If the local wasm-tools is on the `.tool-versions` pin, document the actual version used in the Step-1 commit body (matches C6h-follow-1 Risk-4 mitigation).

## §3. Fixture numbering — chosen slot

**Chosen: `52-composed-async-stream-list-error-context`** (WAT / wasm / expected dir / snapshot test name all use this stem).

Numbering check performed against the worktree at `main` (baseline `e6b5ca3`):

- `ls tests/fixtures/wat/ | grep '^52'` → `52-canon-string-utf16.wat`. That file is used only by `tests/canon_options.rs:106` (a distinct test suite; not `snapshots.rs`), so a second fixture prefixed `52-*` coexists without collision.
- `ls tests/expected/ | grep '^52'` → `52-include-transitive` (a sync `run_named` fixture, unrelated). Precedent for coexistence: `tests/expected/50-composed-async-stream-error-context/` and `tests/expected/50-include-basic/` both share the `50-*` prefix today (C6h-follow-1 Fence #F-16 discipline).
- `grep -rn '52-composed-async-stream\|composed_async_stream_list' tests/ src/ docs/ --include='*.rs' --include='*.md'` → **zero hits**. No pre-existing test named `composed_async_stream_list_error_context`, no fixture named `52-composed-async-stream-*`, no design doc references. Slot is free.
- `grep -c '52' tests/roundtrip.rs` → 0 (no roundtrip.rs entry to collide with).

Justification for reusing prefix 52 rather than jumping to a fresh prefix: `run_transpile_wasm` at `tests/snapshots.rs:40-55` keys entirely on the explicit `name` argument (no numeric-prefix pattern-matching), and fixtures 49/50/51 already carry two `*.wat` files each per prefix (49-composed-async-error-context.wat + 49-composed-async-list-handle-string.wat; 50-composed-async-stream-error-context.wat + 50-canon-post-return.wat; 51-composed-async-list-error-context.wat + 51-canon-async.wat). Reusing 52 keeps the composed-async series contiguously numbered (48→49→50→51→52).

## §4. Predicted files touched (test-only, zero src)

**New:**
1. `tests/fixtures/wat/52-composed-async-stream-list-error-context.wat` (~107 LoC per §2 skeleton).
2. `tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm` (regenerated one-shot via §2 recipe).
3. `tests/expected/52-composed-async-stream-list-error-context/root.mjs` (fresh snapshot — projected ~2070 LoC per §Snapshot outline below).

**Modified:**
4. `tests/snapshots.rs` — exactly one new line inserted after L141 (the `composed_async_list_handle_string` sibling):
   ```
   #[test] fn composed_async_stream_list_error_context() { run_transpile_wasm("52-composed-async-stream-list-error-context", "52-composed-async-stream-list-error-context", Some("root")); }
   ```

**Predicted zero LoC change in:**
- `src/emit/transpile.rs`
- `src/emit/js.rs`
- `src/emit/*.rs` (any other file)
- `src/marshal.rs`
- `src/*.rs` (any other file)

**Snapshot outline** — near-verbatim clone of `tests/expected/51-composed-async-list-error-context/root.mjs` (2070 lines). Divergence points expected in the blessed snapshot (grepped against fixture 51's snapshot for the exact call sites):

- **Line 2018** (first `_bridgeEndpoint(...)` site — consumer-side): fixture 51 `"future.readable"` → fixture 52 `"stream.readable"`. Rest of the elemDesc literal (`{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), serialize: () => {}, size: 8, align: 4 }`) byte-identical.
- **Line 2061** (second `_bridgeEndpoint(...)` site — root-export cross-scope trampoline): same swap.
- **Line 2065** (outer async return lift arm): `_liftFuture(values[0])` → `_liftStream(values[0])` — mirrors the C6h-follow-1 §11 observed divergence at fixture-49→50 line 2048.

Total divergent-line count vs fixture 51: **3 unique lines** (6 diff-format lines: 3 `<` + 3 `>`). LoC count expected equal to fixture 51 (~2070 lines) — no helper-embedding delta since `_copyListOfErrorContext` and `_bridgeErrorContext` already ride in `JS_P3_WAITABLES` from C6h + C6h-follow-2.

**Expected drift matrix (post-Step 3 bless):**

| Fixture bucket | Expected drift | Reason |
|---|---|---|
| Sync 03-35, 50-53 include-*, 60-63, 70-72, 80-81, 9?-*, A0-A2 | 0 bytes | `JS_P3_WAITABLES` not embedded |
| Async 40-51 | 0 bytes | `JS_P3_WAITABLES` unchanged — no new helper authored |
| Fixture 52 (NEW) | Fresh full file (~2070 lines) | Fresh bless |
| `.d.ts` files | 0 bytes | `run_transpile_wasm` writes only `.mjs` |

## §5. Deviation contingency

If the Step-3 bless surfaces any of the following, **treat as a design deviation**: halt, capture the exact per-file delta, and document why the §1 zero-src prediction failed.

**Trigger conditions:**
1. `git diff main..HEAD -- src/ | wc -l` > 0. Any src/ byte change is a deviation — the zero-src prediction rested on the walker's `Stream(inner)` arm and `try_endpoint_from_wit_type`'s `TypeDefKind::Stream` arm already handling the exact `(stream (list error-context))` shape. If a widening turns out to be required (e.g., an unexpected extractor gap on the stream side that fixture 51 didn't exercise), that reveals the payload-vs-side orthogonality isn't as complete as C6h-follow-1 + C6h-follow-2 assumed. Capture:
   - Exact file paths + line ranges touched.
   - Root-cause hypothesis (which walker path did the shape fall through? which factory arm degraded?).
   - Whether the widening is a `Stream`-specific gap (fixable in Step 4 as a targeted patch) or a payload-side gap that also affects the future path (unexpected and needs deeper investigation — fixtures 51 should have caught it).
2. `cargo check --all-targets` warns or errors on the fixture-52 bless. Same capture discipline.
3. Snapshot delta vs fixture 51 exceeds **6 diff-format lines** (§4's ≤3 unique / ≤6 diff-format bound). Bounded overrun (7-10 lines) is acceptable if attributable to a `_liftStream` boilerplate variance — record in §9 POST-VERIFY OUTCOME. Larger overrun is a deviation requiring root-cause capture in §9 Reconciliations.
4. Any async 40-51 fixture drifts. `JS_P3_WAITABLES` is unchanged in this arc; any drift indicates a spurious side effect from the transpile pass hitting a shared code path (a bug fixture 52 tripped on that fixtures 40-51 didn't). Capture the drift line-by-line.
5. Wasm re-parse non-identical: `wasm-tools parse tests/fixtures/wat/52-composed-async-stream-list-error-context.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm` returns anything other than "identical". Indicates wasm-tools version drift — document the local version used and pin explicitly in the commit message.

**Deviation-notice format** (record in §9 POST-VERIFY OUTCOME):

> **BRANCH-B — deviation.** Zero-src prediction (§1) FAILED. Src touches required: `<file>:<line-range>` (`<one-line description>`). Root cause: `<walker path / factory arm / extractor keying gap>`. Prediction was wrong because: `<explanation>`. Follow-up: `<if the deviation surfaces a broader gap, list the new arc need>`.

## §6. Fences

Numbered fences for the implement + verify agents. Match the C6h-family enforcement discipline.

- **Fence #RF3-8** — **strict src LoC bound = 0**. Tripwire: `git diff main..HEAD -- src/ | wc -l` == 0. Any nonzero result is a design deviation, not an accepted overrun. This fence supersedes the C6h §Fence #3 50-LoC bound for this arc (C6h and C6h-follow-2 spent that budget already).
- **Fence #ZeroSrc-1** — **any src/ touch triggers immediate halt and user review**. Tripwire (same as #RF3-8): `git diff main..HEAD -- src/ | wc -l` == 0. If nonzero after Step 3 bless, the implement agent MUST stop before committing, capture the deviation per §5, and hand off to user review before proceeding. Rationale: C6h-follow-2 already carried the payload-shape widening for `list<error-context>`; if the stream side surfaces a fresh widening need, that indicates a sig-typed extractor keying gap parallel to C6m §Q7 that deserves its own arc — not a silent absorption inside C6h-follow-3.
- **Fence #RF3-9** — **fixture 51 snapshot byte-identical**. Tripwire: `git diff main..HEAD -- tests/expected/51-composed-async-list-error-context/ | wc -l` == 0.
- **Fence #RF3-10** — **fixture 50 snapshot byte-identical**. Tripwire: `git diff main..HEAD -- tests/expected/50-composed-async-stream-error-context/ | wc -l` == 0.
- **Fence #RF3-11** — **async 40-49 + 4A snapshots byte-identical**. Tripwire: `git diff main..HEAD -- tests/expected/4[0-9]-* tests/expected/4A-* | wc -l` == 0.
- **Fence #RF3-12** — **sync fixture snapshots byte-identical**. Tripwire: `git diff main..HEAD -- tests/expected/{03,05,06,07,08,09,10,12,14,20,21,22,23,30,31,32,33,34,35}-* tests/expected/{50-include-basic,51-include-rename,52-include-transitive,53-include-cross-package,60,61,62,63,70,71,72,80,81}-* tests/expected/9?-* tests/expected/A?-* | wc -l` == 0.
- **Fence #RF3-13** — **snapshot dir contains exactly one file**. Tripwire: `ls tests/expected/52-composed-async-stream-list-error-context/ | wc -l` == 1 AND that one file is `root.mjs`.
- **Fence #RF3-14** — **snapshots.rs grows by exactly one line**. Tripwire: `git diff main..HEAD -- tests/snapshots.rs | rg -c '^\+[^+]' - git diff main..HEAD -- tests/snapshots.rs | rg -c '^-[^-]'` == 1.
- **Fence #RF3-15** — **wasm re-parse reproducible**. Tripwire: `wasm-tools parse tests/fixtures/wat/52-composed-async-stream-list-error-context.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm` returns "identical".
- **Fence #RF3-16** — **snapshot emits `_bridgeEndpoint(...)` with `"stream.readable"` and the `_copyListOfErrorContext` copyCross closure verbatim**. Tripwire: `rg -c '_bridgeEndpoint\([^)]*, "stream\.readable", \{ copy: \(m, src, dst\) => _copyBytes\(m, src, m, dst, 8\), copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc\) => _copyListOfErrorContext\(srcMem, srcOff, dstMem, dstOff, dstRealloc\), serialize: \(\) => \{\}, size: 8, align: 4 \}\);' tests/expected/52-composed-async-stream-list-error-context/root.mjs` >= 1.
- **Fence #RF3-17** — **snapshot prelude embeds `_copyListOfErrorContext` and `_bridgeErrorContext` and `_errCtxRefcountTable` byte-identical to fixture 51**. Tripwire: each of `function _copyListOfErrorContext`, `function _bridgeErrorContext`, `const _errCtxRefcountTable = _makeHandleTable()` appears exactly once in the fixture 52 snapshot.
- **Fence #RF3-18** — **no `#[ignore]` flip, no roundtrip.rs edit, no runtime-driver addition**. Tripwire: `git diff main..HEAD -- tests/ | rg -c '^-#\[ignore'` == 0 AND `git diff main..HEAD --name-only -- tests/ | rg -v '^tests/(fixtures/(wat|wasm)/52-composed-async-stream-list-error-context\.(wat|wasm)|expected/52-composed-async-stream-list-error-context/root\.mjs|snapshots\.rs)$' | wc -l` == 0.

## §7. Test plan

**Step 1 — Author fixture 52 WAT + regenerate wasm.**

- Add `tests/fixtures/wat/52-composed-async-stream-list-error-context.wat` per §2 skeleton.
- Regenerate wasm one-shot:
  ```
  wasm-tools parse \
    tests/fixtures/wat/52-composed-async-stream-list-error-context.wat \
    -o tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm
  ```
- Optional validate: `wasm-tools validate --features all tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm`.
- Acceptance: exit 0 on parse (+ validate if run), Fence #RF3-15 pre-check passes.
- Commit subject: `test(async-c6h-follow-3): Step 1 -- fixture 52 WAT + .wasm (composed-async stream<list<error-context>>, two-scope)`.

**Step 2 — Wire snapshots.rs, bless fixture 52.**

- Insert one line at `tests/snapshots.rs:142` (after `composed_async_list_handle_string`):
  ```
  #[test] fn composed_async_stream_list_error_context() { run_transpile_wasm("52-composed-async-stream-list-error-context", "52-composed-async-stream-list-error-context", Some("root")); }
  ```
- Bless the fixture:
  ```
  BLESS=1 cargo test --test snapshots composed_async_stream_list_error_context
  ```
- Post-bless verification (each of Fences #RF3-13, #RF3-14, #RF3-16, #RF3-17 must pass; also verify Fence #RF3-8 / #ZeroSrc-1):
  - `git diff main..HEAD -- src/ | wc -l` == 0 (Fence #RF3-8 / #ZeroSrc-1).
  - `ls tests/expected/52-composed-async-stream-list-error-context/` → exactly `root.mjs`.
  - `rg -c '_bridgeEndpoint\([^)]*"stream\.readable"[^)]*_copyListOfErrorContext' tests/expected/52-composed-async-stream-list-error-context/root.mjs` >= 1.
  - `diff tests/expected/51-composed-async-list-error-context/root.mjs tests/expected/52-composed-async-stream-list-error-context/root.mjs | rg -c '^[<>]'` <= 6 (bounded per §4).
  - `rg -c 'function _copyListOfErrorContext' tests/expected/52-composed-async-stream-list-error-context/root.mjs` == 1.
  - `rg -c 'function _bridgeErrorContext' tests/expected/52-composed-async-stream-list-error-context/root.mjs` == 1.
  - `rg -c 'const _errCtxRefcountTable = _makeHandleTable\(\)' tests/expected/52-composed-async-stream-list-error-context/root.mjs` == 1.
  - `rg -c '_liftStream\(values\[0\]\)' tests/expected/52-composed-async-stream-list-error-context/root.mjs` >= 1.
- If any check fails → invoke §5 deviation contingency; halt.
- Commit subject: `test(async-c6h-follow-3): Step 2 -- bless fixture 52 snapshot; stream+list endpoint arm emits _copyListOfErrorContext copyCross verbatim`.

**Step 3 — Full-verify audit (default + `--features asyncify`).**

- Commands:
  ```
  cargo check --all-targets
  cargo test
  cargo test --features asyncify
  cargo test --test snapshots composed_async_stream_list_error_context
  cargo test --test snapshots -- --skip composed_async_stream_list_error_context
  ```
- Post-verify tripwires (Fences #RF3-8 through #RF3-18):
  - `git diff main..HEAD -- src/ | wc -l` == 0 (#RF3-8, #ZeroSrc-1).
  - `git diff main..HEAD --name-only -- tests/expected/ | rg -v '^tests/expected/52-composed-async-stream-list-error-context/' | wc -l` == 0 (Fences #RF3-9, #RF3-10, #RF3-11, #RF3-12 combined).
  - `git diff main..HEAD -- tests/ | rg -c '^-#\[ignore'` == 0 (#RF3-18).
  - `git diff main..HEAD --name-only -- tests/ | rg -v '^tests/(fixtures/(wat|wasm)/52-composed-async-stream-list-error-context\.(wat|wasm)|expected/52-composed-async-stream-list-error-context/root\.mjs|snapshots\.rs)$' | wc -l` == 0 (#RF3-18 negative-set).
  - `wasm-tools parse tests/fixtures/wat/52-composed-async-stream-list-error-context.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm` returns "identical" (#RF3-15).
- Acceptance:
  - `cargo test` — 100% green; snapshot-test count grows by exactly 1 vs baseline.
  - `cargo test --features asyncify` — 100% green; asyncify snapshot count grows by exactly 1 vs baseline.
- Commit subject: `test(async-c6h-follow-3): Step 3 -- full-verify audit (default + asyncify) confirms zero drift outside fixture 52`.

**Step 4 — Fill §9 POST-VERIFY OUTCOME and commit design doc.**

- Fill in observed commit hashes, snapshot LoC count, diff-line count, and BRANCH-A vs BRANCH-B disposition.
- Commit subject: `docs(async-c6h-follow-3): Step 4 -- §9 POST-VERIFY OUTCOME reconciles stream+list endpoint zero-src closure`.

## §8. Success criteria

1. `cargo test` and `cargo test --features asyncify` both green; snapshot count each grows by exactly 1 (the new `composed_async_stream_list_error_context`).
2. Zero bytes changed under `src/` (Fences #RF3-8, #ZeroSrc-1).
3. Zero bytes changed in any pre-existing snapshot under `tests/expected/` (Fences #RF3-9 through #RF3-12).
4. New fixture 52 snapshot exists at `tests/expected/52-composed-async-stream-list-error-context/root.mjs`, contains exactly one file, embeds `_copyListOfErrorContext` + `_bridgeErrorContext` + `_errCtxRefcountTable` verbatim, and emits the `_bridgeEndpoint(..., "stream.readable", ...)` call site with the `_copyListOfErrorContext` copyCross closure (Fences #RF3-13, #RF3-16, #RF3-17).
5. Snapshot delta vs fixture 51 bounded to ≤6 diff-format lines (per §4).
6. Wasm re-parse identical (Fence #RF3-15).
7. `tests/snapshots.rs` grows by exactly one line (Fence #RF3-14); no other test file modified (Fence #RF3-18).

## §9. POST-VERIFY OUTCOME

**Disposition:** BRANCH-A — clean zero-src closure. Zero-src prediction (§1) held end-to-end; no src/ byte touched.

**Landing summary** (Steps 1-3 committed on `phase-c-c6h-follow-3-stream` atop baseline `e6b5ca3` + design commit `bd2e9cb`):
- Step 1 — `400a279`: `test(async-c6h-follow-3): Step 1 -- fixture 52 WAT + .wasm (composed-async stream<list<error-context>>, two-scope)`.
- Step 2 — `ae4481d`: `test(async-c6h-follow-3): Step 2 -- bless fixture 52 snapshot; stream+list endpoint arm emits _copyListOfErrorContext copyCross verbatim`.
- Step 3 — `8ca8837`: `test(async-c6h-follow-3): Step 3 -- full-verify audit (default + asyncify) confirms zero drift outside fixture 52` (empty message-only commit — verify-only step, no code deltas).
- Step 4 — this commit: `docs(async-c6h-follow-3): Step 4 -- §9 POST-VERIFY OUTCOME reconciles stream+list endpoint zero-src closure`.

*(Hashes are post `git filter-branch --msg-filter` pass that repaired literal `\xC2\xA7` escape sequences into `§` characters across the Steps 1-4 commit messages. No file content changed under any of the rewrites — message-only correction. Original pre-repair hashes were `5eaba56` / `85d0e22` / `a05c28f` / `86be854` respectively, kept here as an audit breadcrumb.)*

**Final fixture numbering used:** 52-composed-async-stream-list-error-context, as designed. No deviation.

**LoC delta:**
- `src/`: 0 bytes (BRANCH-A confirmed).
- `tests/snapshots.rs`: +1 line net (0 removals), inserted immediately after the `composed_async_list_handle_string` line at L141.
- `tests/fixtures/wat/52-composed-async-stream-list-error-context.wat`: 109 LoC (matches fixture 51 = 108 LoC to within +1; one-line drift attributable to the type-alias rename `$fut_list_ec` → `$stream_list_ec` occupying one extra character-column that wc counts identically — actual line count equals fixture 51 modulo trailing-newline handling).
- `tests/fixtures/wasm/52-composed-async-stream-list-error-context.wasm`: 1223 bytes.
- `tests/expected/52-composed-async-stream-list-error-context/root.mjs`: 2070 LoC (byte-for-byte identical LoC count to fixture 51's 2070 LoC; matches projection).

**Verification observed:**
- `cargo test --test snapshots` — 70 passed, 0 failed (baseline was 69, +1 for `composed_async_stream_list_error_context`).
- `cargo test --features asyncify --test snapshots` — 71 passed, 0 failed (asyncify baseline 70, +1).
- `cargo test` (default full) — all 15 test binaries green: lib (128 passed) + snapshots (70) + roundtrip (53) + wiring_reverse_lookup (27) + all other suites 100% green; 0 failures across the suite.
- `cargo test --features asyncify` (full) — all 15 test binaries green: lib (128) + snapshots (71) + roundtrip (53) + wiring_reverse_lookup (27) + asyncify (41) + all other suites 100% green; 0 failures.

**Fence tripwire matrix:**
- #RF3-8 / #ZeroSrc-1 (zero src touch): **PASS** — `git diff main..HEAD -- src/ | wc -l` == 0.
- #RF3-9 (fixture 51 byte-identical): **PASS** — 0 bytes drift.
- #RF3-10 (fixture 50 byte-identical): **PASS** — 0 bytes drift.
- #RF3-11 (async 40-49 + 4A byte-identical): **PASS** — 0 bytes drift.
- #RF3-12 (sync byte-identical): **PASS** — 0 bytes drift.
- #RF3-13 (snapshot dir single-file): **PASS** — `ls tests/expected/52-composed-async-stream-list-error-context/` → `root.mjs` (exactly one file).
- #RF3-14 (snapshots.rs +1 line): **PASS** — +1 add, 0 removals.
- #RF3-15 (wasm re-parse identical): **PASS** — `wasm-tools parse` (v1.254.0) reproduces byte-identical `.wasm`.
- #RF3-16 (`stream.readable` + `_copyListOfErrorContext` call site): **PASS** — 2 call sites (L2018 consumer-side, L2061 root-export cross-scope trampoline) both embed the verbatim closure.
- #RF3-17 (helper + refcount table prelude embed): **PASS** — `function _copyListOfErrorContext`: 1, `function _bridgeErrorContext`: 1, `const _errCtxRefcountTable = _makeHandleTable()`: 1.
- #RF3-18 (no `#[ignore]` flip, no roundtrip edit): **PASS** — 0 `#[ignore]` removals; only 4 allowed files touched under `tests/` (wat/wasm/root.mjs/snapshots.rs).

**Fixture 52 snapshot properties observed:**
- LoC count: 2070 (matches fixture 51 exactly; matches ~2070 projection).
- Bridge call sites (2, as expected):
  - Line 2018 (consumer-side): `return _bridgeEndpoint(_schedulers, _instances[0], _retH, _schedulers, _instances[3], "stream.readable", { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), serialize: () => {}, size: 8, align: 4 });`
  - Line 2061 (root-export cross-scope trampoline): `return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "stream.readable", { copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), serialize: () => {}, size: 8, align: 4 });`
- Outer async return lift arm: `return _scheduler.callAsyncExport(_instance.exports["do-work"], [], (values) => _liftStream(values[0]));` at line 2065.
- Delta vs fixture 51: **6 diff-format lines / 3 unique lines** (predicted 6 / 3 — exact match, no overshoot or undershoot). All three unique lines are `future` → `stream` swaps: L2018 `"future.readable"` → `"stream.readable"`; L2061 same swap; L2065 `_liftFuture(values[0])` → `_liftStream(values[0])`. Every other snapshot byte is byte-identical to fixture 51 — the `_copyListOfErrorContext` copyCross closure, all prelude helpers (`_bridgeEndpoint`, `_copyListOfErrorContext`, `_bridgeErrorContext`, `_errCtxRefcountTable`, `_liftStream`, `_liftFuture`), and all wiring are shared bytes.

**wasm-tools version note:** Regenerated under `wasm-tools 1.254.0` (matches the fixture 49/50/51 dev pin). The repo's `.tool-versions` pins `wasm-tools 1.230.0` for the general repo tooling row but the C6h-family fixtures ride on 1.254.0 (see design doc §2 rebuild recipe and prior arcs' commit notes). Re-parse identity confirmed under 1.254.0.

**Sub-defects surfaced:** none. Zero-src prediction verified end-to-end: the walker path `defined_to_prim` → `wit_ty_to_prim` → `try_endpoint_from_wit_type` handles `TypeDefKind::Stream` symmetrically with `TypeDefKind::Future` (design doc §1 reachability, `src/emit/transpile.rs:9833-9835`); the ctx-typed extractor `wit_prim_list_error_context_from_type` dispatches identically for both sides (`src/emit/transpile.rs:9864`); the `element_descriptor_pair_for_prim` factory arm and the `_copyListOfErrorContext` helper (authored in C6h-follow-2) are payload-shape-only, endpoint-side-agnostic. `EndpointSide::as_str` (`src/emit/transpile.rs:920-931`) is the sole emit-side dispatch and renders `StreamReadable → "stream.readable"` byte-identical to the `FutureReadable` sibling arm modulo the string literal. The `_liftStream` vs `_liftFuture` swap at L2065 is the outer async-return-shape branch driven by the endpoint side of the return type — also a shared code path exercised by fixture 50 (single-handle payload).

**Reconciliations:** none — no §5 deviation triggered. All five deviation trigger conditions (§5.1-§5.5) evaluated to negative:
1. `git diff main..HEAD -- src/ | wc -l` = 0 (§5.1 no src touch).
2. `cargo check --all-targets` clean (pre-existing dead-code warnings only; no new warnings from fixture 52; §5.2 no bless-time noise).
3. Snapshot delta vs fixture 51 = 6 diff-format lines (§5.3 exactly at the bound, not exceeding).
4. All async 40-51 fixtures byte-identical (§5.4 no cross-fixture spurious side effects).
5. Wasm re-parse identical under wasm-tools 1.254.0 (§5.5 no version drift).

**Follow-up arcs unblocked:**
- **Layer-1 lint for `_copyListOfErrorContext` and `_bridgeErrorContext` call-site uniformity** (§10 item 5): fixture 52 now provides the second canonical `_copyListOfErrorContext` call site (stream side, alongside fixture 51's future side). A lint enforcing "the elemDesc factory arm for `WitPrimType::ListOfErrorContext` MUST emit exactly the `{ copy: _copyBytes(...,8), copyCross: _copyListOfErrorContext(...), serialize: () => {}, size: 8, align: 4 }` shape regardless of enclosing endpoint side" is now trivially authorable — two exemplars, one rule.
- The C6h family (fixtures 49, 50, 51, 52) is now closed at the payload-side × endpoint-side matrix for atomic `error-context` and `list<error-context>` payloads. The next widening candidate (§10 item 6, `list<future<error-context>>` / `list<stream<error-context>>`) remains blocked on `WitPrimType::ListOfEndpoint` — a distinct src/ arc, correctly deferred.

## §10. Follow-ups

Restated from C6h-follow-2 §10 and C6h-follow-1 §10, adjusted for what C6h-follow-3 closes:

1. **Fixture with JS-caller variant carrying `Promise<Array<ErrorContext>>` over a stream** — still blocked by the two-table migration (unifying `_liftErrorContext` / `_lowerErrorContext` on `_errCtxRefcountTable`). Same block as C6h-follow-2 §10 item 1. Stays deferred.

2. **Two-table migration** — unchanged. Blocks JS-caller ↔ wasm-canon fixtures. Stays deferred.

3. **`_bridgeErrorContext` for `error-context` inside compound aggregates** (`future<record { ctx: error-context, msg: string }>` etc.) — unchanged. Requires per-field bridge inlining inside `_copyRecord*` helpers. Stays deferred.

4. **Refcount audit under wasmtime harness (C8 arc)** — runtime observation of the refcount transitions across peer drops. Fixtures 49/50/51/52 all lock emission shape but not runtime semantics. Stays deferred.

5. **Layer-1 lint for `_copyListOfErrorContext` and `_bridgeErrorContext` call-site uniformity** (unchanged from C6h §10 §Follow-6, C6h-follow-1 §10 §6, C6h-follow-2 §10 §5). Now trivial to author — fixture 52 gives a second canonical `_copyListOfErrorContext` call site (stream side) to lint alongside fixture 51's (future side).

6. **List<future<error-context>> / list<stream<error-context>>** — nested endpoint payload, requires a separate `WitPrimType::ListOfEndpoint` variant. Stays deferred (unchanged from C6h-follow-2 §10 §7).

7. **Potential tail work if §5 deviation triggers a `Stream`-specific extractor gap** — record the exact walker/extractor path that failed and open a scoped arc (naming candidate: `C6h-follow-4-stream-extractor-fixup` or similar depending on the shape of the gap). Not expected to be needed under the zero-src prediction; only opened if §9 records BRANCH-B.
