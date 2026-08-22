# Phase C C6h-follow-1 — stream<error-context> fixture 50 (snapshot-only shape lock)

Deferred follow-up from Phase C C6h (error-context cross-scope bridge) tracked at `docs/design-async-phase-c6h-error-context-bridge.md:604` ("C6h-follow-1: `stream<error-context>` fixture 50. Verifies the stream pump also invokes `_bridgeErrorContext` (via the same copyCross closure — no new emit code). WAT + snapshot only. Scope: +~100 lines WAT, +~900 lines fixture 50 root.mjs, +1 snapshot test line. No src/ changes."). This arc redeems that debt. Baseline: `origin/main` at `580de9f` (Phase C C8-runtime-fixup-1 rebless of fixture 46-runtime landed). Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c6h-follow-1` (branch `phase-c-c6h-follow-1`).

## §0. TL;DR (one-paragraph plain-English)

Fixture 49 (`tests/fixtures/wat/49-composed-async-error-context.wat:1-102`) locks the C6h `_bridgeErrorContext` copyCross closure for `future<error-context>`. Fixture 50 mirrors it verbatim with the payload changed to `stream<error-context>`. The emit-side dispatch splits into (a) the payload prim resolver `valtype_to_prim` at `src/emit/transpile.rs:2169-2189` which unwraps the inner `error-context` via `prim_to_wit` at `src/emit/transpile.rs:2014` (post-C6h widening at `src/emit/transpile.rs:2049` returns `WitPrimType::ErrorContext`), (b) the outer wrap into `WitPrimType::Endpoint { side: EndpointSide::StreamReadable, payload_prim }` at `src/emit/transpile.rs:2734-2742`, and (c) the elemDesc factory `element_descriptor_pair_for_prim` at `src/emit/transpile.rs:6636-6639` which emits `copy: _writeU32(_readU32)`, `copyCross: _bridgeErrorContext`, `size: 4, align: 4` regardless of endpoint side. The `EndpointSide::StreamReadable` variant renders to `"stream.readable"` via `impl EndpointSide::as_str` at `src/emit/transpile.rs:920-923`. So the fixture-50 snapshot differs from fixture 49 in exactly one place: the `side` string literal argument on the emitted `_bridgeEndpoint(...)` call. The `_bridgeEndpoint` pump at `src/marshal.rs:558-666` already routes `isStream = side.startsWith("stream.")` (line 580) into a `while (true)` loop that calls the same `elemDesc.copyCross` closure at 611-614 / 634-637 (identical for stream and future). No src/ code changes required — this is coverage consolidation, not a widening arc.

## §1. Fences (numbered — referenced by later steps)

**#F-1. Zero snapshot rebless for any pre-existing fixture.** Only `tests/expected/50-composed-async-stream-error-context/root.mjs` is new; every other file under `tests/expected/` byte-identical. Tripwire: `git diff main..HEAD --name-only -- tests/expected/ | rg -v '^tests/expected/50-composed-async-stream-error-context/' | wc -l` == 0.

**#F-2. Zero src/ edits.** No new WitPrimType variant, no new resolver widenings, no new elemDesc arm, no new runtime helper. The C6h landing already made `_bridgeErrorContext` (defined at fixture 49 snapshot lines 707-712) and its dispatch through the factory reachable from any `Endpoint { side: *, payload_prim: WitPrimType::ErrorContext }` regardless of `side`. Tripwire: `git diff main..HEAD -- src/ | wc -l` == 0.

**#F-3. Fixture 49 snapshot byte-identical.** `tests/expected/49-composed-async-error-context/root.mjs` (2013 lines per current `wc -l`) unchanged. Tripwire: `git diff main..HEAD -- tests/expected/49-composed-async-error-context/ | wc -l` == 0.

**#F-4. Fixture 48 snapshot byte-identical.** `tests/expected/48-composed-async-string/root.mjs` (2013 lines) unchanged. Tripwire: `git diff main..HEAD -- tests/expected/48-composed-async-string/ | wc -l` == 0.

**#F-5. Fixtures 45 / 46 / 47 / 46-runtime / 4A snapshots byte-identical.** Same rationale as #F-3 / #F-4 for every prior C6* / C8* landing. Tripwire: `git diff main..HEAD -- tests/expected/4{5,6,6-runtime,7,A}-* tests/expected/46-composed-async-record-pod-runtime/ | wc -l` == 0.

**#F-6. Async 40-44 fixture snapshots byte-identical.** JS_P3_WAITABLES prelude unchanged (no new helper additions), so every async single-instance fixture stays byte-identical. Tripwire: `git diff main..HEAD -- tests/expected/4[0-4]-* | wc -l` == 0.

**#F-7. Sync fixtures byte-identical.** No JS_RUNTIME edits. Tripwire: `git diff main..HEAD -- tests/expected/{03,05,06,07,08,09,10,12,14,20,21,22,23,30,31,32,33,34,35}-* tests/expected/{50,51,52,53,60,61,62,63,70,71,72,80,81}-* tests/expected/9X-* tests/expected/A{0,1,2}-* | wc -l` == 0. (Explicit for `tests/expected/50-include-basic/` since fixture 50-composed-async-stream-error-context shares the numeric prefix but uses a full hyphenated name — the two subdirectories coexist without collision.)

**#F-8. Fixture 50's WAT is a strict textual clone of fixture 49's WAT with three localized substitutions.** (i) `(future error-context)` → `(stream error-context)` at the type-def site, (ii) `$fut_ec` → `$stream_ec` identifier rename for readability, (iii) header comments updated. Nothing else changes. Tripwire: `diff -u tests/fixtures/wat/49-composed-async-error-context.wat tests/fixtures/wat/50-composed-async-stream-error-context.wat | rg -c '^[+-]' <= ~40 lines` (bounded by comment block + 4 substitution sites).

**#F-9. Fixture 50 snapshot differs from fixture 49 snapshot by exactly one line.** The `_bridgeEndpoint(...)` trampoline site (fixture 49 line 2004, `src/emit/transpile.rs:920-923` renders `"future.readable"` vs `"stream.readable"`). Everything else — the elemDesc literal, the prelude, the `_bridgeErrorContext` helper, the `_errCtxRefcountTable` reference, the two-scope scheduler-set init — byte-identical. Tripwire: `diff tests/expected/49-composed-async-error-context/root.mjs tests/expected/50-composed-async-stream-error-context/root.mjs | rg -c '^[<>]'` == 2 (one `<` + one `>` for the single divergent line).

**#F-10. Fixture 50 snapshot emits `_bridgeEndpoint(...)` with `"stream.readable"` and the ErrorContext copyCross closure verbatim.** Tripwire: `rg -c '_bridgeEndpoint\([^)]*, "stream\.readable", \{ copy: \(m, src, dst\) => _writeU32\(m, dst, _readU32\(m, src\)\), copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc\) => _bridgeErrorContext\(srcMem, srcOff, dstMem, dstOff\), serialize: \(\) => \{\}, size: 4, align: 4 \}\);' tests/expected/50-composed-async-stream-error-context/root.mjs` >= 1.

**#F-11. Fixture 50 prelude embeds `_bridgeErrorContext` and `_errCtxRefcountTable` byte-identical to fixture 49.** JS_P3_WAITABLES is embedded when any async surface is seen (`async_surface_seen == true`); `(stream error-context)` triggers it identically to `(future error-context)`. Tripwire: `rg -c 'function _bridgeErrorContext\(srcMem, srcOff, dstMem, dstOff\)' tests/expected/50-composed-async-stream-error-context/root.mjs` == 1 AND `rg -c 'const _errCtxRefcountTable = _makeHandleTable\(\)' tests/expected/50-composed-async-stream-error-context/root.mjs` == 1.

**#F-12. Snapshot-only — no runtime driver, no `roundtrip.rs` test, no `#[ignore]` flip.** No Node driver script under `tests/drivers/`; no addition to `tests/roundtrip.rs` (if present); no `#[ignore]` removal. Every `#[ignore]` attribute on any test in the repo stays as landed. Tripwire: `git diff main..HEAD -- tests/ | rg -c '^-#\[ignore'` == 0 AND `git diff main..HEAD --name-only -- tests/ | rg -v '^tests/(fixtures/(wat|wasm)/50-composed-async-stream-error-context\.(wat|wasm)|expected/50-composed-async-stream-error-context/root\.mjs|snapshots\.rs)$' | wc -l` == 0.

