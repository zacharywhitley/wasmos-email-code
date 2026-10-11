# Option E Phase 2ℓ.9 — Enum WitPrimType landed; Phase 2ℓ.8's V4 REFUTED by direct inspection; new attribution vector for Phase 2ℓ.10

**Date:** 2026-08-17.
**Status:** wit-js-bindgen code landed + merged to `main` + pushed
(commit `b5b6dd4`). Cognition transpile regenerated with the new
wit-js-bindgen pin. **End-to-end bench still traps, byte-identical to
Phase 2ℓ.7 §3.** Phase 2ℓ.8's V4 primary hypothesis (`Result<enum,
enum>` sig-typed emitter falling through to the 8-byte Aggregate
fallback) is REFUTED by direct inspection of the Phase 2ℓ.7 transpile
output — the trampoline was ALREADY emitting an exact 2-byte memcpy
with disc guard before Phase 2ℓ.9. Deferred as Phase 2ℓ.10.
**A/B measurement:** still UNVALIDATED (guest panics before completing
inference; same site as Phase 2ℓ.7 / 2ℓ.6).
**CEILING VERDICT:** Phase 2j's 60× interpreter-vs-direct-ORT ceiling
remains UNVALIDATED end-to-end in cognition's ORT adopt lane.
**OPTION E DEPLOYMENT STATUS:** NOT deployed. New attribution vector
V5 (host-primitive wrappers use global `_memory` instead of caller-
scope memory) identified below; carries a load-bearing hypothesis for
Phase 2ℓ.10 with a bench-observable falsifier.
**Parent:** [Phase 2ℓ.8 diagnosis](./wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md).
**Grandparent:** [Phase 2ℓ.7 landing](./wasmcm-interpreter-replacement-option-e-phase2l7-landing.md).

---

## 0. TL;DR

1. Phase 2ℓ.9 landed `WitPrimType::Enum { size, align, num_cases }` in
   wit-js-bindgen — dedicated primitive that supersedes the prior
   `Scalar { slots: 1, byte_size, byte_align }` coercion for
   `ComponentDefinedType::Enum`. Case-count is now carried alongside
   byte layout so any later phase can compose per-arm inner-enum
   validation without re-parsing the WIT.
2. `sig_needs_trampoline` extended to treat `Enum` as flat-
   passthrough alongside `Scalar` — formerly-scalar boundaries
   carrying only enum params/returns stay on the fast pass-through
   path (no fresh trampoline overhead). `field_layout` / `arm_layout`
   / trampoline arg + return arms all handle `Enum` identically to
   the prior Scalar path (byte extent unchanged).
3. **Output-sha256 UNCHANGED (`2df7d8d8…` before AND after Phase
   2ℓ.9).** All 47 transpile + 4 jspi + 58 snapshot tests green. The
   Phase 2ℓ.7 emitter was ALREADY resolving `Result<enum, enum>` to
   `WitPrimType::Variant { size: 2, align: 1, disc_size: 1, num_cases:
   2 }` via `arm_layout`'s Scalar arm (which returned the same (1, 1)
   tuple the new Enum arm returns) — the descriptor.get-type
   trampoline was emitting an exact 2-byte memcpy plus disc guard,
   never the 8-byte Aggregate fallback.
4. **Direct falsifier applied to Phase 2ℓ.8's V4:** dumped the
   pre-Phase 2ℓ.9 cognition transpile output. Grepped for
   `[method]descriptor.get-type`. The trampoline emits (verbatim
   copy from the post-Phase 2ℓ.7 output):

   ```
   // Phase 2h cross-scope trampoline: c1_1_0 -> c1_0_4 :: wasi:filesystem/types@0.2.3#[method]descriptor.get-type
   ...
   // Phase 2ℓ.6 variant-shape return — exact-size (2-byte) memcpy with discriminant guard (1-byte disc, 2 valid cases).
   { const _disc = _readU8(dstMem, _dstRetPtr);
     if ((_disc | 0) < 0 || (_disc | 0) >= 2) { throw new Error("cross-scope variant discriminant " + _disc + " out of range [0, 2) at wasi:filesystem/types@0.2.3#[method]descriptor.get-type"); }
     _copyBytes(dstMem, _dstRetPtr, srcMem, _a1, 2); }
   ```

   That is a bytes-exact 2-byte memcpy plus outer-disc guard. Phase
   2ℓ.8's V4 (Aggregate 8-byte fallback firing) is REFUTED.
5. Bench replay after Phase 2ℓ.9: **byte-identical trap to Phase
   2ℓ.7 §3 and Phase 2ℓ.6 §3.** 3-iter warm run at 2026-08-17T18:13Z,
   load-avg 1m ≈ 35 (high — see §3.2). Every iter throws
   `unreachable` at the same pre-`fs-open` position. Phase 2ℓ.9's
   change did NOT move the trap. Deferred as Phase 2ℓ.10.

---

## 1. What landed in wit-js-bindgen

Single commit on `main`, pushed to origin:

### `b5b6dd4` — `feat(transpile): Option E Phase 2ℓ.9 — dedicated Enum WitPrimType for defensive discipline`

New `WitPrimType` variant:

```rust
/// Byte size bucketing (per canonical ABI's `disc_bytes`):
///   * ≤256 cases   → 1 byte, align 1
///   * ≤65,536      → 2 bytes, align 2
///   * beyond       → 4 bytes, align 4
Enum { size: u32, align: u32, num_cases: u32 },
```

Wire-through:

* `defined_to_prim` for `ComponentDefinedType::Enum` returns
  `Enum { size, align, num_cases }` (was `Scalar { slots: 1, byte_size,
  byte_align }`).
* `field_layout` + `arm_layout` extract `(size, align)` — behavior
  byte-identical to prior Scalar path; num_cases discarded at these
  sites (their contract is byte extent, not validation metadata).
* `sig_needs_trampoline` treats `Enum` as flat-passthrough alongside
  `Scalar` so a boundary carrying only enum params + returns stays on
  the fast pass-through path.
* `emit_cross_scope_trampoline_body`:
  * Enum ARG: pass through as single flat i32 slot (canonical flat
    encoding). No arg-side guard — the callee refuses invalid
    discriminants downstream; per-boundary guarding is a tax without
    gain here.
  * `indirect_return` matcher intentionally does NOT include Enum —
    bare enum returns stay direct (canonical: single flat slot returned
    by value), reaching the existing direct-scalar `return _target(...)`
    path unchanged.

Test coverage:

* 47 transpile tests (13 shape, 4 jspi shape, 4 sig-typed round-trip,
  3 adopt integration, others) all green.
* 58 snapshot tests all green (expected outputs did not change).
* No new fixture needed for the specific `Result<enum, enum>` shape —
  fixture 9B (`result<enum status-code, enum err-code>`, 2 bytes at
  align 1) was already introduced in Phase 2ℓ.6 and its
  `round_trip_sig_typed_variant_result_boundary` test remains green.

## 2. Fallback-count delta in cognition transpile output

Before Phase 2ℓ.9 (output-sha256 `2df7d8d8…`, wit-js-bindgen `04471da`):

| Boundary | Return shape | Trampoline emission |
| --- | --- | --- |
| `wasi:filesystem/types#[method]descriptor.stat` (2 sites) | `result<descriptor-stat, error-code>` | exact 104-byte memcpy + disc guard |
| `wasi:filesystem/types#[method]descriptor.get-flags` | `result<descriptor-flags, error-code>` | exact 2-byte memcpy + disc guard |
| `wasi:filesystem/types#[method]descriptor.get-type` (2 sites) | `result<descriptor-type, error-code>` | **exact 2-byte memcpy + disc guard** |
| `wasi:io/streams#[method]input-stream.read` | `result<list<u8>, stream-error>` | 8-byte fallback |
| `wasi:io/streams#[method]input-stream.blocking-read` | same | 8-byte fallback |
| `wasi:nn/inference#[method]graph-execution-context.compute` | `result<_, error>` | 8-byte fallback |

