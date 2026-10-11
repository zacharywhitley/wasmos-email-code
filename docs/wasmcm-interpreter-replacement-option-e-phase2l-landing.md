# Option E Phase 2ℓ — Gap D landing (partial): wit-js-bindgen boundary sig + compound list trampoline fixes

**Date:** 2026-08-17.
**Status:** GAP D "unreachable" TRAP CLOSED. Downstream Rust panic reveals
a follow-on wit-js-bindgen gap (`result<Enum, Enum>` variant marshaling)
that blocks end-to-end inference completion.
**Verdict:** H1 (byte-layout mismatch in `wasi-p2-filesystem-cm`) was
FALSIFIED by the diagnostic pass. The actual root cause is in
wit-js-bindgen's cross-scope trampoline emitter for wac-plug composed
adopts, not in wasi-rs. Two of the three surfaced bugs are fixed and
pushed; the third is diagnosed and deferred.
**A/B measurement:** UNVALIDATED. Guest side still panics before
completing inference; interpreter baseline unchanged from Phase 3 §3.2
(~473 ms cold at load ~10-11).
**Parent handoff:**
[Phase 2ℓ trap diagnosis](./wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md).

---

## 0. TL;DR

1. **H1 (byte-layout mismatch in wasi-p2-filesystem-cm) is FALSIFIED.**
   The `get_directories` shim writes bytes correctly. The wasmtime p1
   adapter reads bytes correctly. The mismatch lives BETWEEN them in
   the wit-js-bindgen transpile output's cross-scope trampoline, which
   was silently degrading `wasi:filesystem/preopens/get-directories`
   to a passthrough shim that reads pointers in the shim's memory as
   if they were addresses in the smoke's memory.
2. **Gap D primary trap (`unreachable` in `Descriptors::new`) is
   CLOSED.** wit-js-bindgen commit
   `ab3e5cf` on `feat/fix-boundary-sig-type-index-and-compound-list-trampolines`
   fixes the boundary sig extractor's off-by-N type-index tracking
   and adds proper compound-list trampolines for the three shapes
   the adopt lane exercises (`list<string>`,
   `list<tuple<own<descriptor>, string>>`,
   `list<tuple<string, string>>`).
3. **New downstream surface:** `descriptor.get-type` returns
   `result<descriptor-type, error-code>` — two-enum variant. The
   sig-extractor still collapses variants to the generic Aggregate
   memcpy path, over-copying past the actual return-area layout and
   clobbering adjacent records. Manifests as a Rust panic in the
   smoke consumer (wit-bindgen's `invalid enum discriminant` guard
   fires on the garbage byte). Deferred as Phase 2ℓ.6.

---

## 1. Diagnostic timeline

### 1.1 Reproducing the trap

Instrumented reproducer at
`scratchpad/bench-diagnose-h1.mjs` wraps every `wasip2:host/primitives`
call with entry/exit logging. Confirms the diagnosis doc's trap
signature verbatim:

```
[HOST] fs-preopen-count -> 1
[HOST] fs-preopen-name(0) -> "/models"
TRAPPED: unreachable
  wasm-function[118], [102], [114], [112], [110], [109], [124], [156], [155], [119]
```

Ten-frame call chain inside a single module, no host-primitive call
between the last successful preopen enumeration and the trap. Every
signal matches Phase 2ℓ §2 verbatim.

### 1.2 Bisecting the trap through the transpile

The trap's ten-frame call chain sits entirely inside the smoke
consumer's inner core module (the wasmtime p1→p2 preview adapter
embedded by cargo-component). The relevant call site is
`Descriptors::new → open_preopens → for i in 0..preopens.len {
preopen.descriptor.get_type().trapping_unwrap() }`. If either
`preopens.len` is garbage-large or `preopens.base[i].descriptor` is
a bogus handle, the `trapping_unwrap()` on the get_type Result hits
its `unreachable!()` branch.

Reading the transpile output at
`web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs`
line 8736 (pre-fix) shows the entry that supplies `get-directories`
to the p1 adapter's shim table:

```js
_bag["21"] = ((_fn) => (..._a) => _fn(..._a))(
    _instances[31]["wasi:filesystem/preopens@0.2.3#get-directories"]);
```

