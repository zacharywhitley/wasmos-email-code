# Option E Phase 2ℓ.11 — V6a REFUTED; root cause is V7 rep-as-handle ABI mismatch (wit-js-bindgen ↔ wit-bindgen 0.36 exports); Option E still NOT deployed

**Date:** 2026-08-18.
**Status:** V6a hypothesis refuted; genuine root cause identified as V7 (a
wit-js-bindgen emitter bug affecting the trampoline convention for
exported resources built with wit-bindgen 0.36); in-vitro patch validated
end-to-end past six previously-unreachable frontiers; a further V8 issue
(list-return cross-scope byte copy) surfaced immediately after. Neither V7
nor V8 lands in wit-js-bindgen this phase (per task scope) — both are
documented for Phase 2ℓ.12+. Bench-driver `fs-pread` / `fs-pwrite` /
`fs-stat` field-name fixes DO land (they were unambiguous cognition-side
bugs surfaced by the deeper trace).
**Parent:** [Phase 2ℓ.10 landing](./wasmcm-interpreter-replacement-option-e-phase2l10-landing.md).
**Grandparent:** [Phase 2ℓ.8 breadcrumb diagnosis](./wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md).
**CEILING VERDICT:** Phase 2j's 60× interpreter-vs-direct-ORT ceiling
still UNVALIDATED in cognition's ORT adopt lane.
**OPTION E DEPLOYMENT STATUS:** NOT deployed. wit-js-bindgen must land V7
+ V8 fixes (both are emitter-side, matching wit-bindgen 0.36's
rep-as-handle convention for exported resources and completing the
variant-shape-return codepath for `Result<Vec<u8>, StreamError>`) before
this composition path can complete end-to-end.

---

## 0. TL;DR

1. **V6a REFUTED.** The Phase 2ℓ.10 landing named V6a (p1-adapter's
   `unreachable!()` on `DescriptorType` inner tag) as the leading
   hypothesis. I falsified it: cognition's `wit/deps/wasi-filesystem`
   WIT (@0.2.0) and wasi-rs's `wit/wasi/filesystem/types.wit` (@0.2.3)
   AND the wasmtime v29.0.1 p1-adapter's own snapshot
   (`crates/wasi/wit/deps/filesystem/types.wit`) ALL define
   `descriptor-type` with the same 8-variant ordering (`unknown`,
   `block-device`, `character-device`, `directory`, `fifo`,
   `symbolic-link`, `regular-file`, `socket`). Tag 3 is `directory` on
   both sides — there is no enum mismatch.