After Phase 2ℓ.9 (output-sha256 **`2df7d8d8…`** — UNCHANGED,
wit-js-bindgen `b5b6dd4`):

| Boundary | Return shape | Trampoline emission |
| --- | --- | --- |
| All sig-typed boundaries above | (unchanged) | (byte-identical to before) |

The output-sha256 is UNCHANGED. Phase 2ℓ.9's Enum variant fires in
the extractor (all `ComponentDefinedType::Enum` slots now produce
`Enum` instead of `Scalar`) but `arm_layout` / `field_layout` /
trampoline-arm-dispatch all produce byte-identical downstream layout
+ emission. The 3 remaining aggregate fallbacks are unchanged from
Phase 2ℓ.7; two contain `list<u8>` in an arm (needs per-arm
scope-crossing list copy), one contains compound-variant error arms
with resource-handle payloads (needs per-arm dispatch + handle
translation).

## 3. Bench result after the fix

### 3.1 Load-stamped run

3-iter run at 2026-08-17T18:13Z, load-avg 1m ≈ **35.08** (very high;
see §3.2 for context):

```
$ for i in 1 2 3; do node web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs \
    | grep -E "^RUN:|^CORR:"; done
[iter 1] bench-runtime-wasi-nn-ort-hostboundary: promisingFn threw: unreachable
[iter 1] RUN: inference_ms=NaN wall_ms=116.9 compile_ms=6.1 \
    instantiate_ms=4.0 prewarm_ms=89.2 promising_reachable=true \
    argmax=-1 argmax_value=NaN samples=0 outcome=threw \
    path=hostboundary outcome_detail="unreachable"
[iter 1] CORR: argmax=-1 argmax_expected=470 pass=false
[iter 2] ...outcome=threw outcome_detail="unreachable" argmax=-1
[iter 3] ...outcome=threw outcome_detail="unreachable" argmax=-1
```