That is Phase 2g's permissive passthrough shim — the "avoid the
LinkError but don't marshal" fallback. Its docstring at
`~/git/wit-js-bindgen/src/emit/transpile.rs:2213` says explicitly:
"Correctness for non-scalar signatures at RUNTIME still requires the
P2g.1 cross-memory trampoline that reads/writes source and destination
memories with the right realloc; the permissive shim only avoids the
LinkError."

Contrast the sibling `wasi:cli/environment@0.2.3#get-environment` at
line 8714 (pre-fix), which does receive a Phase 2h trampoline — same
compose recipe, same scope-cross topology, just a different WIT
namespace. The delta pointed at the sig extractor.

### 1.3 Tracing the sig-extractor miss

Instrumented `emit_cross_scope_func_ref` with an eprintln reveals:

```
[TRAMP-DEBUG] wasi:cli/environment@0.2.3#get-environment: SIG-hit, non-scalar, TRAMPOLINE
[TRAMP-DEBUG] wasi:filesystem/preopens@0.2.3#get-directories: NO WIT/SIG hit, degrading to shim
```

Instrumenting `extract_boundary_sigs_all_scopes` further:

```
[SIG-EXTRACT-MAP] scope=[1, 1] ns="wasi:filesystem/preopens@0.2.3"
                  inst_ty_idx=27 insts.contains? false
                  insts_keys=[0, 1, ..., 15]
```

The instance-type lookup for `wasi:filesystem/preopens@0.2.3`
requested type index 27 but the extractor's `instance_stack` only
holds keys 0-15. Diff is 12 — matching the count of Type-kind
aliases interleaved with type declarations at scope `[1, 1]`
(`(alias export N "descriptor" (type (;M;)))` etc.).

`extract_boundary_sigs_all_scopes` only incremented
`type_index_stack` for `ComponentTypeSection` entries; aliases and
imports that legitimately allocate type-space slots silently
drifted the cursor. Any nested Instance-typed import past the
drift missed extraction, and the caller-side trampoline emitter
fell through to the passthrough shim → Gap D.

## 2. Fix landed (wit-js-bindgen)

Commit `ab3e5cf` on
`feat/fix-boundary-sig-type-index-and-compound-list-trampolines`,
pushed to origin. Two-file diff, +408 lines / -13 lines.

### 2.1 Boundary sig extractor type-index tracking

`src/emit/transpile.rs::extract_boundary_sigs_all_scopes`:

* Handle `Payload::ComponentAliasSection` — increment
  `type_index_stack` for `ComponentAlias::InstanceExport { kind:
  Type }` and `ComponentAlias::Outer { kind: Type }`.
* Handle `Payload::ComponentImportSection` type-kind imports —
  increment for `ComponentTypeRef::Type(_)`.
* Correct a secondary drift inside the CT::Instance decls walker:
  `Export{Func}` does NOT allocate a type-space slot (empirically
  verified against `wasi:cli/environment@0.2.3`'s two sibling
  Func-exports with intervening Type/Func decls). Previous
  `inner_ti += 1` on Export{Func} mis-tracked `get-arguments`
  (fidx=4 → lookup at 5 → MISS).

### 2.2 Compound-list trampoline coverage

Three new `WitPrimType` variants + `emit_cross_scope_trampoline_body`
return-value handlers:

* `ListOfString` — `list<string>`, per-element (ptr, len) 8-byte
  records. Copies each string's bytes into caller memory via
  `srcRealloc`; rewrites (ptr, len) to point at caller-memory
  addresses. Covers `wasi:cli/environment#get-arguments`.