2. **Root cause is V7.** Instrumenting the emitted `.mjs` around every
   `c1_1_1 → c1_0_*` trampoline exposed that AFTER `descriptor.get-type`
   returns byte-correct `(0, 3)`, the p1-adapter proceeds to call
   `wasi:io/streams.[method]output-stream.blocking-write-and-flush` on
   handle=2 (stderr, obtained earlier from `wasi:cli/stderr.get-stderr`).
   The shim returns `Err(StreamError::Closed)` for that write. The
   subsequent Rust panic ("failed printing to stderr: I/O error (os
   error 29)" then propagating through `rust_begin_unwind →
   panic_with_hook → std::process::abort → wasi.abort`) IS the trap the
   bench has been observing since Phase 2ℓ.7.
3. **Why the shim returns `Closed`.** wit-bindgen 0.36 uses a
   *rep-as-handle* optimisation for EXPORTED resources — the shim
   imports `[resource-new]output-stream` and `[resource-drop]output-
   stream` but does NOT import `[resource-rep]output-stream`. The
   exporter's exported method treats the incoming "handle" as the
   `*mut _OutputStreamRep<T>` pointer directly. When wit-js-bindgen
   wires `[resource-new]output-stream = ((rep) => _rscTableCreateOwn
   (_rt_inline_s1_0_0__t6, rep))` — which allocates a slot index and
   returns THAT — the shim receives an opaque slot index (e.g., 2)
   where it expected a heap pointer. Dereferencing it reads garbage
   (unmapped low memory in wasm32 is zeroed → the shim reads the
   `StdStream::Stdin` discriminant and returns `Closed` for writes).
4. **V7 in-vitro validation.** I patched the transpiled `.mjs` to
   replace `_translateHandle(0, 0, _a0, true)` in every c1_1_1 → c1_0_0
   / c1_1_1 → c1_0_4 method trampoline with a direct
   `_lookupRep(<exporter-table>, _a0)` call, plus added `fs-pread` /
   `fs-pwrite` to the bench driver's primitives bag (the wasi-rs shim
   requires them post-commit `0b84d72`) and fixed the bench driver's
   `fs-stat` return record to use `sizeBytes` / `mtimeNs` (JS-camelCase
   — wit-js-bindgen's lowering path reads by JS-camelCase name).
5. **Post-V7 progression.** Bench now walks: fd_prestat_get → get-
   directories → get-type(Directory) → path_open → fs-stat →
   fs-open(fd=1000) → read via wasi:io/streams. Trap re-fires at
   p1-adapter line 1257 (`assert_eq!(data.as_ptr(), ptr)`) — the
   adapter's `with_one_import_alloc` optimisation expects the returned
   `Vec<u8>` from `input-stream.blocking-read` to be allocated in the
   caller's pre-allocated buffer. The current trampoline for this
   method emits `_copyBytes(dstMem, _dstRetPtr, srcMem, _a2, 8)` (an
   8-byte header memcpy) with an inline TODO comment (`WARNING: return
   type of aggregate WIT type falls through as narrowed 8-byte
   memcpy…`). This is V8.
6. **Scope.** V7 and V8 both live in wit-js-bindgen's emitter. Per this
   phase's charter ("DO NOT modify the wit-js-bindgen Option E arc"),
   neither fix lands here. Documented for Phase 2ℓ.12.

---

## 1. Falsifying V6a

### 1.1 Enum-ordering cross-check

Three WIT snapshots reviewed:

| Source | Path | `descriptor-type` variant order |
| --- | --- | --- |
| wasi-rs shim WIT (0.2.3) | `~/git/wasi-rs/wit/wasi/filesystem/types.wit:41` | `unknown, block-device, character-device, directory, fifo, symbolic-link, regular-file, socket` |
| cognition local WIT (0.2.0) | `wit/deps/wasi-filesystem/wasi-filesystem.wit:42` | (byte-identical) |
| wasmtime v29.0.1 p1-adapter WIT | `crates/wasi/wit/deps/filesystem/types.wit` @ v29.0.1 | (byte-identical) |

Tag 3 = `directory` in ALL three. The shim's return `Ok(DescriptorType::
Directory) = (disc=0, tag=3)` is exactly what the adapter's dispatch
expects. **V6a is refuted.**

### 1.2 Adapter version

`cargo-component` v0.21.1 pins `wasi-preview1-component-adapter-provider
= "29.0.1"` (per
https://github.com/bytecodealliance/cargo-component/blob/v0.21.1/Cargo.toml).
The bundled adapter's `crates/wasi-preview1-component-adapter/src/
descriptors.rs:152` imports `wasi:filesystem/preopens@0.2.2` (older) and
`wasi:filesystem/types@0.2.3` (newer) — the wac composition bridges
`preopens@0.2.2` to the shim's `preopens@0.2.3` cleanly (see cognition
transpile line 8869: `_imports["wasi:filesystem/preopens@0.2.2"] =
_instances[48]`). The mixed version does NOT contribute to the trap.

### 1.3 Instrumentation used

Added a `process.stderr.write("[TRACE-ENTER _bag[<n>] <src>-><dst>
<name>] args=…\n")` at every `c1_1_1` and `c1_1_0` cross-scope
trampoline (40 wrappers instrumented via `scripts/instrument.py` —
throwaway script). The captured sequence on iter 1:

```
[TRACE-ENTER _bag[21] c1_1_1->c1_0_1 wasi:cli/environment@0.2.3#get-arguments] args=[1132096]
[TRACE-ENTER _bag[22] c1_1_1->c1_0_1 wasi:cli/environment@0.2.3#get-environment] args=[1132096]
[TRACE-ENTER _bag[39] c1_1_1->c1_0_4 wasi:filesystem/preopens@0.2.3#get-directories] args=[1119568]
[TRACE-ENTER _bag[30] c1_1_1->c1_0_4 wasi:filesystem/types@0.2.3#[method]descriptor.get-type] args=[1,1119598]
[TRACE-ENTER _bag[38] c1_1_1->c1_0_0 wasi:io/streams@0.2.3#[method]output-stream.blocking-write-and-flush] args=[2,1052352,35,1131988]
```