Wall-time 116.9 / 65.9 / 64.6 ms (first iter's larger figure includes
V8 warmup; subsequent iters converge to steady state). **Every iter
traps; none reach inference.**

Full trap trace (verbatim from Phase 2ℓ.7 §3 — Phase 2ℓ.9's output
did not shift a single primitive-boundary function index):

```
[HOST-CALL] args-count()                → 2                (wasi-libc init)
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

**Byte-identical to Phase 2ℓ.7 §3 and Phase 2ℓ.6 §3.** Same function
indices, same 10-frame V8-truncated Rust panic chain, same last-
successful host primitive (`fs-preopen-name(0)`), no post-preopen-
name primitives fire.

### 3.2 Load context

macOS load-avg 1m at run was 35.08, well above the 5.5 baseline the
Phase 2ℓ.7 run recorded. This is an environmental artifact of parallel
sessions holding many-CPU workloads (build/test farms elsewhere on
the box). Wall-time is elevated by ~2× but the trap position is byte-
identical to Phase 2ℓ.7's low-load run — load does NOT perturb the
failure mode, only the wall-clock reporting.

## 4. Ceiling verdict + Option E deployment status

* Phase 2j's 60× interpreter-vs-direct-ORT ceiling — the value the
  Phase 2ℓ arc was designed to reproduce end-to-end in cognition —
  **remains UNVALIDATED.** The wall-time / inference-time
  numbers in §3.1 are traps at the same pre-preopen-walk site as
  Phase 2ℓ.6 / 2ℓ.7. Phase 2j's 6.34ms direct-ORT floor is not
  reproducible until the trap is cleared.
* **Option E is NOT deployed in cognition's ORT adopt lane.** Phase
  2ℓ.9 closed a code-quality gap (dedicated Enum primitive carrying
  case-count for defensive discipline) but did NOT close the load-
  bearing trap origin. The Phase 2ℓ.8 breadcrumb diagnosis correctly
  isolated the trap position (between the shim's `get_type` return
  and the p1 adapter's next observable action). Its V4 attribution —
  the sig-typed emitter's Aggregate fallback firing on `Result<enum,
  enum>` — is REFUTED by direct inspection: the emitter has been
  emitting exact 2-byte memcpy + disc guard for that shape since
  Phase 2ℓ.6 landed the variant-shape return marshaling. The trap
  origin is elsewhere.

## 5. New attribution vector V5 — host-primitive wrappers use global `_memory` instead of caller-scope memory

This vector emerges from direct source-inspection of the cognition
transpile output combined with the Phase 2ℓ.8 §3.3 secondary
finding.

### 5.1 The bug in one sentence

Every `_wasmImports[<ns>][<name>]` wrapper wit-js-bindgen emits at
`src/emit/transpile.rs:3272` uses the module-scope-captured
`_memory` binding (points to the primary core instance's memory, i.e.
`_scopeMem["c0"]` — the outermost adopt's memory) for its lift/lower
of pointer-carrying params + returns. But those wrappers are
IMPORTED by wac-plug'd nested-component scopes (like the wasi-p2-
filesystem-cm shim in scope `c1_0_4`) whose core module has a
DIFFERENT memory. When the shim calls the host primitive with a
pointer into its own memory, the wrapper reads/writes at that address
in `_memory` (the wrong memory) — silently corrupting the
caller's memory view of the data.

### 5.2 Directly-observed manifestations

Line-precise citations from the current
`web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs`
(output-sha256 `2df7d8d8…`):

**Wrapper (correctly reads outer memory, wrongly for shim callers):**

```
// line 8213-8216
_wasmImports["wasip2:host/primitives@0.1.0"]["fs-preopen-name"] = (...args) => {
    const _r = (((imports["wasip2:host/primitives@0.1.0"] ?? {})["fs-preopen-name"]) ?? (() => { throw new Error(...); }))((args[0] >>> 0));
    _lower_prim_string(_memory, _realloc, args[1], _r);
};
```

**Injection into shim scope (from-exports bag at `c1_0_4`):**

```
// line 8515-8522 — scope [1, 0, 4] core-instance (from-exports) -> _instances[27]
_bag["fs-preopen-name"] = _instances[25]["5"];    // wac-plug adapter thunks back
// ... line 8587 — same wrapper installed into $imports "5":
_bag["5"] = _wasmImports["wasip2:host/primitives@0.1.0"]["fs-preopen-name"];
```

**Memory-scope mismatch (definitions of `_memory` vs shim scope):**

```
// line 9754
_scopeMem["c1_0_4"] = _instances[31]["memory"];   // shim's own memory
// line 9762-9763
_instance = { exports: Object.assign(Object.create(null), _instances[1]) };
_memory   = _instance.exports["memory"];          // top-level c0 memory (≠ c1_0_4)
```

### 5.3 Causal chain to the observed trap

1. Smoke wasm launches; wasi-libc calls `fd_prestat_get(3)`.
2. The p1 adapter (linked into smoke, scope `c1_1_0`) forwards to
   `wasi:filesystem/preopens.get-directories` via the cross-scope
   trampoline `c1_1_0 -> c1_0_4` (line 8977ff).
3. The shim (`c1_0_4`) executes `get-directories`, which internally
   calls `fs-preopen-name(0)` on its own bag — reaching
   `_instances[25]["5"]`, the wac-plug adapter thunk in `c1_0_4_:1`.
4. The thunk bounces to `$imports["5"]` which is the JS wrapper at
   line 8213. The wrapper receives `(idx=0, ret_ptr=<shim ptr>)` as
   integers on the wasm stack.
5. Wrapper calls the host JS impl → `_r = "/models"`.
6. Wrapper calls `_lower_prim_string(_memory, _realloc, args[1], _r)`.
   `_memory` is c0's memory; `_realloc` is c0's realloc.
7. `_lower_prim_string`: reserves 7 bytes in c0's memory, writes
   "/models" there, then writes `(c0_ptr, 7)` as a u32 pair to
   `_memory[args[1]..args[1]+8]` — **c0's memory, not the shim's**.
8. Control returns to the shim's `get-directories`. It reads back
   `(ptr, len)` at `ret_ptr` in its OWN memory — sees whatever was
   there previously (uninitialized or zero-filled). The reconstructed
   `String::from_raw_parts(ptr, len, cap)` in Rust either constructs
   an empty string (if len read as 0) or a garbage-content string.
9. Shim wraps in a `Descriptor` (which stores the preopen name for
   subsequent path-resolution). Returns
   `Vec<(Descriptor, "")>` (empty-name case) to the caller.
10. p1 adapter propagates the (garbage-name) descriptor up to
    wasi-libc's preopen table. wasi-libc then walks the smoke's
    argv[0] = "/models/mobilenetv2.ort" against the preopen table,
    fails to match (because the preopen entry's name is empty /
    garbage), and returns `ENOENT` up the wasi_snapshot_preview1
    stack.
11. Smoke's Rust code hits `File::open(path).unwrap()` (or a
    downstream unwrap on the `read_to_end` chain), which panics.
    `rust_begin_unwind → panic_handler → __rust_end_short_backtrace
    → ... → abort → unreachable`. Trap.

The trap fires in the smoke wasm (`wasi_nn_ort_mobilenet_smoke.wasm.
abort` per the trace) because the smoke is the module that hit the
`.unwrap()`. The panic frames are Rust's stdlib panic path linked
into the smoke, not the shim's or the p1 adapter's — which is why
the trace shows `wasi_nn_ort_mobilenet_smoke.wasm` at every frame.

### 5.4 Corroboration from Phase 2ℓ.8 §3.3

Phase 2ℓ.8's breadcrumb driver instrumented the shim with
`host::stream_stderr_write(msg.as_bytes())` calls and observed:

* Every chunk arrived with the correct LENGTH but zero-content bytes.
* The 7-byte "/models" String from `fs_preopen_name(0)` arrived as
  a **zero-length** slice (chunk #15 in the P2ℓ.8 log).

Zero-length is exactly what step 8 above predicts: the shim reads
back `(ptr=0, len=0)` from its uninitialized return-area, constructs
an empty String, then passes empty `.as_bytes()` to
`stream_stderr_write` → chunk #15 has len=0. Zero-content on other
chunks is also consistent: the SHIM's static `&str` literals (bc's
msg param) live in the shim's memory, but the wrapper reads those
bytes from the WRONG memory (c0's) via `_readList(_memory, args[0],
args[1], ...)` at line 8149's `stream-stderr-write` wrapper.

### 5.5 Falsifier for V5

Add breadcrumbs to the JS wrappers themselves (not the shim) —
specifically, at line 8215's `_lower_prim_string` call, log
`_realloc(0, 0, 1, len) → ptr_in_c0`. If ptr_in_c0 is a non-zero
address in c0's memory (say 0x2000+), and the shim's ret_ptr is
0x1000, V5 is confirmed: the write went into c0 memory at 0x1000
while the shim reads its own memory at 0x1000. If ptr_in_c0 IS in the
shim's memory (e.g., because `_realloc` is actually wired to the
shim's realloc), V5 is refuted and the bug is elsewhere.

Second falsifier (cheaper, no instrumentation needed): inspect what
`_instance` actually is at line 9762. If `_instance.exports["memory"]`
happens to be an alias of `_instances[31]["memory"]` (the shim's), V5
is refuted. `_instance` is populated from `_instances[<primary>]`
where `<primary>` is `detect_primary`'s result — for the current
adopt lane that's the topmost core instance in scope c0 (index 1 per
line 9762), not scope c1_0_4. So `_memory !== _scopeMem["c1_0_4"]`
and V5 stands.

### 5.6 Fix scope for Phase 2ℓ.10

**Repo:** `wit-js-bindgen`, in `src/emit/transpile.rs` around
line 3237-3288 (`_wasmImports` bag emission) and line 3670-3690
(`emit_imported_resource_binds` — resource dtor wrappers likely have
the same class of bug for own-resources that carry inline payload).

**Approach — per-scope import wrapper generation:**

Instead of emitting a single JS wrapper per `(namespace, function)`
pair that closes over the module-scope-captured `_memory`, generate a
SEPARATE wrapper per (scope, namespace, function) triple, closing
over the scope's memory + realloc via `_scopeMem[<key>]` /
`_scopeRealloc[<key>]`. The from-exports bag at
`_instances[27]` for scope c1_0_4 should reference the c1_0_4-scoped
wrapper instead of the c0-scoped one.

**Alternative (lower-risk):** parameterize the existing wrapper by
scope-key. E.g., the emitted wrapper takes an implicit `_scope`
argument (via closure or wrap) that selects the memory/realloc pair.
The from-exports bag installs a scope-specific closure at each site:

```js
// c1_0_4's bag:
_bag["fs-preopen-name"] = (a0, a1) =>
    _wasmImports_scoped["wasip2:host/primitives@0.1.0"]["fs-preopen-name"](
        _scopeMem["c1_0_4"], _scopeRealloc["c1_0_4"], a0, a1);
