# Option E Phase 2ℓ.7 — non-POD record + flags return marshaling + cross-scope alias resolution

**Date:** 2026-08-17.
**Status:** wit-js-bindgen code landed + merged to `main` + pushed
(commits `80caf8e` + `04471da`). Cognition transpile regenerated with
the new emitter and pin bumped. **End-to-end bench still traps.** The
Phase 2ℓ.7 fix closed the descriptor.stat + descriptor.get-flags
Aggregate 8-byte fallbacks (4 of 6 remaining wac-plug INTERNAL
boundary sites), producing exact-size (104-byte / 2-byte) memcpy plus
discriminant guards. **The load-bearing pre-`fs-open` trap origin was
NOT descriptor.stat/get-flags** — the trap position is byte-identical
to Phase 2ℓ.6's. Deferred as Phase 2ℓ.8.
**A/B measurement:** UNVALIDATED (guest still panics before completing
inference).
**Parent:** [Phase 2ℓ.6 landing](./wasmcm-interpreter-replacement-option-e-phase2l6-landing.md).

---

## 0. TL;DR

1. Phase 2ℓ.7 lands two `WitPrimType` extensions in wit-js-bindgen:
   `RecordAggregate { size, align }` (records with non-POD but
   memcpy-safe fields — option / nested-record / nested-variant /
   enum / flags, no strings or lists) and `Flags { size, align }`
   (canonical bucketed 1/2/4/N*4 byte layout).
2. Follow-up commit `04471da` additionally lands cross-scope type
   alias resolution: `ComponentAlias::InstanceExport{kind=Type}`
   (`alias export $wasi:clocks/wall-clock@0.2.3 "datetime" ...`),
   `ComponentAlias::Outer{kind=Type, count, index}` (walk up N
   scopes), and `ComponentImportSection` Type-import `(eq <src>)`
   copies — the plumbing that lets the extractor's `arm_layout` see
   through the wac-plug'd nested-component type-aliases that
   introduce `datetime` / `descriptor-stat` into the wasi:filesystem/
   types shim scope.
3. **6 → 3 aggregate fallbacks in the transpile output.** Both
   `wasi:filesystem/types#[method]descriptor.stat` sites and the
   `descriptor.get-flags` site now emit bytes-exact memcpy
   (104 bytes for the outer `result<descriptor-stat, error-code>`;
   2 bytes for `result<descriptor-flags, error-code>`).
4. Two new fixtures (9D `result<record-with-option-field, enum>`,
   9E `result<flags, enum>`) with shape + round-trip tests
   green. All 43 pre-existing transpile integration tests, 4 new,
   58 snapshot tests green (no re-bless needed).
5. Bench replay after the fix: **byte-identical trap to
   Phase 2ℓ.6 §3.** 10-frame Rust panic chain rooted at
   `abort → rust_begin_unwind`. Last successful host primitive =
   `fs-preopen-name(0) → "/models"`. No `fs-open` / `fs-stat` /
   `fs-read` fires. Stdout empty. Phase 2ℓ.6's descriptor.stat
   hypothesis is REFUTED — the load-bearing trap is elsewhere.
   Deferred as Phase 2ℓ.8.

---

## 1. What landed in wit-js-bindgen

Two commits, both on `main`, both pushed to origin:

### `80caf8e` — `feat(transpile): Option E Phase 2ℓ.7 — non-POD record + flags return marshaling`

New `WitPrimType` variants:

* `RecordAggregate { size, align }` — record with canonical-ABI byte
  layout resolved via aligned-sum. Fields may be non-POD (option /
  nested-record / nested-variant / enum / flags — anything whose
  layout resolves through the DefinedMap) but not string / list.
* `Flags { size, align }` — flags type. `flags_size_align()`
  buckets by count exactly like `js.rs::size_of` for
  `TypeDefKind::Flags`.

New extractor helpers:

* `field_layout` — canonical-ABI (size, align) for a record/tuple
  field's ComponentValType, resolving through the DefinedMap.
  Rejects pointer-carrying types (String, ListPod, etc).
