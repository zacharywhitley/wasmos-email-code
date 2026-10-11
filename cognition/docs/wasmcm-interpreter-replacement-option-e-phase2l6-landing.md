# Option E Phase 2ℓ.6 — variant-shape return marshaling in sig-typed cross-scope trampoline

**Date:** 2026-08-17.
**Status:** wit-js-bindgen code landed + merged to `main` + pushed
(commit `a88e3a4`). Cognition transpile regenerated with the new
emitter and pin bumped. **End-to-end bench still traps.** The
Phase 2ℓ.6 fix DID emit exact-size variant marshaling + discriminant
guards (24 sites in the transpile output), but the observed trap is
INDEPENDENT of the shapes those cover — six aggregate returns with
non-resolvable arm layouts still degrade to the Phase 2ℓ.5 8-byte
fallback, and one of those is the likely trap origin. Deferred as
Phase 2ℓ.7.
**A/B measurement:** UNVALIDATED (guest still panics before completing
inference).
**Parent:** [Phase 2ℓ landing (Phase 2ℓ.6 was §5's follow-on scope)](./wasmcm-interpreter-replacement-option-e-phase2l-landing.md).

---

## 0. TL;DR

1. Phase 2ℓ.6 lands the `WitPrimType::Variant { size, align, disc_size,
   num_cases }` extraction + trampoline emission in wit-js-bindgen.
   Covers `result<A, B>` / `option<T>` / general `variant { … }` at
   wac-plug INTERNAL boundaries where the sig-typed extractor is the
   only source of the WIT type.
2. Emitted code uses EXACT-size memcpy (2 bytes for `result<enum,
   enum>` on wasm32, not the historic 8-byte fallback) plus a
   fail-loud discriminant guard that throws on out-of-range wire disc.
3. 4 new tests (2 shape + 2 round-trip) cover fixtures 9B
   (`result<enum, enum>`) and 9C (general 3-case variant). 34
   snapshots regen'd (preamble-only drift from ab3e5cf). All 43
   transpile integration tests + all 58 snapshot tests green.
4. Bench replay: SAME trap as post-Phase 2ℓ.5. 10-frame chain rooted
   in Rust panic infrastructure (`abort → rust_begin_unwind` at
   wasm-function[221 → 106]). Last successful host primitive =
   `fs-preopen-name(0) → "/models"`; no `fs-open` fires. Stdout
   empty (guest never prints).
5. Six remaining Aggregate 8-byte fallbacks in the transpile output —
   ALL variant shapes with non-POD arm payloads Phase 2ℓ.6's
   `arm_layout` helper can't resolve (see §4). One of these is the
   probable trap origin. Deferred as Phase 2ℓ.7.

---

## 1. What landed in wit-js-bindgen

Commit `a88e3a4` on `main` (also on the feature branch
`feat/fix-boundary-sig-type-index-and-compound-list-trampolines`),
pushed to origin. 43 files changed, +2396 / -128.

### 1.1 Extractor extensions

`src/emit/transpile.rs::extract_boundary_sigs_all_scopes`:

* `WitPrimType::Scalar` gained `byte_size` + `byte_align` fields.
  Needed for `arm_layout` to resolve typed-ref scalars (enums;
  primitives-via-defined-map) when computing variant arm layouts.
* `WitPrimType::Variant { size, align, disc_size, num_cases }`
  captures canonical-ABI byte layout for resolved variant/option/
  result/enum shapes.
* `defined_to_prim` gained `Variant` / `Option` / `Result_` arms.
  Enum stays as `Scalar { slots: 1, .. }` but with correct byte
  layout so variant arms referencing enum-typed defined refs resolve.
* Helpers `arm_layout` (resolves per-arm byte layout via defined map)
  and `variant_layout` (combines disc + arms per canonical-ABI
  `align_up`) added.

### 1.2 Emitter extensions

`src/emit/transpile.rs::emit_cross_scope_trampoline_body`:

* `Variant { .. }` added to the `indirect_return` matcher.
* Return-side stanza emits EXACT-size memcpy of the resolved variant
  bytes into the caller's return-area plus a fail-loud discriminant
  guard that throws with the boundary name when the wire disc is
  out of `[0, num_cases)`.
* Arg-side variant fall-through preserved (arg-position variants are
  rare enough at wac-plug boundaries that the pass-through-as-raw-slot
  path suffices; only return-position needed exact-byte marshaling).

### 1.3 Test coverage

* Fixtures `9B-nested-result-boundary.wasm` (`result<enum status-
  code, enum err-code>` = 2 bytes) and `9C-nested-variant-boundary.
  wasm` (`variant { tick, ping(u32), reset }` = 8 bytes at align 4)
  hand-authored + composed via `wac plug`. Round-trip through Node,
  bytes-exact. 9B's socket writes sentinel bytes past the 2-byte
  return-area and verifies they survive — a Phase 2ℓ.5 pre-fix run's
  8-byte memcpy would clobber them.
* 43 transpile integration tests: green (39 pre-existing + 4 new).
* 58 snapshot tests: green (34 re-blessed for the marshal.rs preamble
  drift from ab3e5cf, no emitter behavior changes flowed into any
  snapshot per manual pre-bless diff inspection).
* 15 lib unit + 5 jspi + 10 resource-table + 4 walker tests: green.

## 2. Cognition-side changes

**Local main (UNPUSHED):**

* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs.pin`
  — wit-js-bindgen SHA bumped from `ab3e5cf` to `a88e3a4`. Output
  hash changed from `33288fd1…` to `165ee8b5…` (new emitter surface
  emits 24 exact-size variant marshalings and 24 disc guards).
* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs`
  — regenerated 728 KB output (untracked per `.gitignore`).
* `docs/wasmcm-interpreter-replacement-option-e-phase2l6-landing.md`
  — this document.

Nothing else touched. Peer's Lane 2 f16 WIP under `web/src/embed-e5/`
and `web/src/embed/` left in place. `docs/wasmcm-interpreter-replacement-option-e-phase2l-landing.md`
UNCHANGED (Phase 2ℓ.6 supersedes rather than amends).

## 3. Bench result after the fix

Load-stamped run at 2026-08-17T14:05Z, load-avg 1m ≈ 32:

```
$ node web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs
bench-runtime-wasi-nn-ort-hostboundary: promisingFn threw: unreachable
RUN: inference_ms=NaN wall_ms=931.4 compile_ms=22.1 instantiate_ms=8.2 \
     prewarm_ms=785.1 promising_reachable=true argmax=-1 \
     argmax_value=NaN samples=0 outcome=threw path=hostboundary \
     outcome_detail="unreachable"
CORR: argmax=-1 argmax_expected=470 pass=false
```

Full stack trace (stack-instrumented reproducer):

```
STACK: RuntimeError: unreachable
    at wasi_nn_ort_mobilenet_smoke.wasm.abort  (fn 221)
    at std::sys::pal::wasi::abort_internal      (fn 126)
    at std::process::abort                       (fn  95)
    at ___rust_abort                             (fn 103)
    at ___rust_start_panic                       (fn  65)
    at rust_panic                                (fn 100)
    at std::panicking::panic_with_hook           (fn  88)
    at panic_handler                             (fn  85)
    at ___rust_end_short_backtrace::panic_handler0 (fn 84)
    at rust_begin_unwind                         (fn 106)
```

**BYTE-IDENTICAL to the post-Phase 2ℓ.5 trap in the previous landing
doc §3.** Same wasm module, same 10-frame chain (V8 truncates at 10
for wasm-only chains). Rust panic infrastructure, no user-code frames
visible past `rust_begin_unwind`.

Host-primitive trace (instrumented reproducer wrapping the primitives
bag with entry/exit logging):

```
[HOST] args-count()      = 2
[HOST] args-get(0)       = /models/mobilenetv2.ort
[HOST] args-get(1)       = /models/mobilenetv2_sample.bin
[HOST] args-count()      = 2               ← wasi-rs probe repeat
[HOST] args-get(0)       = /models/mobilenetv2.ort
[HOST] args-get(1)       = /models/mobilenetv2_sample.bin
[HOST] env-count()       = 0
[HOST] fs-preopen-count() = 1
[HOST] fs-preopen-name(0) = /models
< trap >
```

**No `fs-open`, no `fs-read`, no `fs-stat`, no `stream-stderr-write`.**
Stdout empty. Guest never reaches any post-preopen primitive.

Signal matches [Phase 2ℓ trap diagnosis §2](./wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md#2-instrumented-trace-last-successful--trap)
verbatim.

## 4. Attribution — Phase 2ℓ.7 (the follow-on gap)

The Phase 2ℓ.6 emitter DID cover the specific shape flagged in the
Phase 2ℓ.5 landing doc §5 (`result<Scalar, Scalar>` and
`result<enum, enum>` variants) — 24 sites in the transpile output now
emit exact-size (2-byte) memcpy + disc guard for these. **None of
those guards fired at bench time** (a fired guard would surface as
`Error: cross-scope variant discriminant N out of range …` in the
outer `outcome_detail`, not `"unreachable"`).

Six aggregate returns still degrade to the Phase 2ℓ.5 8-byte
fallback in the fresh transpile output. All are wac-plug INTERNAL
boundaries where the return has an arm whose byte layout Phase 2ℓ.6's
`arm_layout` cannot resolve:

| Boundary | Return shape | Why arm_layout fails |
| --- | --- | --- |
| `wasi:filesystem/types#[method]descriptor.stat`     | `result<descriptor-stat, error-code>` | `descriptor-stat` contains `option<datetime>` — non-POD, so RecordPod extraction bails; the referred defined idx maps to Aggregate |
| `wasi:filesystem/types#[method]descriptor.get-flags` | `result<descriptor-flags, error-code>` | flags aren't handled by `arm_layout` (missing arm) |
| `wasi:io/streams#[method]input-stream.read`         | `result<list<u8>, stream-error>` | list<u8> arm is 8 bytes (resolvable) but `stream-error` is a variant defined earlier; its own Variant layout should resolve, but the arm-of-a-variant path may need transitive lookup |
| `wasi:io/streams#[method]input-stream.blocking-read` | same as above | same |
| `wasi:nn/inference#[method]graph-execution-context.compute` | `result<_, error>` | wasi:nn error is a compound variant |
| `wasi:filesystem/types#[method]descriptor.stat` (2nd emission) | same as row 1 | separate scope, same underlying shape |

The two `descriptor.stat` sites are the most probable trap origin.
The p1 adapter's `Descriptors::new` walks preopens and — per
`wasmtime-wasi-preview1-component-adapter` source — calls both
`get_type()` AND `stat()` on each preopen'd descriptor to populate its
internal `Descriptor` record. Phase 2ℓ.6 fixed `get_type` (2-byte
result-of-enum-enum); `stat` is still on the 8-byte fallback (should
be 48 bytes for `descriptor-stat`). Over-writing 8 bytes into a
48-byte return-area corrupts the low 8 of the record; wit-bindgen's
Rust dispatch reads the corrupted `descriptor-type` disc byte from
offset 0 and panics on invalid enum discriminant (compiled with
`panic=abort`, so no stderr write before trap).

Fix scope estimate for Phase 2ℓ.7: extend `arm_layout` to walk
`descriptor-stat`-shape records with option/list fields (returning
their canonical-ABI byte size even when not POD), extend `defined_to_prim`
to handle `Flags` (canonical byte layout is `f.repr()`-driven, mirrors
js.rs's `size_of` computation for the flags case), and add a `List`
arm to `arm_layout` (list is always 8 bytes: ptr + len).
Fixture-drive with a `9D-nested-result-record-boundary.wasm` and a
`9E-nested-result-list-boundary.wasm` following the 9B/9C pattern.
Estimated ~100-200 LOC extension.

Confidence for the attribution: HIGH that at least one of the six
remaining Aggregate fallbacks is the trap origin (Phase 2ℓ.5 landing
doc §3.1 forecast this class); MEDIUM specifically for `descriptor.stat`
being the load-bearing one (matches the p1 adapter's known call graph;
consistent with the pre-`fs-open` trap position).

## 5. Files touched

**wit-js-bindgen (main, PUSHED):**

* `main` fast-forwarded to `a88e3a4` (was `4232ce4`).
* `feat/fix-boundary-sig-type-index-and-compound-list-trampolines`
  also at `a88e3a4` (was `ab3e5cf`).
* `src/emit/transpile.rs`: +644 lines / -14 lines net (Variant
  extraction + emission + Scalar byte_size/byte_align extension).
* `tests/fixtures/wat/9B-plug.wat` + `9B-socket.wat` + `9C-plug.wat`
  + `9C-socket.wat`: new fixture WATs.
* `tests/fixtures/wasm/9B-nested-result-boundary.wasm` +
  `9C-nested-variant-boundary.wasm`: new fixture composed .wasm.
* `tests/fixtures/wat/README.md`: fixture docs for 9B + 9C.
* `tests/transpile.rs`: +160 lines (4 new tests — 2 shape, 2 round-trip).
* `tests/expected/*/w.mjs` (34 files): re-blessed for marshal.rs
  preamble drift.

**Cognition (local main, UNPUSHED):**

* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs.pin`
  — wit-js-bindgen SHA bumped, output SHA changed.
* `docs/wasmcm-interpreter-replacement-option-e-phase2l6-landing.md`
  — this document.

**wasi-rs / wasmtime:** NOT modified.

## 6. Ceiling verdict + Option E deployment status

* Phase 2j's 60× interpreter-vs-direct-ORT ceiling — the value the
  Phase 2ℓ arc was designed to reproduce end-to-end in cognition —
  **remains UNVALIDATED.** The guest still cannot complete inference;
  the wall-time and inference-time numbers in §3 are traps at the
  same pre-preopen-walk site as Phase 2ℓ.5.
* **Option E is NOT deployed in cognition's ORT adopt lane.** Phase
  2ℓ.6 closed the variant-shape marshaling gap in wit-js-bindgen, but
  the downstream aggregate-with-non-POD-arm fallbacks remain and one
  of them is the load-bearing trap.
* **Handoff path (Phase 2ℓ.7):** extend the sig-typed extractor's
  `arm_layout` + `defined_to_prim` to compute byte layouts for
  non-POD records (walking through option/list/nested variant fields
  via canonical-ABI aligned-sum), for flags (`f.repr()`-driven), and
  for lists (always 8 bytes). Fixture 9D would exercise
  `result<record-with-option-fields, enum>` (the descriptor-stat
  shape); 9E would exercise `result<list<u8>, variant>` (the
  stream-read shape). Same emitter pathway as Phase 2ℓ.6; only the
  extraction side needs the fix.

## 7. Cross-refs

* Previous landing (Phase 2ℓ.5):
  [`wasmcm-interpreter-replacement-option-e-phase2l-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l-landing.md)
* Grandparent (trap diagnosis):
  [`wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md)
* wit-js-bindgen fix commit:
  `feat(transpile): Option E Phase 2ℓ.6 — variant-shape return marshaling`
  at `tegmentum/wit-js-bindgen`, commit `a88e3a4`.
* Previous wit-js-bindgen pin (post-Phase 2ℓ.5): `ab3e5cf`.
* New wit-js-bindgen pin (post-Phase 2ℓ.6): `a88e3a4`.