```

**LOC estimate:** ~150-300 lines to plumb scope-awareness through
`emit_import_body` (currently hard-codes `_memory` / `_realloc` — see
`src/emit/js.rs:1555`), then per-scope wrapper generation at each
from-exports bag install site.

**Alt route — bytecode-level fix:** it might turn out that wac-plug's
INTENT is for the adapter module (`c1_0_4_:1` here) to bridge memories
itself (allocating in its own memory, copying from/to the shim's
memory before/after the JS callback). If that's true, then the wrapper
should be reading/writing to c1_0_4_:1's memory (a THIRD memory scope,
not c0 and not the shim's). Verify by dumping `c1_0_4_:1`'s wasm and
checking whether its functions actually manipulate memory or just
bounce the call. If they just bounce, per-scope wrappers is the fix;
if they bridge memory, the wrapper should target
`_instances[25]["memory"]` instead.

**Falsifier for the choice between per-scope vs c1_0_4_:1-memory:**
inspect `c1_0_4_:1`'s exports for `memory`. If module 1 exports memory
+ realloc + the fs-* thunks bounce with byte-copy logic, wac-plug is
memory-bridging → wrapper should use module 1's memory. If module 1's
thunks just pass args through unchanged, wac-plug is NOT bridging →
per-scope wrappers is required.

## 6. Files touched

**wit-js-bindgen (main, PUSHED):**

* `main` fast-forwarded to `b5b6dd4` (was `04471da`).
* `feat/option-e-phase2l9-enum-variant` also at `b5b6dd4` (was
  `04471da`).
* `src/emit/transpile.rs`: +80 / -11 net — WitPrimType::Enum variant
  + defined_to_prim / arm_layout / field_layout / sig_needs_trampoline
  / emit_cross_scope_trampoline_body updates.
* No fixture WATs added — fixture 9B (`result<enum, enum>`) already
  covers the shape and its round-trip test remains green.

**Cognition (local main, UNPUSHED):**

* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs.pin`
  — wit-js-bindgen SHA bumped from `04471da` to `b5b6dd4`. Output
  hash UNCHANGED at `2df7d8d8…` (Phase 2ℓ.9's Enum variant does not
  produce any observable emit-time difference for this adopt).