* `try_record_layout` — walks fields with `field_layout`, applies
  canonical-ABI aligned-sum + max-align padding.
* `flags_size_align` — 1B/2B/4B/N*4B bucketing.

Extractor extensions:

* `defined_to_prim` for `ComponentDefinedType::Record` /
  `Tuple` — POD extraction first (as Phase 2j), then RecordAggregate
  fallback, then Aggregate.
* `defined_to_prim` for `ComponentDefinedType::Flags` — populate
  `Flags{size, align}` directly.
* `arm_layout` gains match arms for `RecordAggregate` and `Flags`
  so they compose transitively through nested variant/option/result
  arms.

Emitter extensions (`emit_cross_scope_trampoline_body`):

* Return-side: `RecordAggregate` → exact-size memcpy of `size` bytes;
  `Flags` → exact-size memcpy of `size` bytes.
* Arg-side: `RecordAggregate` → indirect-copy of `size` bytes into
  dst-alloc'd region (marshaling-safe because no strings/lists);
  `Flags` → single raw slot pass-through (all observed adopt-lane
  flags args fit within 32 flags → one i32 slot).
* `indirect_return` matcher updated to include both.

Test coverage:

* Fixture `9D-nested-result-record-boundary.wasm` — `result<meta,
  error-code>` where `meta = record { kind: u8, size: u64,
  ts: option<record { seconds: u64, nanoseconds: u32 }> }` — 48
  bytes at align 8. Direct shape-class match for `descriptor-stat`.
* Fixture `9E-nested-result-flags-boundary.wasm` —
  `result<perms, error-code>` where `perms` is a 5-flag flags type
  — 2 bytes at align 1. Direct shape-class match for
  `descriptor-flags`.
* Both composed via `wac plug` following the 9B/9C recipe; socket
  exports scalar u64/u32 returns.
* 4 new tests (2 shape + 2 round-trip) green.

### `04471da` — `fix(transpile): Option E Phase 2ℓ.7 follow-up — resolve cross-scope type aliases so RecordAggregate/Flags reach descriptor-stat/get-flags`