**#F-13. `.d.ts` for fixture 50 is not emitted.** `run_transpile_wasm` at `tests/snapshots.rs:40-55` writes only `.mjs`. Tripwire: `ls tests/expected/50-composed-async-stream-error-context/ | wc -l` == 1 AND that one file is `root.mjs`.

**#F-14. `snapshots.rs` grows by exactly one line.** One `#[test] fn composed_async_stream_error_context() { run_transpile_wasm("50-composed-async-stream-error-context", "50-composed-async-stream-error-context", Some("root")); }` insertion after `tests/snapshots.rs:137` (the existing `composed_async_error_context` test). Tripwire: `git diff main..HEAD -- tests/snapshots.rs | rg -c '^\+' == git diff main..HEAD -- tests/snapshots.rs | rg -c '^-'` differs by exactly 1.

**#F-15. Fixture 50 `.wasm` blob is checked in and reproducible from the WAT.** One-shot `wasm-tools parse tests/fixtures/wat/50-composed-async-stream-error-context.wat -o tests/fixtures/wasm/50-composed-async-stream-error-context.wasm`. Tripwire: `wasm-tools parse tests/fixtures/wat/50-composed-async-stream-error-context.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/50-composed-async-stream-error-context.wasm` returns "identical". Local wasm-tools pinned to 1.254 (matches the version present at `/opt/homebrew/bin/wasm-tools --version`; matches the C6h Fixture 49 pin per `docs/design-async-phase-c6h-error-context-bridge.md:623`).

**#F-16. No collision with the `50-include-basic` sync fixture.** `tests/fixtures/50-include-basic/` (a WIT-source-directory input under `run_named`) and `tests/expected/50-include-basic/` (its snapshot dir) are unrelated to the new `tests/fixtures/wat/50-composed-async-stream-error-context.wat` / `tests/fixtures/wasm/50-composed-async-stream-error-context.wasm` / `tests/expected/50-composed-async-stream-error-context/root.mjs` triple. Snapshot-discovery in `tests/snapshots.rs:40-55` (`run_transpile_wasm`) keys entirely on the explicit `name` argument; there is no numeric-prefix pattern-matching. Tripwire: `ls tests/expected/50-*` returns TWO entries post-C6h-follow-1.

## §2. Scope