* `web/public/runtime/wasi-nn-ort-smoke.adopt.hostboundary.transpiled.mjs`
  — regenerated 728 KB output (untracked per `.gitignore`), byte-
  identical to the Phase 2ℓ.7 output.
* `docs/wasmcm-interpreter-replacement-option-e-phase2l9-landing.md`
  — this document.

**wasi-rs / wasmtime:** NOT modified. Phase 2ℓ.8 breadcrumbs remain
on `feat/wasi-rs-boot-time-breadcrumbs` at `~/git/wasi-rs` for reuse.

**Peer's Lane 2 f16 WIP (`web/src/embed-e5/`, `web/src/embed/`):**
UNTOUCHED. Peer's `crates/executorch-runtime-native/README.md`,
`web/public/runtime/gliner-reference_gliner.json` also untouched.

## 7. Session-limit / peer-session notes

During this session another agent held wit-js-bindgen uncommitted
async/JSPI work in the working directory (~2500 lines across `src/`
+ `tests/expected/*.mjs` + `tests/jspi.rs`). Stashed as
`phase-2l9-enum-wip-uncommitted` (misnamed by the peer's stash;
retained as-is). The Phase 2ℓ.9 commit applies cleanly on top of
`04471da` and does not touch any of the peer's async surface —
transpile.rs edits are all confined to `enum WitPrimType` +
`defined_to_prim::Enum` + `sig_needs_trampoline` + `arm_layout` /
`field_layout` Enum arms + trampoline arg-arm dispatch. Peer's async
work is orthogonal and can be re-applied on top of `b5b6dd4` without
conflict.

## 8. Cross-refs

* Parent (Phase 2ℓ.8 breadcrumb diagnosis):
  [`wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md)
* Grandparent (Phase 2ℓ.7 landing):
  [`wasmcm-interpreter-replacement-option-e-phase2l7-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l7-landing.md)
* Great-grandparent (Phase 2ℓ.6 landing):
  [`wasmcm-interpreter-replacement-option-e-phase2l6-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l6-landing.md)
* Root trap diagnosis:
  [`wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md)
* wit-js-bindgen fix commit:
  `feat(transpile): Option E Phase 2ℓ.9 — dedicated Enum WitPrimType for defensive discipline`
  at `tegmentum/wit-js-bindgen`, commit `b5b6dd4`.
* Previous wit-js-bindgen pin (post-Phase 2ℓ.7): `04471da`.
* New wit-js-bindgen pin (post-Phase 2ℓ.9): `b5b6dd4`.