After landing `80caf8e`, the cognition ORT adopt lane's transpile
output STILL emitted the 8-byte fallback for descriptor.stat/get-flags
— because the `datetime` / `descriptor-stat` types were introduced
into the wasi:filesystem/types shim scope via
`ComponentAlias::InstanceExport{kind=Type, ...}` (referencing
imported `wasi:clocks/wall-clock@0.2.3`'s "datetime" export) or
`ComponentAlias::Outer{kind=Type, count=1, index=N}` (from inside
instance-type declarations back to the enclosing component's type
space), and neither alias form populated `defined_stack` in the
Phase 2h extractor. `defined_to_prim`'s subsequent
`option<$datetime>` / descriptor-stat resolution then couldn't find
the underlying layout → RecordAggregate never fired.

New per-scope stacks:

* `ci_cursor_stack: Vec<u32>` — component-space instance-index
  cursor (distinct from type-index space).
* `imported_inst_exports_stack: Vec<HashMap<u32, HashMap<String,
  WitPrimType>>>` — per-import-instance cache of exported type
  layouts, keyed by ci-index. Populated during
  `ComponentImportSection` walk.

Extractor extensions:

* `ComponentImportSection` — for each `ComponentTypeRef::Instance`,
  walk the instance's decls via new `walk_instance_decls` helper,
  populate `imported_inst_exports_stack`. Also handle
  `ComponentTypeRef::Type(Eq <src>)` by copying `defined_stack[src]`
  into `defined_stack[new]`.
* `ComponentAliasSection` — for
  `InstanceExport{kind=Type, instance_index, name}`, look up in
  `imported_inst_exports_stack`, insert into `defined_stack`. For
  `Outer{kind=Type, count, index}`, walk up `defined_stack` by
  `count` scopes, copy source layout into current type slot.
* New `walk_instance_decls` helper — refactors the previously inline
  instance-decls walk out of `ComponentImportSection` processing.
  Handles `CITD::Alias(ComponentAlias::Outer{kind=Type, ...})` by
  resolving against a slice of outer-scope DefinedMaps passed
  in — enables datetime resolution from instance-type declarations.

Test coverage: all 43 pre-existing + 4 Phase 2ℓ.7 fixtures green;
58 snapshots green (no re-bless needed — the extractor changes
flow into the sig-typed emitter's Aggregate fallback replacement,
which is not exercised by any snapshot fixture).

## 2. Fallback-count delta in cognition transpile output

Before Phase 2ℓ.7 (output SHA `165ee8b5…`, wit-js-bindgen `a88e3a4`):

| Boundary | Return shape | Fallback size |
| --- | --- | --- |
| `wasi:filesystem/types#[method]descriptor.stat` (2 sites) | `result<descriptor-stat, error-code>` | 8 bytes (should be 104) |
| `wasi:filesystem/types#[method]descriptor.get-flags` | `result<descriptor-flags, error-code>` | 8 bytes (should be 2) |
| `wasi:io/streams#[method]input-stream.read` | `result<list<u8>, stream-error>` | 8 bytes (list-in-arm) |
| `wasi:io/streams#[method]input-stream.blocking-read` | same | 8 bytes |
| `wasi:nn/inference#[method]graph-execution-context.compute` | `result<_, error>` | 8 bytes (compound-variant err arm) |

After Phase 2ℓ.7 (output SHA `2df7d8d8…`, wit-js-bindgen `04471da`):

| Boundary | Return shape | Trampoline emission |
| --- | --- | --- |
| `wasi:filesystem/types#[method]descriptor.stat` (2 sites) | `result<descriptor-stat, error-code>` | **exact 104-byte memcpy + disc guard** |
| `wasi:filesystem/types#[method]descriptor.get-flags` | `result<descriptor-flags, error-code>` | **exact 2-byte memcpy + disc guard** |
| `wasi:io/streams#[method]input-stream.read` | `result<list<u8>, stream-error>` | 8-byte fallback (P2ℓ.8) |
| `wasi:io/streams#[method]input-stream.blocking-read` | same | 8-byte fallback (P2ℓ.8) |
| `wasi:nn/inference#[method]graph-execution-context.compute` | `result<_, error>` | 8-byte fallback (P2ℓ.8) |

3 of 6 aggregate fallbacks closed. All three remaining are shapes
that need per-arm marshaling (list-in-arm needs per-element scope-
crossing copy; compound-variant err needs per-arm dispatch with
handle-table plumbing) — deferred pending observed bench outcome.

## 3. Bench result after the fix

Load-stamped 10-iter run at 2026-08-17T11:17-08:00, load-avg 1m ≈ 5.5:

```
$ for i in {1..10}; do node web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs \
    | grep -E "^RUN:|^CORR:"; done
[iter 1..10] RUN: inference_ms=NaN wall_ms=~60 compile_ms=~5.1 \
    instantiate_ms=~4.0 prewarm_ms=~40 promising_reachable=true \
    argmax=-1 argmax_value=NaN samples=0 outcome=threw \
    path=hostboundary outcome_detail="unreachable"
[iter 1..10] CORR: argmax=-1 argmax_expected=470 pass=false
```

Wall-time distribution: 59.3 / 59.3 / 59.4 / 59.5 / 59.9 / 60.0 /
60.3 / 61.9 / 71.0 ms across 10 iters. **All 10 iters trap; none
reach inference.**

Full stack trace (instrumented reproducer):

```
[HOST-CALL] args-count()                → 2                (wasi-libc init)
[HOST-CALL] args-get(0)                 → "/models/mobilenetv2.ort"
[HOST-CALL] args-get(1)                 → "/models/mobilenetv2_sample.bin"
[HOST-CALL] args-count() [wasi-rs probe repeat] → 2
[HOST-CALL] args-get(0)                 → "/models/mobilenetv2.ort"
[HOST-CALL] args-get(1)                 → "/models/mobilenetv2_sample.bin"
[HOST-CALL] env-count()                 → 0
[HOST-CALL] fs-preopen-count()          → 1
[HOST-CALL] fs-preopen-name(0)          → "/models"
< trap: RuntimeError: unreachable >
    at wasi_nn_ort_mobilenet_smoke.wasm.abort           (fn 221)
    at std::sys::pal::wasi::abort_internal              (fn 126)
    at std::process::abort                              (fn  95)
    at ___rust_abort                                    (fn 103)
    at ___rust_start_panic                              (fn  65)
    at rust_panic                                       (fn 100)
    at std::panicking::panic_with_hook                  (fn  88)
    at panic_handler                                    (fn  85)
    at ___rust_end_short_backtrace::panic_handler0      (fn  84)
    at rust_begin_unwind                                (fn 106)
```

**Byte-identical to Phase 2ℓ.6 §3.** Same function indices, same
10-frame V8-truncated Rust panic chain, same last-successful host
primitive, no post-preopen primitives fire.

## 4. Ceiling verdict + Option E deployment status

* Phase 2j's 60× interpreter-vs-direct-ORT ceiling — the value the
  Phase 2ℓ arc was designed to reproduce end-to-end in cognition —
  **remains UNVALIDATED.** The wall-time / inference-time
  numbers in §3 are traps at the same pre-preopen-walk site as
  Phase 2ℓ.6.
* **Option E is NOT deployed in cognition's ORT adopt lane.** Phase
  2ℓ.7 closed 3 of 6 remaining aggregate fallbacks in the transpile
  output (including the descriptor.stat / get-flags cases the
  Phase 2ℓ.6 landing doc §4 hypothesized as the load-bearing trap
  origin). The trap position did NOT move — meaning
  **descriptor.stat / get-flags were not the load-bearing gap.**
  The Phase 2ℓ.6 attribution is REFUTED.

## 5. Phase 2ℓ.8 gap characterization

The trap fires between the return from `fs-preopen-name(0)` and any
subsequent host primitive call. Because no primitive fires post-
preopen-name, the failure is inside the Rust guest's own code —
either during string decoding of the preopen name, during
Descriptor wrapping, or during a subsequent
wasi:filesystem/types#[method]* call that happens to be
composition-INTERNAL (not host-facing) and therefore doesn't appear
in the primitive trace.

Three plausible P2ℓ.8 attribution vectors, in decreasing order of
Phase 2ℓ.7 investigator confidence:

1. **Guest-internal `stream-error` compound variant** — the
   `wasi:io/streams#[method]input-stream.read` boundary still hits
   the 8-byte fallback for its `result<list<u8>, stream-error>`
   return. If ANY code path in the pre-`fs-open` init walks through
   a stream boundary (unlikely for pure preopen enumeration, but
   possible for wasi-libc's `fd_prestat_dir_name` state
   initialization), a corrupted stream-error discriminant would
   panic in the guest's Rust dispatch. LOW confidence — no known
   call path from `fd_prestat_get` to input-stream.
2. **A wasi:filesystem/types internal method NOT in the traced list
   of the six** — the Phase 2ℓ.6 landing doc §4 identified only
   the six aggregate fallbacks in the *transpiled JS output*. A
   trampoline that goes through the Phase 2ℓ.6 Variant path (exact
   memcpy) could still have a WRONG size if the variant_layout
   computation is off. Fixture 9D + 9E round-trip green rules this
   out for the tested shapes, but the tested shapes are simpler
   than descriptor.stat's option<datetime> — MEDIUM confidence
   in the specific 104-byte descriptor.stat memcpy being correct.
3. **A different trampoline site or lift/lower helper not covered
   by the sig-typed extractor** — e.g., the ctx-typed
   `emit_cross_scope_trampoline_body_ctx` path (Phase 2i / 2j) for
   world-level boundaries, which uses different marshaling
   machinery than the sig-typed path this arc has been improving.
   MEDIUM-HIGH confidence — this arc has focused exclusively on the
   sig-typed path; the ctx-typed path saw its last fix in
   Phase 2j.1 and hasn't been audited for the six-fallback
   attribution.

Investigation next steps for a Phase 2ℓ.8 agent:

* **Instrument the guest.** Add wasm-level printf breadcrumbs
  (probably via `stream-stderr-write` primitive calls) to the
  wasi-rs shim's `Descriptors::new` and `fd_prestat_get` paths.
  Confirm the exact last successful GUEST operation before the
  panic (currently we only know the last successful HOST primitive).
* **Verify the descriptor.stat memcpy roundtrip.** Add a
  cognition-side unit test that composes a minimal adopt with a
  `descriptor.stat` call and asserts the returned bytes match
  canonical-ABI expectations for descriptor-stat. If the 104-byte
  memcpy is wrong (e.g., due to alignment misjudgment), that's the
  gap. Otherwise, dismiss vector 2.
* **Audit the ctx-typed emitter path.** Confirm whether any world-
  level boundary in the ORT adopt hits a trampoline path that
  Phase 2ℓ.6/7 did NOT touch. If yes, apply the same fix
  discipline (extract precise byte layout, emit exact-size memcpy,
  guard the discriminant).

## 6. Files touched

**wit-js-bindgen (main, PUSHED):**

* `main` fast-forwarded to `04471da` (was `a88e3a4`).
* `feat/option-e-phase2l7-non-pod-arm-marshaling` also at
  `04471da` (was `a88e3a4`, briefly `80caf8e`).
* `src/emit/transpile.rs`: +254 / -138 net across both commits
  (RecordAggregate / Flags extraction + emission, cross-scope alias
  resolution, walk_instance_decls helper refactor).
* `tests/fixtures/wat/9D-plug.wat` + `9D-socket.wat` +
  `9E-plug.wat` + `9E-socket.wat`: new fixture WATs.
* `tests/fixtures/wasm/9D-nested-result-record-boundary.wasm` +
  `9E-nested-result-flags-boundary.wasm`: new fixture composed
  .wasm (via `wac plug`).
* `tests/fixtures/wat/README.md`: fixture docs for 9D + 9E.
* `tests/transpile.rs`: +160 lines (4 new tests — 2 shape, 2
  round-trip).

**Cognition (local main, UNPUSHED):**

* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs.pin`
  — wit-js-bindgen SHA bumped from `a88e3a4` to `04471da`. Output
  hash changed from `165ee8b5…` to `2df7d8d8…` (fallback count
  6 → 3; descriptor.stat/get-flags trampolines now bytes-exact).
* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs`
  — regenerated 728 KB output (untracked per `.gitignore`).
* `docs/wasmcm-interpreter-replacement-option-e-phase2l7-landing.md`
  — this document.

Nothing else touched. Peer's Lane 2 f16 WIP under `web/src/embed-e5/`
and `web/src/embed/` left in place. Phase 2ℓ.6 landing doc
UNCHANGED (Phase 2ℓ.7 supersedes rather than amends).

**wasi-rs / wasmtime:** NOT modified.

## 7. Cross-refs

* Previous landing (Phase 2ℓ.6):
  [`wasmcm-interpreter-replacement-option-e-phase2l6-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l6-landing.md)
* Grandparent (Phase 2ℓ.5 landing):
  [`wasmcm-interpreter-replacement-option-e-phase2l-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l-landing.md)
* Great-grandparent (trap diagnosis):
  [`wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md)
* wit-js-bindgen fix commits:
  `feat(transpile): Option E Phase 2ℓ.7 — non-POD record + flags return marshaling`
  at `tegmentum/wit-js-bindgen`, commit `80caf8e`;
  `fix(transpile): Option E Phase 2ℓ.7 follow-up — resolve cross-scope type aliases…`
  at commit `04471da`.
* Previous wit-js-bindgen pin (post-Phase 2ℓ.6): `a88e3a4`.
* New wit-js-bindgen pin (post-Phase 2ℓ.7): `04471da`.