**In-scope:**
1. `tests/fixtures/wat/50-composed-async-stream-error-context.wat` (new, ~100 LoC — clone of `tests/fixtures/wat/49-composed-async-error-context.wat:1-102` with the payload changed from `(future error-context)` to `(stream error-context)` at two sites plus header/identifier updates per §5).
2. `tests/fixtures/wasm/50-composed-async-stream-error-context.wasm` (new, regenerated one-shot via `wasm-tools parse`; comparable size to `tests/fixtures/wasm/49-composed-async-error-context.wasm`).
3. `tests/expected/50-composed-async-stream-error-context/root.mjs` (new, ~2013 LoC — clone of `tests/expected/49-composed-async-error-context/root.mjs` with one line divergence at line 2004; see §5).
4. `tests/snapshots.rs` (+1 line after line 137 per §5).

**Out-of-scope (see §6):**
- Any `src/` edit.
- Any change to `src/marshal.rs` runtime helpers.
- Fixture 51 (`list<error-context>`) — C6h §10 §Follow-2 defers, and the C6h §10 "two-table migration" (`_liftErrorContext`/`_lowerErrorContext` → `_errCtxRefcountTable`) blocks it. Stays deferred here.
- Runtime driver / Node harness / `roundtrip.rs` test / `#[ignore]` flip.
- Fixture 49's WAT or snapshot.
- Any new Layer-1 (`p3_c6h_follow_1_*`) test — the shape-lock IS the snapshot; extra Layer-1 substring assertions add no coverage the snapshot doesn't already carry. (Contrast fixture 49's C6h §8 Layer-1 tests which additionally validated the four resolver widenings — C6h-follow-1 doesn't widen anything, so no new resolver contract to lock.)
- `--features asyncify` code changes — asyncify's cfg-gated tests (`tests/asyncify.rs`, `tests/prepare_asyncify.rs`) do not reference fixture 50 and stay untouched.

## §3. Reachability audit — five questions with cited answers

**Q1. Is the payload resolver reachable for `(stream error-context)` in the sig-typed / cross-scope trampoline path fixture 49 already exercises?**

Yes. `ComponentDefinedType::Stream(inner)` at `src/emit/transpile.rs:2734-2742` resolves `inner` (a `ComponentValType`) via `valtype_to_prim` at `src/emit/transpile.rs:2169-2189`. When `inner = ComponentValType::Primitive(PrimitiveValType::ErrorContext)`, that dispatches to `prim_to_wit` at `src/emit/transpile.rs:2014-2050`, which post-C6h returns `WitPrimType::ErrorContext` (widening at line 2049). The outer wrap at 2739-2742 produces `WitPrimType::Endpoint { side: EndpointSide::StreamReadable, payload_prim: WitPrimType::ErrorContext }`. Symmetrical to fixture 49's `Future(inner)` at 2724-2733 which produces `EndpointSide::FutureReadable`.

**Q2. Does the emitted trampoline body dispatch identically for stream vs future payloads?**

Yes — dispatch is identical except for the emitted `side` string literal. The `_bridgeEndpoint(...)` call site in the two-scope trampoline (fixture 49 snapshot line 2004) receives its side arg from `EndpointSide::as_str` (`src/emit/transpile.rs:920-923`): `FutureReadable → "future.readable"`, `StreamReadable → "stream.readable"`. The elemDesc arg is produced by `element_descriptor_pair_for_prim(payload_prim)` — the *payload_prim* is `WitPrimType::ErrorContext` in both cases, so the elemDesc literal is byte-identical. Runtime pump at `src/marshal.rs:580` (`const isStream = side.startsWith("stream.");`) then loops via `while (true)` (line 589) with `if (!isStream) break;` termination guards at lines 622 and 645 — but the per-rendezvous body invokes `elemDesc.copyCross` at 611-614 / 634-637 identically.

**Q3. Is `_bridgeErrorContext` in the prelude for fixture 50 automatically?**

Yes. `_bridgeErrorContext` lives in JS_P3_WAITABLES at `src/marshal.rs:~1093` (as authored in C6h Step 2; see `docs/design-async-phase-c6h-error-context-bridge.md:245-293`). JS_P3_WAITABLES is embedded whenever `async_surface_seen == true`; `(stream error-context)` sets that flag identically to `(future error-context)`. Verified: `tests/expected/49-composed-async-error-context/root.mjs:707-712` contains the helper body, and fixture 50's snapshot will contain the same body byte-identical.

**Q4. Does `stream error-context` compile under the current wasm-tools pin?**

Yes. Local `wasm-tools --version` reports `1.254.0`, matching the pin used to regenerate fixture 49 (`docs/design-async-phase-c6h-error-context-bridge.md:623`). `wasm-tools 1.254` accepts `(future error-context)` today (fixture 49 rebuilds cleanly); `(stream error-context)` uses the identical parser productions — `PrimitiveValType::ErrorContext` (0x64) appears inside a `Stream` component-defined-type — verified via successful precedent in existing async-stream fixtures (e.g., `tests/fixtures/wat/41-stream-bytes.wat`, `42-stream-record.wat`, and `docs/design-async-phase-c6f-multi-instance-fixture45.md` §2 discussion of `Stream(inner)` parity). No parser widening required.

**Q5. Does `_liftErrorContext` / `_lowerErrorContext` play any role in the shape-lock, per the task brief's mention?**