Then further tracing of `_bag[38]`'s payload and return bytes:

```
[TRACE-BAG38 payload]     "wasi-nn-ort-mobilenet-smoke: model="
[TRACE-BAG38 shim_ret]    bytes@1050808 = [1,0,0,0,1,0,0,0,0,0,0,0]
                          ↑ outer disc=1 (Err), inner disc=1 (Closed)
[TRACE-BAG38 payload]     "\nthread '<unnamed>' (1) panicked at .../std/src/io/stdio.rs:1166:9:
                           \nfailed printing to stderr: I/O error (os error 29)\n"
```

Rust std's LineWriter fragmented the `eprintln!` into 35-byte + 171-byte
+ 78-byte writes; the 35-byte first write returned `Err(Closed)`, which
triggered `panic!("failed printing to stderr: I/O error (os error 29)")`.
The panic handler's own writes ALSO return `Err(Closed)`; abort fires.
Every "trap" bench has been seeing since Phase 2ℓ.7 was actually a Rust
panic from failed stderr writes — not a p1-adapter dispatch fault.

## 2. V7 — rep-as-handle ABI mismatch

### 2.1 Why the shim returns `Err(Closed)` on stderr writes

`bag[38]`'s target is `_instances[8]["wasi:io/streams@0.2.3#[method]
output-stream.blocking-write-and-flush"]`. Instance 8 is c1_0_0 =
`wasi-p2-io-cm`. That crate's `impl GuestOutputStream for
ComponentOutputStream::blocking_write_and_flush(&self, contents)` calls
`do_write(self.kind, …)`. With `self.kind == StdStream::Stdin`,
`do_write` returns `Err(WitStreamError::Closed)` (line 263 of
`crates/wasi-p2-io-cm/src/lib.rs`).

`self` is built by wit-bindgen from the handle passed to the export.
`self.kind` is at offset 0 of the `ComponentOutputStream` struct. The
shim was called with handle=2 (which is the stderr slot per stderr-
output → resource-new → t6.slots[2]={rep:1114184,owned:true}). But the
shim's export wat (module 1, func 89 → func 24) dereferences the
"handle" as a pointer:

```wat
(func (;24;) (type 3) (param i32) (result i32)
    ...
    local.get 0
    i32.load          ;; load handle from stack slot
    local.tee 0
    i32.load          ;; ← DEREFERENCE handle as address
    i32.const -1
    i32.ne            ;; freed sentinel check
    br_if 0 (;@1;)
    ...
    unreachable
    ...
    local.get 0)      ;; return handle unchanged
```

Reading memory at address 2 returns zeros in un-mapped low memory →
kind discriminant = 0 = `StdStream::Stdin`. `do_write(Stdin, …)`
returns `Err(Closed)`.

### 2.2 The rep-as-handle convention

wit-bindgen 0.36's `wit-bindgen-rust/src/interface.rs:207-248`
generates BOTH `_resource_new` and `_resource_rep` runtime intrinsics
for exported resources. But the shim's wat imports (`wasm-tools print
unbundled-module1.wasm | grep resource`):

```
(import "[export]wasi:io/streams@0.2.3" "[resource-new]input-stream"  (func (;1;)))
(import "[export]wasi:io/streams@0.2.3" "[resource-new]output-stream" (func (;2;)))
(import "[export]wasi:io/streams@0.2.3" "[resource-drop]input-stream" (func (;11;)))
(import "[export]wasi:io/streams@0.2.3" "[resource-drop]output-stream"(func (;12;)))
```

**No `[resource-rep]` imports.** The Rust compiler dead-code-eliminated
them because wit-bindgen 0.36 uses a rep-as-handle inline for method
dispatch — the "handle" IS the rep pointer, so the runtime lookup is
never needed. This is a legitimate wit-bindgen optimisation for exported
resources per the canonical ABI's "runtime may use rep as handle for
exported resources" clause.

wit-js-bindgen's runtime does NOT honour this convention:

```js
// From wit-js-bindgen d9a77b2 emit, cognition transpile:
_bag["[resource-new]output-stream"] = ((rep) =>
    _rscTableCreateOwn(_rt_inline_s1_0_0__t6, rep));