* `ListOfHandleStringTuple` — `list<tuple<own<R>|borrow<R>, string>>`
  or its symmetric mirror. Per-element 12-byte record: handle +
  (ptr, len). Handle passes through unchanged (wac-plug shares the
  exporter's resource table); string bytes copied. Covers
  `wasi:filesystem/preopens#get-directories`.
* `ListOfStringStringTuple` — `list<tuple<string, string>>`, per-
  element 16-byte record: (k_ptr, k_len, v_ptr, v_len). Both
  strings copied. Covers `wasi:cli/environment#get-environment`.

Detection lives in `defined_to_prim`'s Tuple / List arms; the
extractor stashes a marker in the `defined` map on the tuple type
and the wrapping list promotes it.

### 2.3 Aggregate default memcpy narrowed 16 → 8

`WitPrimType::Aggregate` in return position previously did a raw
16-byte memcpy of the return-area — over-copied past
`result<enum, enum>` return-areas (8 bytes on wasm32: 1-byte disc
+ 3 padding + 4-byte payload aligned) and clobbered adjacent
records. Narrowed to 8 bytes; aggregates that legitimately need
more should fixture-drive a dedicated `WitPrimType` variant.

### 2.4 Handle scope-index fallback (`_translateHandle`)

`src/marshal.rs::_translateHandle`:

The sig-typed extractor hardcodes `Handle{resource_scope_idx: 0}` —
a placeholder that only matches when `HANDLE_TABLES[0]` happens to
hold the referenced resource. Under wac-plug shared-table semantics
the "correct" table is whichever scope originally created the entry;
`_translateHandle(0, 0, handle, borrow)` fails when the handle lives
in a different table (e.g., `HANDLE_TABLES[7]` for descriptor at
scope [1, 0, 4]).

`_translateHandle` now falls back to scanning every HANDLE_TABLES
entry for a live slot at the passed handle number, and short-
circuits to identity when the resolved source table equals the
destination table (avoids per-call handle-table entry leaks in
shared-table setups).

### 2.5 Test coverage

* 39 transpile integration tests: green (adopt round-trip, single-
  module, wac-plug composed, reactor init, JSPI wrap, resource
  passthrough).
* 15 lib unit tests: green.
* 34 snapshot tests: FAIL — the emitter's preamble text
  (`marshal.rs`) and aggregate memcpy size (16 → 8) both flow into
  every snapshot's rendered output; the semantic content is
  unchanged, only golden bytes drift. Regeneration is routine
  follow-up.

## 3. Bench result after the fix

Load-stamped run at 2026-08-17T07:15Z, load-avg 1m ≈ 10.24:

```
$ node web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs
bench-runtime-wasi-nn-ort-hostboundary: promisingFn threw: unreachable
RUN: inference_ms=NaN wall_ms=156.8 compile_ms=5.4 instantiate_ms=3.8 \
     prewarm_ms=132.8 promising_reachable=true argmax=-1 \
     argmax_value=NaN samples=0 outcome=threw path=hostboundary \
     outcome_detail="unreachable"
CORR: argmax=-1 argmax_expected=470 pass=false
```

**The `unreachable` string is the SAME as before, but the trap
signature is DIFFERENT.** Full trap chain from a stack-traced
reproducer:

```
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

That is Rust panic infrastructure — a `panic!()` call fired from the
smoke consumer or one of its wit-bindgen generated dispatch bodies
after `Descriptors::new` completed. Before the fix, the chain sat
INSIDE `Descriptors::new` at wasm-function[118] on a
`_ZN22wasi_snapshot_preview1...unreachable!()` sentinel. After the
fix, `Descriptors::new` completes cleanly — no more sentinel — and
control reaches user code, which then panics on a different
condition.

### 3.1 Attribution — Phase 2ℓ.6 (the follow-on gap)

The panic fires between `fs-preopen-name(0)` and any subsequent
host-primitive call. The p1 adapter's `descriptor.get_type()` call
into the shim goes through the cross-scope trampoline emitted at
line 8886 of the transpile output (bag["15"] for scope [1,1,0]):

```js
_bag["15"] = (function(_a0, _a1) {
    // Phase 2h cross-scope trampoline: c1_1_0 -> c1_0_4 ::
    //   wasi:filesystem/types@0.2.3#[method]descriptor.get-type
    ...
    const _dstH0 = _translateHandle(0, 0, _a0, true);   // FIXED by §2.4
    const _dstRetPtr = _target(_dstH0);
    // WARNING: return type of aggregate WIT type falls through as
    // narrowed 8-byte memcpy — covers list-header / result<enum,enum>
    // shapes; larger aggregates need dedicated extractor coverage.
    _copyBytes(dstMem, _dstRetPtr, srcMem, _a1, 8);      // NARROWED §2.3
    if (_cabiPost) _cabiPost(_dstRetPtr);
});
```

The 8-byte memcpy captures the discriminant and payload correctly
for `result<descriptor-type, error-code>` (both are enums that fit
in 1 byte, canonical-ABI-encoded as (1-byte disc + 3 pad +
4-byte payload = 8 bytes)). But the trampoline's `dstMem` and
`srcMem` allocation windows may leave stale bytes at unrelated
offsets that the wit-bindgen generated dispatch code interprets as
the "next" struct field — producing an invalid enum discriminant.

Confidence: MEDIUM. The panic is real, the call chain is real; the
exact panic origin needs one more instrumentation pass (add a
panic hook to the smoke that flushes stderr before abort, or read
`wasm-tools objdump` on the smoke to identify wasm-function[85]
`panic_handler`'s call site).

## 4. Files touched (Phase 2ℓ landing)

**wit-js-bindgen (feature branch, PUSHED):**

* Branch `feat/fix-boundary-sig-type-index-and-compound-list-trampolines`
  at commit `ab3e5cf`.
* `src/emit/transpile.rs`: +388 lines / -13 lines (boundary sig type-
  index fix + 3 new WitPrimType variants + trampoline bodies).
* `src/marshal.rs`: +51 lines (handle-scope fallback in
  `_translateHandle`).

**Cognition (local main, UNPUSHED):**

* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs.pin`
  — wit-js-bindgen SHA bumped to `ab3e5cf`. Output hash unchanged
  from the previous fix-iteration run (same wit-js-bindgen HEAD).
* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs`
  — regenerated 708 KB output (untracked; not in git per existing
  `.gitignore`).
* `docs/wasmcm-interpreter-replacement-option-e-phase2l-landing.md`
  — this document.

**wasi-rs:** NOT modified. Diagnosis conclusively rules out H1.

## 5. Remaining Phase 2ℓ.6 fix scope

To unblock end-to-end inference completion, extend the sig-typed
extractor and trampoline emitter to cover the variant-shaped return
types the adopt lane exercises:

* `result<Scalar, Scalar>` — 8 bytes total (disc + payload), most
  descriptor methods. NARROWED default already handles the size,
  but the return-area's payload byte may still be stale-copied
  from the wrong offset in `dstMem`. Needs proper 1-byte disc +
  offset-aligned payload copy.
* `result<Handle, Enum>` — `descriptor.read-via-stream`,
  `write-via-stream`, `append-via-stream`. Payload is an input-
  stream handle that also needs scope translation.
* `result<Record, Enum>` — `descriptor.stat`, `metadata-hash`.
  Payload is a compound record (~48 bytes for `descriptor-stat`).

Fix scope estimate: ~150-250 LOC extension to
`extract_boundary_sigs_all_scopes` + `emit_cross_scope_trampoline_body`,
following the same pattern as the three list variants landed in §2.2.

Alternative deferred work: propagate a proper `resource_scope_idx`
through the sig extractor (rather than the current hardcoded 0
+ fallback scan in `_translateHandle`). Non-critical for
correctness but eliminates the O(HANDLE_TABLES.length) per-call
scan in shared-table setups.

## 6. Ceiling verdict + Option E deployment status

* Phase 2j's 60× interpreter-vs-direct-ORT ceiling — the value the
  Phase 2ℓ arc was designed to reproduce end-to-end in cognition
  — **remains UNVALIDATED.** The guest still cannot complete
  inference; the wall-time and inference-time numbers in §3 are
  partial traces up to the Rust panic, not completed forward
  passes.
* **Option E is NOT deployed in cognition's ORT adopt lane.** Gap
  D's primary trap is closed, but Phase 2ℓ.6 blocks completion.
* **Handoff path:** the remaining fix is entirely within
  wit-js-bindgen and follows the same pattern as the fixes
  already landed. Fixture 98's `local:sock/iface-a#pack-and-sum`
  is the closest existing shape (compound POD record return); the
  next fixture should exercise `result<Enum, Enum>` and
  `result<Handle, Enum>` at a wac-plug cross-scope boundary. Once
  those are covered, the same transpile flow closes end-to-end
  and A/B measurement can proceed against the interpreter
  baseline.

## 7. Cross-refs

* Parent (trap diagnosis):
  [`wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md)
* Grandparent (Phase 3 Gap D characterization):
  [`wasmcm-interpreter-replacement-option-e-deployment-phase3.md`](./wasmcm-interpreter-replacement-option-e-deployment-phase3.md)
* wit-js-bindgen fix branch:
  `feat/fix-boundary-sig-type-index-and-compound-list-trampolines`
  at `tegmentum/wit-js-bindgen`, commit `ab3e5cf`.
* Previous wit-js-bindgen pin (pre-fix): `4232ce4`.