No — the task's phrasing "Emitted `_liftErrorContext` / `_lowerErrorContext` calls in the snapshot are the shape-lock" is a slight terminology drift. The cross-scope endpoint-payload path never invokes `_liftErrorContext` / `_lowerErrorContext`. Those two helpers live in JS_RUNTIME at `src/marshal.rs:125-134` (referenced from `tests/expected/49-composed-async-error-context/root.mjs:123-134`) and serve DIRECT param/return-position error-context wrap/unwrap on JS-caller boundaries — they do NOT fire from `_bridgeEndpoint`'s pump or from a `copyCross` closure. The real shape-lock for `stream<error-context>` is the elemDesc's `copyCross: (...) => _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` closure at the fixture 50 trampoline site (byte-identical to fixture 49 line 2004 with `"stream.readable"` in place of `"future.readable"`). The design records this precisely below (see §5 shape-lock literal and §9 verification greps). `_liftErrorContext` / `_lowerErrorContext` remain unconditionally present in fixture 50's snapshot at lines 123-128 (matching every fixture that embeds JS_RUNTIME), but they are NOT what fixture 50 proves.

## §4. Non-goals — why no new Layer-1 tests

The C6h main-arc Layer-1 suite (`p3_c6h_element_descriptor_pair_for_prim_error_context_emits_bridge`, `p3_c6h_type_resolvers_return_error_context_variant`, `p3_c6h_composed_async_fixture_49_snapshot_emits_error_context_bridge_site`, `p3_c6h_bridge_error_context_prelude_bumps_refcount` per `docs/design-async-phase-c6h-error-context-bridge.md:451-553`) already locks: (i) the elemDesc factory arm shape, (ii) the WitPrimType::ErrorContext variant existence, (iii) fixture 49's cross-scope bridge site + closure body, (iv) the prelude helper's refcount discipline. Fixture 50 adds no new emit contract — it only demonstrates that the SAME elemDesc arm is reachable via `EndpointSide::StreamReadable`. A snapshot-diff pass on fixture 50 (via `cargo test --test snapshots composed_async_stream_error_context`) IS the shape-lock; a further `p3_c6h_follow_1_*` substring test would restate the same assertion at a second layer without new coverage. Follows the C6m precedent (`docs/design-async-phase-c6m-sig-typed-trampoline-list-arm.md` §4) of ONE snapshot lock + ONE Layer-1 test only when the Layer-1 test refutes a regression the snapshot alone cannot detect — no such gap exists here.

## §5. Fixture / snapshot impact

**Fixture 50 WAT skeleton** (~100 LoC — line-for-line diff from fixture 49):

```
;; Fixture 50 — composed-async stream<error-context> hand-off between
;; two nested components. Producer canon-lifts `produce: async func()
;; -> stream<error-context>`; consumer canon-lowers it and re-exports
;; as `do-work`. Locks the C6h cross-memory error-context bridge
;; contract on the STREAM-endpoint path (sibling to fixture 49's
;; future-endpoint proof): the elemDesc factory arm emits
;; `copyCross: ... => _bridgeErrorContext` identically regardless of
;; whether the enclosing endpoint is a future or a stream; the
;; runtime pump (marshal.rs:580) discriminates via
;; `side.startsWith("stream.")` and loops the same copyCross closure.
;; See docs/design-async-phase-c6h-follow-1-stream-error-context.md §5.
;;
;; Structure mirrors fixture 49 exactly with `(stream error-context)`
;; in place of `(future error-context)`. The pump's `while (true)`
;; loop discipline for streams (vs futures' one-shot break) does not
;; affect emit — the copyCross closure body is byte-identical.
;;
;; Rebuild:
;;   wasm-tools parse \
;;     tests/fixtures/wat/50-composed-async-stream-error-context.wat \
;;     -o tests/fixtures/wasm/50-composed-async-stream-error-context.wasm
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
    (type $stream_ec (stream error-context))
    (type $produce_ty (func async (result $stream_ec)))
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
    (type $stream_ec (stream error-context))
    (type $produce_ty (func async (result $stream_ec)))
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

Textual delta from `tests/fixtures/wat/49-composed-async-error-context.wat`:
- Header comments 1-17 rewritten to name fixture 50 and the stream-vs-future rationale.
- Two `(future error-context)` sites (lines 39, 52) → `(stream error-context)`.
- Two `$fut_ec` identifiers (lines 39, 52) → `$stream_ec` (rename for readability; alias binding, no semantic impact).
- Rebuild-recipe line (line 15) points to fixture 50's WAT/wasm paths.

Every other WAT byte identical.

**Snapshot 50 root.mjs shape** — near-verbatim clone of `tests/expected/49-composed-async-error-context/root.mjs` (2013 lines). Divergence points expected in the blessed snapshot:

- **Line 2004 (sole meaningful divergence)** — the emitted `_bridgeEndpoint(...)` trampoline call site. Fixture 49's shape (`tests/expected/49-composed-async-error-context/root.mjs:2004`):
  ```
  return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "future.readable", { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), serialize: () => {}, size: 4, align: 4 });
  ```
  Fixture 50's shape at the analogous line — expected shape-locked byte-for-byte:
  ```
  return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "stream.readable", { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), serialize: () => {}, size: 4, align: 4 });
  ```
- **Possible: line 2008 `_liftFuture(values[0])` → `_liftStream(values[0])`.** The lift arm for the outer async return may differ if the transpile emitter routes `stream` returns through a distinct top-level lift path. To be confirmed at Step 2 bless (visual inspection). If it diverges, that's expected — but bounded to one additional line. Step 2's verification (§7) documents actual observed delta count and validates it stays ≤ ~3 lines.

**Snapshot-dir contents** — exactly one file: `tests/expected/50-composed-async-stream-error-context/root.mjs`. No `.d.ts` (`run_transpile_wasm` at `tests/snapshots.rs:40-55` writes only the `.mjs`; Fence #F-13).

**`tests/snapshots.rs` delta** — exactly one line inserted after line 137:
```
#[test] fn composed_async_stream_error_context() { run_transpile_wasm("50-composed-async-stream-error-context", "50-composed-async-stream-error-context", Some("root")); }
```
Placement matches the naming/ordering convention of the neighboring `composed_async_*` cluster (lines 132-139).

## §6. Non-goals (explicit)

1. **No `src/` edits.** No factory arm changes, no resolver widenings, no enum additions, no runtime helper additions. (Fence #F-2.)
2. **No fixture 51 (`list<error-context>`).** The C6h §10 §Follow-2 requires a new `WitPrimType::ListOfErrorContext` variant + a new elemDesc arm + a new `_copyListOfErrorContext` runtime helper (per-element `_bridgeErrorContext` in a body loop) — separate arc.
3. **No two-table migration.** `_liftErrorContext` / `_lowerErrorContext` continue to insert into `_errCtxTable` (JS_RUNTIME, refcount-less). The divergence documented at `docs/design-async-phase-c6h-error-context-bridge.md:82-83` stays deferred; C6h-follow-1 does not close it and no fixture in this arc exercises the divergence (both peers are wasm-canon endpoints, using `_errCtxRefcountTable`).
4. **No JS-caller ↔ wasm-canon round-trip fixture.** Blocked by the two-table migration.
5. **No new Layer-1 tests.** Explained in §4.
6. **No runtime driver, no Node harness, no `roundtrip.rs` test, no `#[ignore]` flip.** (Fence #F-12.)
7. **No `--features asyncify` code changes.** Asyncify-cfg-gated tests (`tests/asyncify.rs`, `tests/prepare_asyncify.rs`) reference their own fixtures; fixture 50 is not on any asyncify-gated code path.
8. **No pump-side runtime edit.** `_bridgeEndpoint` at `src/marshal.rs:558-666` already streams via `while (true)` with `isStream` termination — no changes needed to accommodate `stream<error-context>`.
9. **No refcount-audit assertion.** Whether the actual refcount transitions match the C6h §2 spec ("dst peer's drop refcount=1 → src drop refcount=0") is a runtime-observation claim; snapshot-only fixture 50 cannot prove it. Deferred to a wasmtime-round-trip variant (C8 arc). C6h §10 §Follow "Refcount audit" already tracks it.