```

`_rscTableCreateOwn` allocates a fresh slot and returns the INDEX
(1, 2, 3…). The shim receives that index as its "handle" and, per its
wit-bindgen-0.36 assumption, treats it as the rep pointer. Dereferencing
a small integer as a wasm memory address reads unmapped memory.

### 2.3 The fix

Two shapes possible:

* **A. wit-js-bindgen emitter change.** For exported resources, emit
  `[resource-new]T = ((rep) => rep)` (identity) — mirror wit-bindgen
  0.36's rep-as-handle contract. AND on cross-scope method dispatch,
  the trampoline passes the same rep through directly. This is the
  smallest-diff fix and matches wasmtime's default behavior for
  exported resources. Downstream trampoline `_translateHandle` becomes
  a no-op when both scopes hold the same rep.
* **B. Rebuild the wasi-rs shim stack with a wit-bindgen version that
  imports `[resource-rep]`.** Larger change; requires wit-bindgen
  0.36 → 0.42+ audit across every `wasi-p2-*-cm` crate; not per-crate
  changes, but forces revendoring the shim stack into cognition and a
  full regen of `dist/wasi_p2_*.component.wasm`.

Approach A is the intended fix. Deferred to Phase 2ℓ.12.

### 2.4 In-vitro validation of the V7 fix

Applied approach A as an in-vitro patch on the emitted `.mjs`:

* Added `_lookupRep(table, handle)` helper (7-line function that reads
  `table.slots[handle].rep`).
* Replaced `const _dstH0 = _translateHandle(0, 0, _a0, true);` with
  `const _dstH0 = _lookupRep(<exporter_table>, _a0);` in 22 cross-scope
  trampolines. The correct `<exporter_table>` per method:
  * `[method]output-stream.*` (c1_0_0) → `_rt_inline_s1_0_0__t6`
  * `[method]input-stream.*` (c1_0_0) → `_rt_inline_s1_0_0__t5`
  * `[method]descriptor.*` (c1_0_4) → `_rt_inline_s1_0_4__t25`
  * `[method]error.*` / `filesystem-error-code` → `_rt_inline_s1_0_0__t1`
* Patch script:
  `/private/tmp/claude-501/…/scratchpad/fix_exporter_trampolines.py`
  (throwaway; not persisted). 22 trampolines patched.

Bench iter 1 with the patch:

```
wasi-nn-ort-mobilenet-smoke: model=/models/mobilenetv2.ort
wasi-nn-ort-mobilenet-smoke: input=/models/mobilenetv2_sample.bin
[BENCH-TRACE] fs-preopen-count() = 1
[BENCH-TRACE] fs-preopen-name(0) = "/models"
[BENCH-TRACE] fs-open(dir=0, path="mobilenetv2.ort", flags=1)
[BENCH-TRACE] fs-open returned fd=1000
[BENCH-TRACE] fs-stat(fd=1000)
[BENCH-TRACE] fs-stat returned {sizeBytes:"14105376", …, kind:"regular-file"}
[BENCH-TRACE] fs-read(fd=1000, maxLen=1048576)
assertion failed at adapter line 1257
promisingFn threw: unreachable
```

`stderr` writes now succeed (`self.kind` correctly reads as `Stderr`);
`fs-open` gets a real preopen id (dir=0, was 775059060 pre-patch);
`fs-stat` returns file metadata; `fs-read` starts, then the p1-adapter's
`fd_read` (line 1257 of the adapter's `lib.rs`) fires
`assert_eq!(data.as_ptr(), ptr)` and traps. That's V8.

## 3. V8 — Cross-scope `Result<Vec<u8>, StreamError>` return copy incomplete

### 3.1 The failing trampoline

```js
_bag["34"] = (function(_a0, _a1, _a2) {
    // Phase 2h cross-scope trampoline:
    //   c1_1_1 -> c1_0_0 :: wasi:io/streams@0.2.3#[method]input-stream.blocking-read
    ...
    const _dstH0 = _translateHandle(0, 0, _a0, true);  // (with V7 patch: _lookupRep)
    const _dstRetPtr = _target(_dstH0, _a1);
    // WARNING: return type of aggregate WIT type falls through as narrowed
    //   8-byte memcpy — covers list-header / result<enum,enum> shapes; larger
    //   aggregates need dedicated extractor coverage (Phase 2h extension).
    _copyBytes(dstMem, _dstRetPtr, srcMem, _a2, 8);
    if (_cabiPost) _cabiPost(_dstRetPtr);
});
```

The `_copyBytes(…, 8)` is a bare 8-byte memcpy of the RESULT HEADER —
just the outer disc + a Vec header. The Vec's backing bytes are still
in `dstMem` (c1_0_0's linear memory), not copied over to `srcMem`
(c1_1_1). And the Vec's pointer field points into c1_0_0's memory,
which is meaningless to the p1-adapter reading it out of its own
memory.

### 3.2 What the p1-adapter expects

`crates/wasi-preview1-component-adapter/src/lib.rs:1244-1257`:

```rust
let data = match state
    .with_one_import_alloc(ptr, len, || blocking_mode.read(wasi_stream, read_len))
{
    Ok(data) => data,
    ...
};
assert_eq!(data.as_ptr(), ptr);
```

The `with_one_import_alloc(ptr, len, …)` hooks the adapter's own
`cabi_realloc` so that when the returned `Vec<u8>` is CONSTRUCTED via
`realloc(0, 0, align, len)`, the returned pointer is the adapter's
pre-allocated `ptr` (the caller-supplied read buffer). This means the
data lands DIRECTLY in the caller's buffer, with no extra copy — the
`assert_eq!(data.as_ptr(), ptr)` proves the optimisation held.

For this to work end-to-end across the wac boundary, the trampoline
MUST:

1. Route the shim's `blocking_read` result-Vec allocation through the
   adapter's realloc. Equivalent: the trampoline must know
   `srcRealloc` was set up by the adapter to return `ptr` for the
   first allocation, and it must arrange for the shim's response to
   land at `ptr`.
2. OR: copy the shim's returned Vec bytes into the caller's buffer
   AND rewrite the ptr field in the response header so
   `data.as_ptr()` equals `ptr`.

Neither is what the current trampoline does. wit-js-bindgen needs a
proper cross-scope list-return extractor that either honours the
callee's realloc semantics or emits a compensating copy + ptr rewrite.

### 3.3 Fix locus for V8

wit-js-bindgen's `emit_import_result_mem` (or the shape-return
downgrade path added in Phase 2ℓ.6). The correct emission for
`Result<list<u8>, StreamError>` at a cross-scope trampoline is:

* Case Ok: (a) read `_dstList = _readU32(dstMem, _dstRetPtr+4)`, (b)
  read `_dstLen = _readU32(dstMem, _dstRetPtr+8)`, (c) allocate
  `_dstDst = srcRealloc(0, 0, 1, _dstLen)` using the CALLER's realloc,
  (d) `_copyBytes(dstMem, _dstList, srcMem, _dstDst, _dstLen)`, (e)
  write `(disc=0, ptr=_dstDst, len=_dstLen)` to `srcMem` at `_a2`. Case
  Err: mirror the existing 2-byte StreamError copy.

Deferred to Phase 2ℓ.12.

## 4. Bench-driver fixes that DO land

Two unambiguous cognition-side bugs surfaced during the deeper trace;
both land in this commit.

### 4.1 `fs-pread` / `fs-pwrite` primitives

wasi-rs commit `0b84d72` (`feat(wasi-p2-filesystem-cm): route
Descriptor::read + read_via_stream non-zero offsets through fs-pread`)
and follow-up `1459361` (`always route Descriptor::read/write through
fs-pread/fs-pwrite`) landed BEFORE this bench driver was reviewed. The
shim's `descriptor.read` now unconditionally calls the host's
`fs-pread`; missing that primitive in the driver's bag made the shim
fail every read with `Err(Io)`. Adds `bag['fs-pread']` (real impl via
`fsProvider.fsPread`) and `bag['fs-pwrite']` (returns permission-denied
— the reference mount is read-only). See
`web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs` +12/-0.

### 4.2 `fs-stat` field-naming

wit-js-bindgen's record-lowering path reads fields by JS-camelCase
name (`sizeBytes`, `mtimeNs`), not WIT-kebab-case
(`'size-bytes'`, `'mtime-ns'`). The old bench driver returned only
kebab-case fields; the transpile lowering read `undefined` and threw
`Cannot convert undefined to a BigInt` on `BigInt(undefined)`. Fix:
return only the JS-camelCase form. See
`web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs` +5/-2.

## 5. Files touched

**Cognition (local main, UNPUSHED):**

* `web/test/bench-runtime-wasi-nn-ort-hostboundary.mjs` — bench-driver
  bug fixes per §4. +17 / -2.
* `docs/wasmcm-interpreter-replacement-option-e-phase2l11-landing.md`
  — this document.

**wit-js-bindgen:** NOT modified. V7 + V8 documented above; both are
emitter-side and belong to the Option E arc; task explicitly forbade
touching that arc this phase.

**wasi-rs / wasmtime:** NOT modified. wasi-rs branch
`feat/wasi-rs-boot-time-breadcrumbs` retained at `~/git/wasi-rs` (1
commit ahead of origin). No shim rebuild required for V7 (that's the
approach-A rationale); a hypothetical approach-B fix (rebuild shim
with newer wit-bindgen) is out of scope.

**Peer's Lane 2 f16 WIP** (`web/src/embed-e5/`, `web/src/embed/`,
`crates/executorch-runtime-native/README.md`,
`web/public/runtime/gliner-reference_gliner.json`): UNTOUCHED.

## 6. Ceiling verdict + Option E deployment status

* Phase 2j's 60× interpreter-vs-direct-ORT ceiling — the value the
  Phase 2ℓ arc was designed to reproduce end-to-end in cognition —
  **remains UNVALIDATED.** The bench still traps; wall-time /
  inference-time numbers are meaningless until V7 + V8 land.
* **Option E is NOT deployed in cognition's ORT adopt lane.** Two
  wit-js-bindgen emitter gaps (V7 rep-as-handle mismatch, V8 list-
  return cross-scope byte copy) sit between the current transpile
  output and a successful bench. Both are additive changes to the
  Phase 2ℓ emitter surface and should compose with the Phase 2ℓ.10
  scope-bound wrapper landing.
* Handoff for TVM + ExecuTorch adopt lanes still blocked. Those lanes
  use the same wit-js-bindgen transpile pipeline; V7 + V8 apply
  uniformly.

## 7. Cross-refs

* Parent (Phase 2ℓ.10 landing):
  [`wasmcm-interpreter-replacement-option-e-phase2l10-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l10-landing.md)
* Grandparent (Phase 2ℓ.8 breadcrumb diagnosis):
  [`wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l8-breadcrumb-diagnosis.md)
* Great-grandparent (Phase 2ℓ.7 landing):
  [`wasmcm-interpreter-replacement-option-e-phase2l7-landing.md`](./wasmcm-interpreter-replacement-option-e-phase2l7-landing.md)
* Root trap diagnosis:
  [`wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md`](./wasmcm-interpreter-replacement-option-e-phase2l-trap-diagnosis.md)
* wit-js-bindgen pin (unchanged this phase): `d9a77b2`.
* cargo-component / p1-adapter provenance: cargo-component v0.21.1 →
  `wasi-preview1-component-adapter-provider = 29.0.1` → wasmtime
  v29.0.1 (`crates/wasi-preview1-component-adapter/src/descriptors.rs`
  line 152: `#[link(wasm_import_module = "wasi:filesystem/preopens@0.2.2")]`).
* wit-bindgen source verified: `~/.cargo/registry/src/index.crates.io-
  1949cf8c6b5b557f/wit-bindgen-rust-0.36.0/src/interface.rs:207-248`.
* Instrumentation scripts (throwaway, in scratchpad):
  `instrument.py`, `fix_exporter_trampolines.py`.
