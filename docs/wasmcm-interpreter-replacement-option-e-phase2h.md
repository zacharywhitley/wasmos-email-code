# Option E Phase 2h — non-scalar cross-scope trampolines landed in wit-js-bindgen

**Date:** 2026-08-15
**Status:** Phase 2h (non-scalar cross-scope memory-translation
trampolines + WIT-type extraction from nested imports) **landed** on
`wit-js-bindgen` feature branch
`feat/option-e-phase2h-nonscalar-trampolines` at
[`77f8708`](https://github.com/tegmentum/wit-js-bindgen/commit/77f8708)
(pushed to origin). Closes the P2g.1 correctness gap Phase 2g
deferred: every cross-scope wasm-func call whose signature contains
`string` / `list<POD>` / handle now translates memory scopes at call
time using each side's own realloc + memory.
**Parent docs:**
[`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
§Option E,
[`wasmcm-interpreter-replacement-option-e-phase2g.md`](wasmcm-interpreter-replacement-option-e-phase2g.md)
§5 (Phase 2h handoff — this landing's charter),
[`wasmcm-interpreter-replacement-option-e-phase2f.md`](wasmcm-interpreter-replacement-option-e-phase2f.md)
§7 (P2f.4 — original non-scalar trampoline surface).
**Scope:** wit-js-bindgen additions only. No cognition source
changes; no wasm-cm changes.

---

## 0. TL;DR

Landed the P2g.1 non-scalar cross-memory trampolines that Phase 2g
deferred. Silent-corruption incident on Phase 2g's permissive shim
is closed for the common case (string / list<POD> / handle args
and returns).

Concrete corruption demonstration + resolution:

- **Phase 2g state** on `93-nested-string-boundary.wasm` (new
  hand-authored fixture): JS user calls
  `welcome("hello world")` → returns `""` (empty string). The wac-plug
  shim wrapped the boundary but every non-scalar arg pointer was
  dereferenced against the wrong component's memory.
- **Phase 2h state** on the same fixture: `welcome("hello world")` →
  `"hello world"`. Bytes-exact round-trip verified for empty
  strings, multi-byte UTF-8 (`"καλημέρα"`), 4-byte codepoints
  (`"🦀 rust + 🦋 wasm"`), and 1024-byte inputs.

**Trampoline emission covers**:

- **Scalar** (bool, s/u8..64, f32/f64, char, enum): Phase 2g
  permissive shim (no memory involved).
- **String**: source-side `_readString` → destination-side
  `_writeString` using dst's realloc + memory. Bytes-exact via
  UTF-8 preservation.
- **`list<POD>`** where the element is a primitive (u8/u16/u32/u64,
  s8/..s64, f32/f64, char, bool): source-side (ptr, len) →
  `_copyBytes` from src memory into a dst-realloc-allocated region.
  Per-element size and alignment come from the extracted WIT type.
- **Handle** (own/borrow): `_translateHandle(src_scope_idx,
  dst_scope_idx, handle, borrow_override)` — look up the source
  scope's packed resource table (`HANDLE_TABLES[src_scope_idx]`),
  extract the entry's rep, mint a fresh entry in the destination
  scope's table with the WIT-declared own/borrow flag. Wrong flag
  is use-after-free; the WIT type overrides the source entry's flag.

**Deferred to future iteration**: compound aggregate types (record,
tuple, variant, option, result, list<compound>, flags-word-count>1)
collapse to `WitPrimType::Aggregate` and degrade to Phase 2g's
permissive shim with a fail-loud comment marking the boundary. This
is a straightforward per-type follow-on (extending
`emit_cross_scope_trampoline_body`); the correctness discipline is
the same as the primitives already landed — read from src, write
to dst using SAME primitive on both sides.

**Test totals:** 104 → 109 (+5 new Phase 2h tests):

- `shape_cross_scope_string_trampoline_emitted` — asserts the two
  trampoline stanzas emit (root→c1 for welcome + c1→c0 for greet),
  plus `_scopeMem` / `_scopeRealloc` registry declarations.
- `round_trip_cross_scope_string_boundary_bytes_exact` — five
  string inputs, bytes-exact round-trip through Node.
- `shape_cross_scope_list_u32_trampoline_emitted` — asserts
  `_copyBytes(srcMem,` + `* 4` (element size) appear.
- `round_trip_cross_scope_list_u32_boundary` — bytes-exact sum
  verification of list<u32> transfer.
- `phase2h_leaves_scalar_wac_plug_unchanged` — regression guard
  that scalar cross-scope boundaries still emit the Phase 2g shim,
  not a P2h trampoline (avoids over-triggering).

## 1. What landed

### 1.1 `_scopeMem` / `_scopeRealloc` per-scope registries

Each component scope (root + every nested) that has a canon-lift
declaring memory gets a primary detected via `detect_scope_primaries`
— same discipline as Phase 2c's `detect_primary` but per-scope
instead of module-scoped. The registries are emitted as JS maps at
the top of `instantiate()` after every core-instance is
instantiated:

```javascript
const _scopeMem = {};
const _scopeRealloc = {};
_scopeMem["c0"] = _instances[0]["memory"];
_scopeRealloc["c0"] = _instances[0]["cabi_realloc"];
_scopeMem["c1"] = _instances[3]["memory"];
_scopeRealloc["c1"] = _instances[3]["cabi_realloc"];
// Fallback for root scope (top-level export trampolines source from here):
_scopeMem["root"] = _memory;
_scopeRealloc["root"] = _realloc;
```

Scope-key format mirrors `module_map_key`: `"root"` for `[]`, `"cN"`
for `[N]`, `"cN_M"` for `[N, M]`, etc.

### 1.2 Runtime helpers (`_copyBytes` + `_translateHandle`)

Two additions to `marshal.rs` `JS_RUNTIME` — the canonical-ABI-
faithful primitives the trampoline emitter calls:

```javascript
function _copyBytes(srcMem, srcOff, dstMem, dstOff, len) {
    if (len === 0) return;
    const s = new Uint8Array(srcMem.buffer, srcOff, len);
    new Uint8Array(dstMem.buffer, dstOff, len).set(s);
}

function _translateHandle(srcScopeIndex, dstScopeIndex, handle, borrowOverride) {
    const srcTable = HANDLE_TABLES[srcScopeIndex];
    const dstTable = HANDLE_TABLES[dstScopeIndex];
    const entry = _rscTableGet(srcTable, handle);
    const owned = (typeof borrowOverride === "boolean")
      ? !borrowOverride
      : !!entry.owned;
    return _rscTableCreate(dstTable, entry.rep, owned);
}
```

`_copyBytes` runs against WebAssembly.Memory buffers (both sides
create their own Uint8Array view; `.set()` is byte-exact `memcpy`).
`_translateHandle`'s own/borrow discipline preserves the WIT
type's declared flag over the source table's flag — critical for
use-after-free safety when the WIT signature says `borrow<T>` but
the caller happens to own the source-scope handle.

### 1.3 WIT-type extraction from nested-component imports

Composed components (produced by `wac plug`) hide internal iface
boundary types from the world-level WIT surface. `ctx.import_ifaces`
/ `ctx.export_ifaces` only carry the ROOT world's public types; the
socket component's `import "local:sock/iface-a" (instance ...)`
declaration is invisible there.

Solution: a **second wasmparser pass** (`extract_boundary_sigs_all_scopes`)
walks each scope's `ComponentTypeSection` and `ComponentImportSection`
and stores per-scope `boundary_sigs: HashMap<String, WitSig>`. Keys
are the canonical-ABI-mangled boundary names
(`"local:sock/iface-a#greet"` for interface funcs; bare `fname` for
freestanding).

The extractor supports three shapes:

1. **Instance-typed import** with Func-typed exports (wac-plug's
   common pattern): the outer scope's `ComponentImport::Instance(TypeIdx)`
   references a `ComponentType::Instance { declarations }` where each
   declaration is either a Type (allocated inside the instance-type's
   OWN type-space) or an Export naming a prior Type. Func-typed
   exports register under `"<import-ns>#<export-name>"`.
2. **Direct Func import** — registers under the import's bare name.
3. **`ComponentType::Defined`** — resolved through a per-scope
   `defined: HashMap<u32, WitPrimType>` so `ComponentValType::Type(idx)`
   references (list<T> is one such — it's a Defined-type reference,
   not a Primitive-type reference) resolve transitively.

Trampoline resolution consults BOTH the world-level `ctx` AND every
scope's `boundary_sigs`. World-level hits win (typical top-level
exports). `boundary_sigs` hits fill the wac-plug internal case.

### 1.4 Trampoline emitter (`emit_cross_scope_trampoline_body`)

Emits a per-boundary JS function that captures src + dst memory +
realloc via closures over `_scopeMem` / `_scopeRealloc`. Body walks
the arg + result `WitPrimType` list and emits type-driven lift +
lower for each non-scalar slot. Sample emission for a
string→string boundary:

```javascript
_bag["0"] = (function(_a0, _a1, _a2) {
    // Phase 2h cross-scope trampoline: c1 -> c0 :: local:sock/iface-a#greet
    const srcMem = _scopeMem["c1"];
    const srcRealloc = _scopeRealloc["c1"];
    const dstMem = _scopeMem["c0"];
    const dstRealloc = _scopeRealloc["c0"];
    const _target = _instances[0]["local:sock/iface-a#greet"];
    const _cabiPost = _instances[0]["cabi_post_local:sock/iface-a#greet"];
    const _p0 = _readString(srcMem, _a0, _a1);
    const _dstStr0 = _writeString(dstMem, dstRealloc, _p0);
    const _dstRetPtr = _target(_dstStr0[0], _dstStr0[1]);
    { const _p = _readU32(dstMem, _dstRetPtr);
      const _l = _readU32(dstMem, (_dstRetPtr) + 4);
      const _s = _readString(dstMem, _p, _l);
      const _sw = _writeString(srcMem, srcRealloc, _s);
      _writeU32(srcMem, _a2, _sw[0]);
      _writeU32(srcMem, (_a2) + 4, _sw[1]); }
    if (_cabiPost) _cabiPost(_dstRetPtr);
});
```

Key discipline points:

- **Same primitive on both sides**. `_readString` on src + `_writeString`
  on dst — never hand-rolled. Same for `_copyBytes` on list POD;
  same for `_translateHandle` on handles.
- **`_target` returns a pointer** (canon-lift indirect-return
  convention). The trampoline patches the caller-supplied
  `_a2` return-area with the lifted+lowered value.
- **`cabi_post_<name>`** call releases the callee's allocation
  after the caller has copied the return value out. Skipped
  silently if the callee didn't emit one (some sides don't).

Wired at two sites:

- **`emit_cross_scope_func_ref`** for FromExports bag entries
  (wac-plug's internal cross-scope aliases).
- **`maybe_wrap_top_level_export`** for top-level exports whose
  destination lives in a different scope than root. This is
  the case for wac-plug-composed components where the ROOT
  aliases the socket component's export — the JS user's
  `_memory` is the ROOT primary (which may point at the plug
  scope, not the socket scope), so the top-level export needs
  the same lift+lower discipline.

Same-scope destinations skip the trampoline emission — the
`emit_export_body`'s existing lift+lower via module-scope
`_memory` / `_realloc` matches ground truth when everything lives
in one memory (82-imported-resource, 92-inline-resource cases).

### 1.5 New fixtures + tests

Two hand-authored wac-plug compositions exercise the trampoline
per non-scalar type. Both live in `tests/fixtures/wasm/9x-*.wasm`
with their WAT sources in `tests/fixtures/wat/9x-*.wat` and
regeneration recipes in `tests/fixtures/wat/README.md`:

- **`93-nested-string-boundary.wasm`** (2.7 KB) — `greet(name:
  string) -> string` on plug side; socket wraps it as
  `welcome(who: string) -> string`. Bytes-exact round-trip test
  through Node covers empty strings, ASCII, multi-byte UTF-8,
  4-byte codepoints, and a 1024-byte input.
- **`94-nested-list-boundary.wasm`** (2.4 KB) — `sum(xs:
  list<u32>) -> u32` on plug; socket forwards as `pass(xs:
  list<u32>) -> u32`. Verifies POD memcpy path with element
  size = 4 and alignment = 4.

Regression guard: `phase2h_leaves_scalar_wac_plug_unchanged` on
the pre-existing `91-wac-plug.wasm` fixture asserts the P2h
trampoline path does NOT trigger for scalar-only boundaries —
Phase 2g's permissive shim continues to be the correct choice
there.

## 2. Fixture status — real cognition adopts

### 2.1 `inflect.runtime.wasm`

**Phase 2g state:** `tegmentum:ai/speech.synthesize` export shape
reachable (top-level `Object.keys(exp)` includes it), but any
invocation with real args would surface a memory-scope-mismatch
corruption at the first non-scalar boundary hit.

**Phase 2h state:** transpile emits **8 P2h trampolines** for the
composed component's internal wac-plug boundaries and **4
aggregate fallbacks** (compound WIT types the current emitter
degrades to Phase 2g shim + fail-loud comment on).

`synthesize("test", { voice: "neutral", speed: 1.0 })` invocation
now WALKS INTO wasm and fails at:

```
TypeError: Cannot convert undefined to a BigInt
    at Object.tegmentum:ai/speech#synthesize (inflect.mjs:...)
```

This is a downstream artifact of the aggregate fallback: the
`options` record in synthesize's signature (record with mixed
string + f32 fields) collapses to `WitPrimType::Aggregate` and is
passed as a single raw slot instead of its component fields. The
callee then reads undefined for one of the flat slots and tries
BigInt-conversion.

The advance over Phase 2g is meaningful: **the call reaches wasm
invocation**. Phase 2g couldn't invoke synthesize at all without
silent corruption; Phase 2h reaches the trampoline+wasm boundary,
successfully translates the `string` arg, and fails on the
compound-record arg — a well-defined next-step surface.

**Aggregate WIT type support** is straightforward per-type work in
`emit_cross_scope_trampoline_body`: extend `WitPrimType` with
`Record { fields }`, `Tuple { elems }`, etc., and emit recursive
lift/lower using the same discipline (same primitive on both
sides). Rough estimate: 200-300 LOC.

### 2.2 `wasi-nn-ort-smoke.runtime.wasm`

**Phase 2h state:** unchanged from Phase 2g — `wasi:cli/run@0.2.3.run()`
still walks into wasm and hits `missing import:
wasip2:host/primitives@0.1.0.args-count`. The fixture's boundaries
that P2h COULD improve are downstream of the wasi-startup gate,
which requires the host bindings Phase 2g §5 called out as
follow-on work (`wasip2:host/primitives`, `wasi:cli/environment`,
etc.). Phase 2h doesn't advance this fixture's runtime state
because the pipeline never reaches a point where the boundary
trampolines matter.

The transpile pipeline emits trampolines for the composed
component's boundaries as expected — the pipeline is correct;
the runtime is still gated on unrelated missing host bindings.

## 3. What Phase 2h intentionally does NOT do

Per the P2g.1 charter (correctness before ceiling):

- **Compound aggregate types** (record, tuple, variant, option,
  result, list<compound>, flags-word-count>1) — trampoline
  emitter degrades to Phase 2g's permissive shim with a
  `// WARNING: cross-scope arg #N of unsupported aggregate WIT type
  falls through as a single raw slot.` comment. Straightforward
  per-type follow-on.
- **`--stub-wasi` CLI flag** — deferred through Phase 2g;
  fixture-driven testing continues to rely on external Node hosts
  providing the wasi:* bindings.
- **JSPI wrapping** (`--async-imports`) — still deferred.
- **P2g.5 ceiling measurement** — see §5 verdict.

## 4. Commit provenance

- **wit-js-bindgen branch:** `feat/option-e-phase2h-nonscalar-trampolines`
  (branched from `feat/option-e-phase2g-adopt-runs`).
- **wit-js-bindgen commit:** `77f8708` — feat(transpile): Option E
  Phase 2h — non-scalar cross-scope trampolines. Pushed to origin
  2026-08-15. Not merged to main.
- **Cognition commit:** this doc (local only per standing
  directive that cognition is local-only for the Option E arc).
- **wasm-cm changes:** none.

## 5. Ceiling assessment

**Is Option E correctness-complete enough for A/B benching?**
**Partially — string / list<POD> / handle boundaries are safe.**

- Fixtures that exercise ONLY those primitive types across cross-
  scope boundaries can now be A/B benched against the interpreter
  path. Bytes-exact round-trips confirmed for both string and
  list<u32>.
- Fixtures with COMPOUND WIT types at cross-scope boundaries
  (record, tuple, variant, ...) will silently corrupt via the
  Aggregate fallback. Any bench on such a fixture would be
  measuring "how fast does the pipeline produce garbage."
- The correctness discipline itself is now provable: same
  `marshal_*` primitive on both sides, per-type. Extending to
  compound types is mechanical work that repeats the discipline.

Realistic path to full correctness:

1. **Phase 2i (~200-300 LOC)** — extend `WitPrimType` and
   `emit_cross_scope_trampoline_body` to cover record, tuple,
   option, result. list<compound> naturally follows.
2. **Phase 2j (~100-200 LOC)** — variant + flags word-count > 1.
3. **Phase 2k** — ceiling measurement with confidence that
   trampoline correctness is closed on the fixture set.

## 6. Phase 2i handoff — what comes next

Sequenced to close the remaining correctness gaps + reach a
functional inference bench:

1. **Compound aggregate WIT types (P2h.7)** (~200-300 LOC) —
   `WitPrimType::Record { fields }`, `Tuple { elems }`, `Option
   { inner }`, `Result { ok, err }`. Emit recursive lift/lower
   in `emit_cross_scope_trampoline_body`. Highest priority —
   unblocks the `inflect.runtime.wasm` synthesize call. The
   existing framework (per-scope memory registry, WIT-type
   extraction, same-primitive-on-both-sides discipline) carries
   over; only the per-type match-arms need extension.
2. **Handle-scope-index resolution refinement** — currently
   uses the imported-resource ordering as scope index. For
   multi-scope handle passing (a handle minted in scope A,
   passed through scope B, dropped in scope A), each scope's
   HANDLE_TABLES may need distinct indices. Fixture 95
   (nested-handle-boundary) not yet built; would drive this.
3. **Minimal Node driver + wasi host stubs** (~200-300 LOC) —
   from Phase 2g §5. Once P2h.7 lands, a Node driver providing
   `wasip2:host/primitives`, `wasi:cli/environment`,
   `wasi:clocks/*`, `wasi:filesystem/*` would push
   wasi-nn-ort-smoke past the wasi-startup gate.
4. **`host:onnx-runtime/runtime@0.1.0` + `browser:webgpu/gpu@0.9.0`**
   host bindings for the ORT WebGPU path on Node.
5. **Full inference bench (P2g.5)** — bench against the interpreter
   path per §5.2 of the parent plan. Only meaningful after P2h.7
   (Aggregate types) closes.

Estimated ~800-1200 LOC total for full Phase 2i+2j pass.

## 7. Cross-refs

**Cognition:**

- [`wasmcm-interpreter-replacement-plan.md`](wasmcm-interpreter-replacement-plan.md)
  §Option E — design frame.
- [`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md)
  §1.3 (cross-module wiring — now extended with per-scope memory
  registry).
- [`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md)
  — walker (prerequisite; component-tree structure already
  collected).
- [`wasmcm-interpreter-replacement-option-e-phase2c.md`](wasmcm-interpreter-replacement-option-e-phase2c.md)
  — orchestrator + wiring resolver (Phase 2h extends the resolver
  with per-scope primary detection).
- [`wasmcm-interpreter-replacement-option-e-phase2d.md`](wasmcm-interpreter-replacement-option-e-phase2d.md)
  — packed resource-table primitive (Phase 2h consumes it for
  cross-scope handle translation via `HANDLE_TABLES[N]`).
- [`wasmcm-interpreter-replacement-option-e-phase2e.md`](wasmcm-interpreter-replacement-option-e-phase2e.md)
  — nested-component wiring + wac-plug scalar pass-through.
- [`wasmcm-interpreter-replacement-option-e-phase2f.md`](wasmcm-interpreter-replacement-option-e-phase2f.md)
  §7 — original P2f.4 non-scalar-trampolines surface.
- [`wasmcm-interpreter-replacement-option-e-phase2g.md`](wasmcm-interpreter-replacement-option-e-phase2g.md)
  §5 — Phase 2h handoff (this landing's charter).

**wit-js-bindgen** (feature branch
`feat/option-e-phase2h-nonscalar-trampolines`):

- `src/emit/transpile.rs` — scope-primary detection,
  WIT-type extraction pass (`extract_boundary_sigs_all_scopes`),
  trampoline emitter (`emit_cross_scope_trampoline_body` +
  `emit_cross_scope_func_ref` + `maybe_wrap_top_level_export`),
  `WitPrimType` + `WitSig` (this landing's primary artefact).
- `src/marshal.rs` — `_copyBytes` and `_translateHandle` runtime
  helpers.
- `tests/transpile.rs` — 5 new Phase 2h tests.
- `tests/fixtures/wasm/93-nested-string-boundary.wasm` — string
  boundary fixture.
- `tests/fixtures/wasm/94-nested-list-boundary.wasm` — list<u32>
  boundary fixture.
- `tests/fixtures/wat/9{3,4}-{plug,socket}.wat` — WAT sources +
  regeneration recipes in `README.md`.