## §7. Sequenced step list (machine-consumable — 4 steps + §11 fixup slot)

**Step 1 — Author fixture 50 WAT + regenerate wasm.**

- Files:
  - NEW `tests/fixtures/wat/50-composed-async-stream-error-context.wat` (~100 LoC per §5 skeleton).
  - NEW `tests/fixtures/wasm/50-composed-async-stream-error-context.wasm` (regenerated one-shot).
- Read-only sanity checks (run manually):
  - `wasm-tools parse tests/fixtures/wat/50-composed-async-stream-error-context.wat -o tests/fixtures/wasm/50-composed-async-stream-error-context.wasm` returns exit 0.
  - `wasm-tools validate --features all tests/fixtures/wasm/50-composed-async-stream-error-context.wasm` returns exit 0.
- Acceptance:
  - WAT compiles + validates under wasm-tools 1.254 (Fence #F-15).
  - No other files touched.
- Commit subject: `test(async-c6h-follow-1): Step 1 — fixture 50 WAT + .wasm (composed-async stream<error-context>, two-scope)`.

**Step 2 — Bless snapshot for fixture 50; visually verify the error-context emit shape.**

- Files:
  - NEW `tests/expected/50-composed-async-stream-error-context/root.mjs` (~2013 LoC — clone of fixture 49 with ~1-3 line divergences per §5).
  - MODIFIED `tests/snapshots.rs` — one new line after line 137 per §5 (Fence #F-14).
- Command:
  ```
  BLESS=1 cargo test --test snapshots composed_async_stream_error_context
  ```
- Post-bless visual verification:
  - `diff tests/expected/49-composed-async-error-context/root.mjs tests/expected/50-composed-async-stream-error-context/root.mjs | rg -c '^[<>]'` — expected exactly 2 lines (one `<` + one `>` for the trampoline `side` string swap) OR at most 4 lines if the outer `_liftFuture` → `_liftStream` swap also fires. Any larger delta is a regression signal — visually inspect the extra hunks and re-verify against the design's shape-lock.
  - `rg -c '_bridgeEndpoint\([^)]*"stream\.readable"[^)]*_bridgeErrorContext' tests/expected/50-composed-async-stream-error-context/root.mjs` >= 1 (Fence #F-10).
  - `rg -c 'function _bridgeErrorContext' tests/expected/50-composed-async-stream-error-context/root.mjs` == 1 (Fence #F-11).
  - `rg -c '_errCtxRefcountTable' tests/expected/50-composed-async-stream-error-context/root.mjs` >= 2 (table def + helper body reference).
  - `rg -c 'copy: \(\) => \{\}, serialize: \(\) => \{\}' tests/expected/50-composed-async-stream-error-context/root.mjs` should NOT match on any endpoint-payload copyCross site (would indicate degradation to the no-op stub — a regression on the C6h widening).
  - `ls tests/expected/50-composed-async-stream-error-context/` returns exactly `root.mjs` (Fence #F-13).
- Acceptance:
  - `cargo test --test snapshots composed_async_stream_error_context` — pass.
  - Snapshot bytes match the design's shape-lock.
- Commit subject: `test(async-c6h-follow-1): Step 2 — bless fixture 50 snapshot; stream endpoint arm emits _bridgeErrorContext copyCross verbatim`.

**Step 3 — Full default + `--features asyncify` snapshot verification (zero drift beyond the new fixture).**

- Commands:
  ```
  cargo test --test snapshots
  cargo test --features asyncify --test snapshots
  cargo test
  cargo test --features asyncify
  ```
- Post-verify tripwires (Fence tripwires from §1):
  - `git diff main..HEAD --name-only -- tests/expected/ | rg -v '^tests/expected/50-composed-async-stream-error-context/' | wc -l` == 0 (Fence #F-1).
  - `git diff main..HEAD -- src/ | wc -l` == 0 (Fence #F-2).
  - `git diff main..HEAD -- tests/expected/49-composed-async-error-context/ | wc -l` == 0 (Fence #F-3).
  - `git diff main..HEAD -- tests/expected/48-composed-async-string/ | wc -l` == 0 (Fence #F-4).
  - `git diff main..HEAD -- tests/expected/4[0-4]-* | wc -l` == 0 (Fence #F-6).
  - `git diff main..HEAD -- tests/ | rg -c '^-#\[ignore'` == 0 (Fence #F-12).
  - `git diff main..HEAD -- tests/expected/ | rg -c '\.d\.ts'` == 0 (Fence #F-13).
  - `wasm-tools parse tests/fixtures/wat/50-composed-async-stream-error-context.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/50-composed-async-stream-error-context.wasm` returns "identical" (Fence #F-15).
- Acceptance:
  - `cargo test` — 100% green; snapshot count grows by exactly 1 vs baseline.
  - `cargo test --features asyncify` — 100% green; asyncify snapshot count unchanged vs baseline.
- Commit subject: `test(async-c6h-follow-1): Step 3 — full-verify audit (default + asyncify) confirms zero drift outside fixture 50`.

**Step 4 — Commit and merge-prep.**

- Merge sequence: Steps 1-3 are already committed on `phase-c-c6h-follow-1`. No further code commits.
- Design close-out: fill in §11 POST-VERIFY OUTCOME below (Step 5 fixup slot).
- Commit subject: `docs(async-c6h-follow-1): Step 4 — §11 POST-VERIFY OUTCOME reconciles zero-drift snapshot lock + prelude-helper reachability under stream side`.

## §8. Test plan

Full test invocation post-C6h-follow-1:

```
cargo check --all-targets                                                # green (unchanged)
cargo test                                                               # 100% green, +1 snapshot
cargo test --features asyncify                                           # 100% green, +1 snapshot
cargo test --test snapshots composed_async_stream_error_context          # pass
cargo test --test snapshots -- --skip composed_async_stream_error_context # zero drift
```

Baseline count expectations (measured at `580de9f`):
- `cargo test --test snapshots`: baseline snapshot count = existing pass count + 1 (new fixture 50).
- No other test-target counts change.

## §9. Verification checklist (for the Verify agent)

Post-Step 3, before merge:

1. `cargo test` — all binaries 100% green; snapshot-test count grows by exactly 1 vs baseline.
2. `cargo test --features asyncify` — all binaries 100% green; no change in asyncify snapshot count.
3. `git diff main..HEAD -- src/ | wc -l` == 0 (Fence #F-2).
4. `git diff main..HEAD --name-only -- tests/expected/ | rg -v '^tests/expected/50-composed-async-stream-error-context/' | wc -l` == 0 (Fence #F-1).
5. `git diff main..HEAD -- tests/expected/49-composed-async-error-context/ tests/expected/48-composed-async-string/ tests/expected/47-composed-async-record-12/ tests/expected/46-composed-async-record/ tests/expected/46-composed-async-record-pod-runtime/ tests/expected/45-composed-async/ tests/expected/4A-composed-list-handle-string-sync/ tests/expected/4[0-4]-* | wc -l` == 0 (Fences #F-3, #F-4, #F-5, #F-6).
6. `git diff main..HEAD -- tests/expected/{03,05,06,07,08,09,10,12,14,20,21,22,23,30,31,32,33,34,35,60,61,62,63,70,71,72,80,81,50-include-basic,51-include-rename,52-include-transitive,53-include-cross-package,9X-*,A0-*,A1-*,A2-*}-* | wc -l` == 0 (Fence #F-7).
7. `diff tests/expected/49-composed-async-error-context/root.mjs tests/expected/50-composed-async-stream-error-context/root.mjs | rg -c '^[<>]'` <= 4 (Fence #F-9 — bounded delta).
8. `rg -c '_bridgeEndpoint\([^)]*, "stream\.readable", \{ copy: \(m, src, dst\) => _writeU32\(m, dst, _readU32\(m, src\)\), copyCross: \(srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc\) => _bridgeErrorContext\(srcMem, srcOff, dstMem, dstOff\), serialize: \(\) => \{\}, size: 4, align: 4 \}\);' tests/expected/50-composed-async-stream-error-context/root.mjs` >= 1 (Fence #F-10).
9. `rg -c 'function _bridgeErrorContext\(srcMem, srcOff, dstMem, dstOff\)' tests/expected/50-composed-async-stream-error-context/root.mjs` == 1 (Fence #F-11).
10. `rg -c 'const _errCtxRefcountTable = _makeHandleTable\(\)' tests/expected/50-composed-async-stream-error-context/root.mjs` == 1 (Fence #F-11).
11. `ls tests/expected/50-composed-async-stream-error-context/ | wc -l` == 1 AND `ls tests/expected/50-composed-async-stream-error-context/` == "root.mjs" (Fence #F-13).
12. `ls tests/expected/50-*` returns TWO entries: `50-composed-async-stream-error-context` and `50-include-basic` (Fence #F-16).
13. `git diff main..HEAD -- tests/ | rg -c '^-#\[ignore'` == 0 (Fence #F-12).
14. `git diff main..HEAD -- tests/expected/ | rg -c '\.d\.ts'` == 0 (Fence #F-13).
15. `wasm-tools parse tests/fixtures/wat/50-composed-async-stream-error-context.wat -o /tmp/check.wasm && diff -q /tmp/check.wasm tests/fixtures/wasm/50-composed-async-stream-error-context.wasm` returns "identical" (Fence #F-15).
16. `git log main..HEAD --oneline | wc -l` >= 4 (design + Steps 1, 2, 3; Step 4 may be part of the design commit's close-out fixup).

## §10. Deferred follow-ups (unchanged from C6h §10)

Restated verbatim from `docs/design-async-phase-c6h-error-context-bridge.md:602-611`, adjusted for what C6h-follow-1 does and does NOT close:

1. **C6h-follow-2: `list<error-context>` fixture 51 + `WitPrimType::ListOfErrorContext` variant + `_copyListOfErrorContext` runtime helper.** Requires src/ code additions (~30 LoC). Stays deferred here.
2. **Two-table migration** (`_liftErrorContext` / `_lowerErrorContext` → `_errCtxRefcountTable`). Blocks any JS-caller ↔ wasm-canon error-context round-trip fixture. Stays deferred here.
3. **Serialize widening for ErrorContext + JS-caller fixture 52** (`serialize: (m, val, dst) => _writeU32(m, dst, _lowerErrorContext(val))`). Depends on #2. Stays deferred here.
4. **Refcount audit under wasmtime harness (C8 arc)** — runtime observation of the refcount transitions across peer drops. Stays deferred here; snapshot-only fixture 50 cannot prove runtime semantics.
5. **`_bridgeErrorContext` variant for `error-context` inside compound aggregates** (e.g., `future<record { ctx: error-context, msg: string }>`). Compound-with-error-context arc. Stays deferred here.
6. **Layer-1 lint against pre-widening call forms.** Extend the C6m §10 §Follow-4 idea to also lint `_bridgeErrorContext` call sites for signature uniformity across all snapshots. Would catch a future signature drift automatically. Trivial to author once fixture 50 exists.

## §Risks

1. **Fixture 50 WAT toolchain acceptance for `(stream error-context)`.** Mitigation: same as C6h Fixture 49's Risk 5 (`docs/design-async-phase-c6h-error-context-bridge.md:623`) — wasm-tools 1.254 accepts `(future error-context)`; `(stream error-context)` uses identical parser productions inside a `Stream` component-defined-type. Pinned via rebuild-recipe comment in the WAT header.
2. **Snapshot delta exceeds the design's expected ≤ 3-4 line bound.** Root cause candidates: (a) the outer async lift arm routes stream and future through different top-level lift helpers (`_liftFuture` vs `_liftStream`), which would add ONE line; (b) an unforeseen scheduler-set init reordering when the outer return type changes. Mitigation: Step 2 visual verification (§7) computes the actual delta count. If > 4 lines, pause and inspect — the extra hunks may reveal a latent path divergence worth documenting in §11 rather than accepting silently.
3. **Fixture-50 sig-typed extractor gap (parallel to C6m §Q7).** If the sig-typed extractor keys the boundary as `<ns>#<fname>` for instance-wrapped imports and the emit-side lookup uses bare names (as C6m §11 Reconciliation surfaced for `list<tuple<Handle, String>>`), the fixture may fall through to a bare-passthrough `_bag["produce"]` shim instead of routing through `_bridgeEndpoint`. Mitigation: fixture 49 already uses the identical instance-wrapped shape (`(import "prod" (instance (export "produce" (func ...))))` at fixture 49 WAT lines 52-54) and routes through `_bridgeEndpoint` correctly per its snapshot line 2004 — so the extractor's Future path DOES hit the boundary-sigs lookup successfully for this shape. Symmetric behavior expected for the Stream path. If Step 2 bless surfaces a bypass, catalogue in §11 and open a separate arc (matches C6m §Q7 pattern).
4. **Wasm-tools version drift in CI.** Same as C6m Risk 7 (`docs/design-async-phase-c6m-sig-typed-trampoline-list-arm.md:249`): `.tool-versions:17` (if present) may pin an older wasm-tools. Mitigation: the .wasm blob is checked in and byte-frozen; CI verifies via re-parse tolerance, not re-generation. Step 2 documents the wasm-tools version used in the commit body.
5. **Someone re-blesses fixture 49 while blessing fixture 50.** Would violate Fence #F-3. Mitigation: Step 2 command `BLESS=1 cargo test --test snapshots composed_async_stream_error_context` targets ONLY the new fixture. Verify with `git status tests/expected/` immediately post-bless — should list ONE new subdir only, no `M` status on fixture 49's dir.

## §11. POST-VERIFY OUTCOME

**Landing summary** (Steps 1-3 committed on `phase-c-c6h-follow-1` atop baseline `580de9f`):

- Step 1 — `96357e8` `test(async-c6h-follow-1): Step 1 -- fixture 50 WAT + .wasm (composed-async stream<error-context>, two-scope)`. Adds `tests/fixtures/wat/50-composed-async-stream-error-context.wat` (106 lines) and `tests/fixtures/wasm/50-composed-async-stream-error-context.wasm` (binary). WAT delta from fixture 49 = the three substitutions specified in §5 (header comments + `(future error-context)` → `(stream error-context)` at 2 sites + `$fut_ec` → `$stream_ec` at 2 sites). `wasm-tools 1.254.0` accepts the input on the first attempt; validate `--features all` returns exit 0.
- Step 2 — `488135e` `test(async-c6h-follow-1): Step 2 -- bless fixture 50 snapshot; stream endpoint arm emits _bridgeErrorContext copyCross verbatim`. Adds `tests/expected/50-composed-async-stream-error-context/root.mjs` (2013 lines — matches fixture 49 line count exactly) and one line in `tests/snapshots.rs` (`#[test] fn composed_async_stream_error_context()`).
- Step 3 — `0aafed2` `test(async-c6h-follow-1): Step 3 -- full-verify audit (default + asyncify) confirms zero drift outside fixture 50`. Empty commit capturing fence tripwire verification + full-suite green.

Net LoC added: 106 (WAT) + binary (wasm) + 2013 (snapshot) + 1 (snapshots.rs) = 2120 lines of content + 1 blob.

**Verification observed:**

- `cargo test --test snapshots` — 67 passed, 0 failed (baseline + 1).
- `cargo test --features asyncify --test snapshots` — 68 passed, 0 failed (baseline + 1).
- `cargo test` (default full) — all binaries green.
- `cargo test --features asyncify` (full) — all binaries green.

Fence tripwire matrix — every fence in §1 passed as designed:
- F-1 (only fixture 50 in tests/expected/ diff): 0 unexpected paths — PASS.
- F-2 (zero src/ edits): 0 diff bytes — PASS.
- F-3 (fixture 49 byte-identical): 0 diff bytes — PASS.
- F-4 (fixture 48 byte-identical): 0 diff bytes — PASS.
- F-6 (async 40-44 byte-identical): 0 diff bytes — PASS.
- F-9 (delta from fixture 49): observed 4 lines (2 `<` + 2 `>`) — within design's ≤ 4-line bound — PASS.
- F-10 (`_bridgeEndpoint(..., "stream.readable", ...)` full literal match): 1 occurrence — PASS.
- F-11 (`_bridgeErrorContext` helper + `_errCtxRefcountTable` present in prelude): 1 + 1 — PASS.
- F-12 (no `#[ignore]` flips): 0 removals — PASS.
- F-13 (only `root.mjs` under fixture 50 dir; no `.d.ts`): 1 file, `root.mjs` — PASS.
- F-15 (wasm re-parse identical): `diff -q` reports "identical" — PASS.
- F-16 (two entries under `tests/expected/50-*`): 2 — PASS.

**Fixture 50 snapshot properties observed:**

- LoC count: 2013 (identical to fixture 49).
- The `_bridgeEndpoint(...)` cross-scope trampoline line lives at snapshot line **2004** (matches fixture 49's line 2004 exactly — no offset drift). Verbatim text:
  ```
          return _bridgeEndpoint(_schedulers, _instances[3], _retH, _schedulers, _instances[0], "stream.readable", { copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), serialize: () => {}, size: 4, align: 4 });
  ```
- Delta vs fixture 49: exactly **4** divergent lines (2 pairs = 2 `<` + 2 `>`):
  1. Line 2004 — the `_bridgeEndpoint(...)` `side` literal argument: `"future.readable"` → `"stream.readable"`. This is the sole *shape-locked* divergence — the elemDesc literal, closure body, prelude helper, `_errCtxRefcountTable` reference, and scheduler-set init are byte-identical.
  2. Line 2008 — the outer async return lift arm: `_liftFuture(values[0])` → `_liftStream(values[0])`. Predicted in §5 as "possibly present"; observed. Confirms the transpile emitter routes stream and future returns through distinct top-level lift helpers.
- The `_liftStream` swap is a bounded, expected divergence (design §5 anticipated it in the "possible" bullet).

**Sub-defects surfaced:** none. The stream-endpoint path exercises `_bridgeErrorContext` via the identical elemDesc factory arm as fixture 49; no sig-typed keying gap parity with C6m §Q7 surfaced (the extractor routed the instance-wrapped stream import through `_bridgeEndpoint` correctly, mirroring the future path); no pump-side stream-loop assertion divergence observed (snapshot-only fixture cannot prove runtime pump semantics, but the emit shape confirms the pump receives an elemDesc with the correct copyCross closure).

**Reconciliations:** none. Design's §5 "expected shape-locked byte-for-byte" prediction for line 2004 matched observation exactly. Design's §5 "possible: line 2008 `_liftFuture` → `_liftStream`" prediction was confirmed present (as expected). §7 Step 2 verification bound of "at most 4 lines" was hit exactly (not exceeded), so no §11 fixup was needed for delta overrun.

**Follow-up arcs unblocked:** none new. C6h §10 §Follow-1 ("stream<error-context> fixture 50") is now closed. Fixture 51 (`list<error-context>`, C6h §10 §Follow-2) remains blocked by the two-table migration (C6h §10 §Follow — two-table migration). All other C6h §10 deferred items stay deferred as documented in §10 above.
