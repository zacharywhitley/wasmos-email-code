# Phase C C8-consolidate-deserialize-arm — factor `element_descriptor_pair_for_prim` active arms into a shared arm-body helper (batch 25, Layer-1-only refactor, zero snapshot delta)

Twice-punted consolidation arc, first flagged in `docs/design-async-phase-c8-runtime-fixup-9.md` §Q6, restated in `docs/design-async-phase-c8-runtime-fixup-10.md` §Q6, and explicitly recommended as the natural next batch in `docs/design-async-phase-c8-runtime-fixup-12.md` §15. Companion to the earlier `docs/design-async-phase-c8-consolidate-async-task-factories.md` (JS_P3_SCHEDULER factory consolidation, batch 7 equivalent) — this arc applies the same "Option C thin-adapter" pattern to the Rust-side arm-body construction of `pub(crate) fn element_descriptor_pair_for_prim(prim: &WitPrimType) -> String` at `src/emit/transpile.rs:6798-7039`. Baseline: `main` at `cea326b` (`git log -1 --oneline` at scout start; `git diff 9f06cda..cea326b --stat` shows the only delta between fixup-12's baseline and this arc's baseline is the fixup-12 design doc itself, so every anchor line in fixup-12 §3 remains valid for this arc). Blast radius: single Rust file (`src/emit/transpile.rs`); zero emit-side output delta (byte-for-byte identical JS strings); zero fixture reblesses; zero JS_RUNTIME / JS_P3_WAITABLES touch. This is a PURE-REFACTOR arc: the "hard" work is proving byte-identity of the emit through a set of Layer-1 witnesses that grep the source file for the exact JS literals the pre-refactor form produced.

---

## §1. Goal

**One-sentence statement.** Extract the shared arm-body construction pattern of `element_descriptor_pair_for_prim` — the copy / [copyCross] / serialize / deserialize / size / align object-literal shape — into a small helper (`fn build_pointer_arm(...)` — Option A per §5) so that the four fixup-9/10 active pointer-carrying arms (`String`, `ListOfHandleStringTuple`, `ErrorContext`, `ListOfErrorContext`) become one- to two-line call-sites returning byte-identical JS text, retiring the twice-deferred consolidation debt flagged by `docs/design-async-phase-c8-runtime-fixup-9.md` §Q6, `docs/design-async-phase-c8-runtime-fixup-10.md` §Q6, and recommended as batch 25 by `docs/design-async-phase-c8-runtime-fixup-12.md` §15.

**Origin authorities**:

- **Fixup-9 §Q6 (`docs/design-async-phase-c8-runtime-fixup-9.md:471-479`)**: *"Answer: **DEFER to a separate `C8-consolidate-deserialize-arm` follow-up arc** [...] Adding an arm-body factor pattern touches every arm and expands the fence surface. Consolidation is a Layer-1-only refactor with zero snapshot delta — perfect for a small standalone arc."*
- **Fixup-10 §Q6 (`docs/design-async-phase-c8-runtime-fixup-10.md:511`)**: *"Answer: **DEFAULT: DEFER to a separate `C8-consolidate-deserialize-arm` arc** [...] Consolidation is a Layer-1-only refactor with zero snapshot delta — perfect for a small standalone arc."*
- **Fixup-12 §15 (`docs/design-async-phase-c8-runtime-fixup-12.md:289-305` — CANDIDATE A, STRONGLY RECOMMENDED)**: *"scope tension that motivated deferral has resolved (all fixup-9/10/11 cousin patterns now stable). Layer-1-only refactor, 0 snapshot delta expected."*

## §2. Scope

### IN (this arc's factor targets)

The **ACTIVE (non-throw-stub) deserialize arms** in `element_descriptor_pair_for_prim` whose bodies share the pointer-carrying / bridged-payload shape:

1. **`WitPrimType::String`** — active since fixup-9 (landed `06f9e78`). Arm at `src/emit/transpile.rs:6920-6925`. Shape: `copy(8) + copyCross(_copyString) + serialize(no-op) + deserialize(_liftString) + size 8/align 4`.
2. **`WitPrimType::ListOfHandleStringTuple { .. }`** — active since fixup-9. Arm at `src/emit/transpile.rs:6950-6961`. Shape: `copy(8) + copyCross(_copyListOfHandleStringTuple with baked handle_first/handle_borrow/handle_resource_scope_idx) + serialize(no-op) + deserialize(_liftListOfHandleStringTuple with baked 3 args) + size 8/align 4`.
3. **`WitPrimType::ErrorContext`** — active since fixup-10 (landed `5242eee`). Arm at `src/emit/transpile.rs:7000-7005`. Shape: `copy(_writeU32/_readU32 — 4-byte handle copy, NOT copyBytes) + copyCross(_bridgeErrorContext) + serialize(no-op) + deserialize(_liftErrorContext(_readU32(m, ptr))) + size 4/align 4`.
4. **`WitPrimType::ListOfErrorContext`** — active since fixup-10. Arm at `src/emit/transpile.rs:7026-7031`. Shape: `copy(8) + copyCross(_copyListOfErrorContext) + serialize(no-op) + deserialize(_liftListOfErrorContext) + size 8/align 4`.

**Scalar arm sub-branches** (`src/emit/transpile.rs:6800-6828`) — six inline scalar branches (1/2/4-int, 4-float, 8-int, 8-float) plus a catch-all `_ =>` throw-stub. These fit a SEPARATE (simpler) factor candidate (§5.4) because their shape is `copy(_readN + _writeN) + serialize(_writeN with val) + deserialize(_readN)` — no size/align field, no copyCross. **RECOMMENDED IN-SCOPE (Q4 default)**: bundle the scalar consolidation into this arc as sub-factor `build_scalar_arm(kind)` since the shape is highly regular and the Layer-1 witness surface (fixup-8 Test 1's `deserialize: (m, ptr) => _readU32(m, ptr)` sentinel) is easy to preserve.

**`WitPrimType::RecordPod { size, align, flat_slots }` (uniform u32 / uniform u64 branches)** — arm at `src/emit/transpile.rs:6850-6879`. Deserialize is **dynamically synthesized** by a loop over slot count (`0: _readU32(m, ptr + 0), 1: _readU32(m, ptr + 4), ...`). Copy + serialize are `_copyBytes(m, X, m, Y, {size})`. **RECOMMENDED OUT-OF-SCOPE for this arc (Q4 default)**: the loop synthesis is arm-specific and does not fit the "pointer-carrying-lift" factor cleanly; consolidating it would require a second factor (`build_record_pod_arm`) with distinct signature. Defer to a follow-up arc if the pattern grows to 3+ dynamic synthesis arms.

### OUT

- **The 9 DEFERRED throw-stub arms** (per `docs/design-async-phase-c8-runtime-fixup-12.md` §2 exhaustive triage):
  - `WitPrimType::ListOfString` (`:6934-6939`), `WitPrimType::ListPod { .. }` (`:6926-6933`), `WitPrimType::ListOfStringStringTuple` (`:6962-6967`), `WitPrimType::ResultListErr { .. }` (`:6968-6976`), `WitPrimType::RecordAggregate { .. }` (`:6880-6886`), `WitPrimType::Variant { .. }` (`:6887-6893`), `WitPrimType::Flags { .. }` (`:6894-6900`), `WitPrimType::Enum { .. }` (`:6901-6907`), the RecordPod non-uniform inline else-branch (`:6867-6871`).
  - Rationale: fail-loud throw-stubs are enumeration ceremony (each carries the arm's own sentinel string like `"unhandled ListOfString at fixup-8"`), not repeated code. Collapsing them into a factory would sacrifice the fail-loud discipline (per C6b) that fixup-12 §2 grep-verified is holding at baseline (`rg -c 'elemDesc.deserialize fallback: unhandled' tests/expected/` returns 0 files — every deferred throw-stub is dead code, which is the DESIRED end-state). **Q3 default**: NO — do NOT factor the throw-stub arms; leave the fail-loud sentinels verbatim.
  - Per-arm cross-check: throw-stubs also emit `copy: (m, src, dst) => _copyBytes(m, src, m, dst, {size})` (for pointer-carrying arms that have a known `size`) and unique `copyCross:` bodies that differ arm-by-arm. Since only the `deserialize:` field is uniform ("throw a specific sentinel"), and since that field's sentinel string IS the arm's identity, factoring would delete the sentinel identity. Keep verbatim.

- **`src/marshal.rs`** — zero touch. The `_liftString` / `_liftListOfHandleStringTuple` / `_liftErrorContext` / `_liftListOfErrorContext` JS-side lift helpers (`src/marshal.rs:383, 482, 155, 1318`) are ALREADY the runtime-level DRY factor for the deserialize expressions; this arc consolidates the Rust-side emit that INVOKES them, not the JS-side helpers themselves.

- **`src/emit/js.rs`** — zero touch. No `element_descriptor_pair_for_prim` cousin lives in `js.rs`; the factor is transpile.rs-local.

- **Fixture snapshots (`tests/expected/**/*.mjs`)** — zero touch. Byte-identical emit is a Fence invariant.

### IN-SCOPE-IF-ZERO-MARGINAL-COST (piggyback candidates)

- **BRANCH-D1**: Layer-1 witness that grep-asserts each in-scope arm's exact pre-refactor emit string still appears in transpile.rs source (via the fixup-8/9/10 witnesses' `include_str!("transpile.rs")` pattern — see §7). MANDATORY per zero-snapshot-delta acceptance test.
- **BRANCH-D2**: One new Layer-1 witness `p3_c8_consolidate_deserialize_arm_helper_present` asserting the new helper function symbol lives in `src/emit/transpile.rs`. Small ceremony, keeps naming rhythm.
- **BRANCH-D3**: LoC-reduction fence (§12): `element_descriptor_pair_for_prim` line count measurably shrinks (target: −20 to −40 net lines).

## §3. Anchors — line-verified at baseline `cea326b`

Baseline note: `git diff 9f06cda..cea326b --stat` shows the only delta is `docs/design-async-phase-c8-runtime-fixup-12.md`, so every fixup-12 §3 anchor holds identically at `cea326b` (**+0 drift** vs fixup-12). Re-verified below by direct `grep`.

### Emit-site (target of this arc)

- **`fn element_descriptor_pair_for_prim`** — `src/emit/transpile.rs:6798` (`grep -n "fn element_descriptor_pair_for_prim" src/emit/transpile.rs`; single hit). Function body spans `:6798-7039` (242 lines). No other helpers exist in the file with `Descriptor` / `Elem` in the name (`grep -n "fn .*[Dd]escriptor\|fn .*[Ee]lem" src/emit/transpile.rs | head -30` returns ONLY the target).

### In-scope arms (byte-verified)

| Arm | Line range | Deserialize expr (verbatim) | Category |
|---|---|---|---|
| `Scalar {byte_size=1}` | `:6801-6804` | `(m, ptr) => _readU8(m, ptr)` | Scalar sub-branch |
| `Scalar {byte_size=2}` | `:6805-6808` | `(m, ptr) => _readU16(m, ptr)` | Scalar sub-branch |
| `Scalar {byte_size=4, float=false}` | `:6809-6812` | `(m, ptr) => _readU32(m, ptr)` | Scalar sub-branch |
| `Scalar {byte_size=4, float=true}` | `:6813-6816` | `(m, ptr) => _readF32(m, ptr)` | Scalar sub-branch |
| `Scalar {byte_size=8, float=false}` | `:6817-6820` | `(m, ptr) => _readU64(m, ptr)` | Scalar sub-branch |
| `Scalar {byte_size=8, float=true}` | `:6821-6824` | `(m, ptr) => _readF64(m, ptr)` | Scalar sub-branch |
| `Scalar` catch-all `_` | `:6825-6827` | throw-stub `unhandled Scalar byte_size at fixup-8` | OUT (fail-loud) |
| `RecordPod {..}` uniform-u32 branch | `:6851-6858` | dynamic loop `(m, ptr) => ({ 0: _readU32(...), ... })` | OUT (dynamic synth) |
| `RecordPod` uniform-u64 branch | `:6859-6866` | dynamic loop `(m, ptr) => ({ 0: _readU64(...), ... })` | OUT (dynamic synth) |
| `RecordPod` non-uniform else | `:6867-6871` | throw-stub `unhandled RecordPod (size=..., align=..., flat_slots=...) at fixup-8` | OUT (fail-loud) |
| `RecordAggregate {size, align}` | `:6880-6886` | throw-stub | OUT (fail-loud) |
| `Variant {size, align, ..}` | `:6887-6893` | throw-stub | OUT (fail-loud) |
| `Flags {size, align}` | `:6894-6900` | throw-stub | OUT (fail-loud) |
| `Enum {size, align, ..}` | `:6901-6907` | throw-stub | OUT (fail-loud) |
| **`String`** | `:6920-6925` | `(m, ptr) => _liftString(m, ptr)` | **IN — pointer-carrying** |
| `ListPod {elem_size, elem_align}` | `:6926-6933` | throw-stub `unhandled ListPod at fixup-8` | OUT (fail-loud) |
| `ListOfString` | `:6934-6939` | throw-stub `unhandled ListOfString at fixup-8` | OUT (fail-loud) |
| **`ListOfHandleStringTuple {handle_first, handle_borrow, handle_resource_scope_idx}`** | `:6950-6961` | `(m, ptr) => _liftListOfHandleStringTuple(m, ptr, {handle_first}, {handle_borrow}, {handle_resource_scope_idx})` | **IN — pointer-carrying (parameterized)** |
| `ListOfStringStringTuple` | `:6962-6967` | throw-stub | OUT (fail-loud) |
| `ResultListErr {..}` | `:6968-6976` | throw-stub | OUT (fail-loud) |
| **`ErrorContext`** | `:7000-7005` | `(m, ptr) => _liftErrorContext(_readU32(m, ptr))` | **IN — u32-handle-carrying (irregular)** |
| **`ListOfErrorContext`** | `:7026-7031` | `(m, ptr) => _liftListOfErrorContext(m, ptr)` | **IN — pointer-carrying** |
| Catch-all `_ =>` (Handle/Aggregate/Endpoint) | `:7036-7037` | throw-stub `unhandled prim type (Handle/Aggregate/Endpoint) at fixup-8` | OUT (fail-loud) |

**Summary of in-scope**: **4 pointer-carrying arms** (String, LOHST, ErrorContext, LOEC) + optional bundled sub-factor for **6 Scalar sub-branches**. Total factor-target arm count: **4 (canonical) or 10 (with Scalar bundled)**.

### Ancillary marshal.rs helpers (READ-ONLY — do NOT modify)

Line-verified via `grep -n "function _liftString\|function _liftListOfHandleStringTuple\|function _liftErrorContext\|function _liftListOfErrorContext" src/marshal.rs`:

- `_liftErrorContext(handle)` — `src/marshal.rs:155` (JS_RUNTIME).
- `_liftString(m, ptr)` — `src/marshal.rs:383` (JS_RUNTIME).
- `_liftListOfHandleStringTuple(m, ptr, handleFirst, handleBorrow, handleScopeIdx)` — `src/marshal.rs:482` (JS_RUNTIME).
- `_liftListOfErrorContext(m, ptr)` — `src/marshal.rs:1318` (JS_P3_WAITABLES).

These are the runtime consumers of the arm-body's `deserialize:` field. Byte-identical emit means byte-identical JS calls into these helpers — no runtime perturbation.

### Const boundaries (per `[[snapshot-delta-projection-flaw]]` sub-lesson #1 discipline)

Grep-verified via `grep -n "pub const JS_" src/marshal.rs`:

- `JS_RUNTIME`: `src/marshal.rs:7-664` — hosts `_liftString`, `_liftErrorContext`, `_liftListOfHandleStringTuple`.
- `JS_SUSPENSION_REGISTRY`: `:665-757`.
- `JS_ASYNCIFY_DRIVER`: `:758-1016`.
- `JS_PREFERRED_BLOB_PICKER`: `:1017-1059`.
- `JS_P3_WAITABLES`: `:1060-1348` — hosts `_liftListOfErrorContext`.
- `JS_P3_SCHEDULER`: `:1349-end`.

**Key observation**: this arc's target is `src/emit/transpile.rs` — a Rust source file, NOT any `pub const` string. The refactor never mutates a JS_* const string. Per `[[snapshot-delta-projection-flaw]]` sub-lesson #1, **reach into `.mjs` fixtures is ZERO** because no const is modified. See §8 for the formal projection.

### Layer-1 witness insertion anchor

- `fn p3_c8_runtime_fixup_11_predecessor_arcs_hold()` — `src/emit/mod.rs:5208` (fixup-11 tail, per fixup-12 §3). This arc's Layer-1 witness family (§7) inserts immediately AFTER the fixup-11 witness block. (Fixup-12 landed NO witnesses — no `p3_c8_runtime_fixup_12_*` block exists — so the insertion anchor is stable.)

## §4. Current-state analysis — side-by-side of the 4 pointer-carrying arms

Verbatim text of the 4 IN-scope arms at baseline `cea326b`, with the invariant vs arm-specific portions highlighted:

### String (`src/emit/transpile.rs:6920-6925`)

```rust
WitPrimType::String => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                            _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                        serialize: () => {}, \
                        deserialize: (m, ptr) => _liftString(m, ptr), \
                        size: 8, align: 4 }".to_string(),
```

### ListOfHandleStringTuple (`src/emit/transpile.rs:6950-6961`)

```rust
WitPrimType::ListOfHandleStringTuple {
    handle_first,
    handle_borrow,
    handle_resource_scope_idx,
} => format!(
    "{{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc, srcScopeIdx, dstScopeIdx) => \
            _copyListOfHandleStringTuple(srcMem, srcOff, dstMem, dstOff, dstRealloc, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}, srcScopeIdx, dstScopeIdx), \
        serialize: () => {{}}, \
        deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr, {handle_first}, {handle_borrow}, {handle_resource_scope_idx}), \
        size: 8, align: 4 }}"
),
```

### ErrorContext (`src/emit/transpile.rs:7000-7005`)

```rust
WitPrimType::ErrorContext => "{ copy: (m, src, dst) => _writeU32(m, dst, _readU32(m, src)), \
                                copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                    _bridgeErrorContext(srcMem, srcOff, dstMem, dstOff), \
                                serialize: () => {}, \
                                deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr)), \
                                size: 4, align: 4 }".to_string(),
```

### ListOfErrorContext (`src/emit/transpile.rs:7026-7031`)

```rust
WitPrimType::ListOfErrorContext => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                                      copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                          _copyListOfErrorContext(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                                      serialize: () => {}, \
                                      deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr), \
                                      size: 8, align: 4 }".to_string(),
```

### Invariant vs variation

**Invariant across all 4 arms** (the outer object skeleton):

```
{ copy: <copy-expr>, copyCross: (<copyCross-sig>) => <copyCross-body>, \
  serialize: () => {}, deserialize: (m, ptr) => <lift-expr>, size: <size>, align: <align> }
```

**Per-arm variations**:

| Property | String | LOHST | ErrorContext | LOEC |
|---|---|---|---|---|
| `copy` expr | `_copyBytes(m, src, m, dst, 8)` | `_copyBytes(m, src, m, dst, 8)` | `_writeU32(m, dst, _readU32(m, src))` (irregular — 4-byte) | `_copyBytes(m, src, m, dst, 8)` |
| `copyCross` sig | 6 params | 8 params (adds `srcScopeIdx, dstScopeIdx`) | 6 params | 6 params |
| `copyCross` body | `_copyString(...)` | `_copyListOfHandleStringTuple(..., handle_first, handle_borrow, handle_resource_scope_idx, srcScopeIdx, dstScopeIdx)` | `_bridgeErrorContext(srcMem, srcOff, dstMem, dstOff)` | `_copyListOfErrorContext(...)` |
| `deserialize` body | `_liftString(m, ptr)` | `_liftListOfHandleStringTuple(m, ptr, handle_first, handle_borrow, handle_resource_scope_idx)` | `_liftErrorContext(_readU32(m, ptr))` | `_liftListOfErrorContext(m, ptr)` |
| `size / align` | 8 / 4 | 8 / 4 | 4 / 4 | 8 / 4 |

**Observations for factor design**:

1. **Three arms (String, LOHST, LOEC) share `_copyBytes(m, src, m, dst, 8)` + `size: 8, align: 4`** — pointer-carrying-header shape. ErrorContext is irregular (4-byte handle direct copy).
2. **`copyCross` body is arm-specific** — no way to factor without inversion of control (passing the helper name + arg tuple in). The signature also varies (6 vs 8 params — LOHST needs the scope-index passthrough).
3. **`deserialize` body is arm-specific** — the JS text `(m, ptr) => _liftXxx(m, ptr[, extra_args])` differs by helper name and arg tuple.
4. **`serialize: () => {}` is byte-identical across all 4 arms.**

**Consequence**: the "outer skeleton" is 4-5 chars of leading `{ ` + trailing ` }`, which is not itself a meaningful factor. The MEANINGFUL factor is the **caller-supplied expression tuple** `(copy_expr, copyCross_sig_and_body, deserialize_expr, size, align)` assembled into the shared skeleton. That's Option A (`fn build_pointer_arm(...)`) — see §5.1.

## §5. Consolidation design

Three approaches surveyed. **Option A (Rust-side helper returning a String)** is recommended. Options B (declarative macro) and C (table-driven) rejected for reasons enumerated below.

### §5.1. Option A — Rust helper `fn build_pointer_arm(...) -> String` — RECOMMENDED

**Signature (design default; Implement may refine)**:

```rust
/// Phase C C8-consolidate-deserialize-arm — shared arm-body builder for
/// pointer-carrying deserialize arms of `element_descriptor_pair_for_prim`.
/// The 4 fixup-9/10 active arms (String, LOHST, ErrorContext, LOEC) share
/// the copy/copyCross/serialize/deserialize/size/align object-literal
/// skeleton; this helper composes it from caller-supplied per-arm parts.
/// Byte-identity of the emitted JS is the acceptance test (§7 witnesses).
/// See design docs/design-async-phase-c8-consolidate-deserialize-arm.md §5.
fn build_pointer_arm(
    copy_expr: &str,        // e.g. "_copyBytes(m, src, m, dst, 8)"
    copy_cross_sig: &str,   // e.g. "srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc"
    copy_cross_body: &str,  // e.g. "_copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc)"
    deserialize_expr: &str, // e.g. "_liftString(m, ptr)"
    size: u32,
    align: u32,
) -> String {
    format!(
        "{{ copy: (m, src, dst) => {copy_expr}, \
            copyCross: ({copy_cross_sig}) => \
                {copy_cross_body}, \
            serialize: () => {{}}, \
            deserialize: (m, ptr) => {deserialize_expr}, \
            size: {size}, align: {align} }}"
    )
}
```

**Callsite transformation** (String arm example):

```rust
// BEFORE:
WitPrimType::String => "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                        copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                            _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                        serialize: () => {}, \
                        deserialize: (m, ptr) => _liftString(m, ptr), \
                        size: 8, align: 4 }".to_string(),

// AFTER:
WitPrimType::String => build_pointer_arm(
    "_copyBytes(m, src, m, dst, 8)",
    "srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc",
    "_copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc)",
    "_liftString(m, ptr)",
    8, 4,
),
```

**Byte-identity proof**: The `format!` template produces character-for-character identical output when the caller passes the extracted substrings. Whitespace inside the template EXACTLY mirrors the current arm's `"{ copy: ..., \\\n                        copyCross: ..., \\\n"` continuation shape (a single-line JS object with `\` continuation splices). Implement MUST verify byte-identity via a scoped `assert_eq!` in the Layer-1 witness suite (§7 witness 1) that constructs both pre- and post-refactor arm outputs and compares them character-for-character before commit.

**Trade-offs**:

- ✅ Simple. No new Rust concepts (macros, iterators, static tables) — just a `fn`.
- ✅ Preserves per-arm control flow (caller chooses when to call, what to pass) — no inversion of control.
- ✅ Byte-identical emit provable by inspection of one `format!` template.
- ✅ Layer-1 witnesses (`include_str!("transpile.rs")` grep) still find the exact JS literals (they now live in per-arm caller argument strings that appear verbatim in transpile.rs source — see §7 Q4 analysis).
- ⚠ The `copy_expr` / `copy_cross_body` / `deserialize_expr` strings are still per-arm — 4 arms × ~4 strings each = 16 verbatim string args at call sites. Not a huge reduction in raw character count; the win is **skeleton concentration** (one place emits `copyCross:`, `serialize: () => {}`, `size:`, `align:` names).
- ⚠ The ErrorContext arm's `copy` expr is irregular (`_writeU32(m, dst, _readU32(m, src))` instead of `_copyBytes(...)`). The helper accepts it verbatim — no special-case branch needed.

**Optional bundled sub-factor** (`build_scalar_arm(kind)`, Q4 recommends YES-bundled): a second helper for the 6 Scalar sub-branches. Sub-signature:

```rust
fn build_scalar_arm(read_op: &str, write_op: &str) -> String {
    format!(
        "{{ copy: (m, src, dst) => {write_op}(m, dst, {read_op}(m, src)), \
            serialize: (m, val, dst) => {write_op}(m, dst, val), \
            deserialize: (m, ptr) => {read_op}(m, ptr) }}"
    )
}
```

Six calls: `build_scalar_arm("_readU8", "_writeU8")`, etc.

### §5.2. Option B — Rust declarative macro `deserialize_arm!(...)` — REJECTED

Would look like:

```rust
macro_rules! pointer_arm {
    ($copy:expr, $cross_sig:expr, $cross_body:expr, $deser:expr, $size:expr, $align:expr) => {
        format!("{{ copy: (m, src, dst) => {}, copyCross: ({}) => {}, serialize: () => {{}}, deserialize: (m, ptr) => {}, size: {}, align: {} }}", $copy, $cross_sig, $cross_body, $deser, $size, $align)
    };
}
```

**Rejected because**:
- The macro form adds meta-language complexity without expressive gain over the plain `fn` — every arm invocation has the same 6 argument slots either way.
- Macros are harder for future contributors to grep (`grep pointer_arm` finds both definition and callers, but `grep 'macro_rules' src/emit/transpile.rs` currently returns 0; introducing the first macro in transpile.rs raises the file's mental-model overhead).
- Argument-position transposition risk (e.g. swapping `$cross_sig` and `$cross_body`) is silent at the macro-expansion boundary; the `fn` form makes it a type/borrow error only if arg-names are mnemonic (still stringly-typed, but the compiler at least surfaces `expected 6 args, got 5`).

### §5.3. Option C — Table-driven `static ARM_TABLE: &[(WitPrimType, Copy, CopyCross, Deser, u32, u32)]` — REJECTED

Would look like:

```rust
static POINTER_ARMS: &[(WitPrimType, &str, &str, &str, &str, u32, u32)] = &[
    (WitPrimType::String, "_copyBytes(m, src, m, dst, 8)", "srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc", "_copyString(...)", "_liftString(m, ptr)", 8, 4),
    // ... 3 more entries
];
```

**Rejected because**:
- `WitPrimType::ListOfHandleStringTuple { handle_first, handle_borrow, handle_resource_scope_idx }` is a struct-variant with runtime-computed fields; it cannot appear as a `static` key without a match discriminant.
- Table lookup at call site still requires a `match prim { .. }` outer branch to route each variant to its row — the outer `match` is unchanged, so the table saves nothing.
- The table form buries the per-arm strings behind an index, hurting grep-navigability of transpile.rs.

### §5.4. Recommended plan

Land **Option A** as the primary factor. Bundle the Scalar sub-factor (`build_scalar_arm`) atomically in the same arc (Q4 default YES-bundled — see §9). Do NOT touch the throw-stub arms (Q3 default NO), the RecordPod dynamic-synthesis branches (Q4 OUT), or `serialize:` (Q5 default NO — see §9).

## §6. Touch points

### Touch-point A — Add helper(s) to `src/emit/transpile.rs`

- **A.1**: Insert `fn build_pointer_arm(...)` above `fn element_descriptor_pair_for_prim` (i.e. new function starts ≤ `:6798` — actual insertion line resolved at implement time; conventional Rust practice is helper-above-caller).
- **A.2 (bundled)**: Insert `fn build_scalar_arm(...)` adjacent to A.1.

**Line delta estimate**: +18 to +25 lines for the two helper functions inclusive of doc comments.

### Touch-point B — Rewrite the 4 pointer-carrying arms in `element_descriptor_pair_for_prim`

- **B.1** — `WitPrimType::String` at `:6920-6925`. Current: 6 lines (5 raw + `.to_string()`). Post-refactor: 5-8 lines (calling `build_pointer_arm(...)`). Net: **~0 to +2 lines**.
- **B.2** — `WitPrimType::ListOfHandleStringTuple { .. }` at `:6950-6961`. Current: 12 lines. Post-refactor: 9-12 lines. Net: **~0 to −3 lines**.
- **B.3** — `WitPrimType::ErrorContext` at `:7000-7005`. Current: 6 lines. Post-refactor: 5-8 lines. Net: **~0 to +2 lines**.
- **B.4** — `WitPrimType::ListOfErrorContext` at `:7026-7031`. Current: 6 lines. Post-refactor: 5-8 lines. Net: **~0 to +2 lines**.

**Sub-total B**: −6 to +6 lines. The refactor is not primarily an LoC-reduction; it's a skeleton-concentration.

### Touch-point C — Rewrite the 6 Scalar sub-branches (bundled Q4)

- **C.1..C.6** — `Scalar` branches at `:6801-6824`. Current: 24 lines (6 arms × ~4 lines each). Post-refactor: 6 lines (each `build_scalar_arm("_readU8", "_writeU8")` single-line). Net: **~−18 lines**.

### Touch-point D — Layer-1 witnesses

- **D.1** NEW `p3_c8_consolidate_deserialize_arm_helper_present` — 6-8 lines.
- **D.2** NEW `p3_c8_consolidate_deserialize_arm_output_byte_identical_for_pointer_arms` — 25-40 lines (constructs pre- and post-refactor expected strings for each of 4 arms, `assert_eq!` on both).
- **D.3** NEW `p3_c8_consolidate_deserialize_arm_output_byte_identical_for_scalar_arms` (bundled Q4) — 20-30 lines.
- **D.4** NEW `p3_c8_consolidate_deserialize_arm_predecessor_arcs_hold` — extends the fixup-11 predecessor-arcs-hold chain. 40-60 lines (mirrors `p3_c8_runtime_fixup_11_predecessor_arcs_hold` structurally; adds this-arc-specific sentinels).

**Sub-total D**: +90 to +140 lines in `src/emit/mod.rs` (Layer-1 tests only; NOT counted against transpile.rs LoC bound).

### Net LoC delta

- `src/emit/transpile.rs`: ≈ **+18 (A) + (−6 to +6) (B) + (−18 if bundled) (C) = −6 to +6 net (without Scalar bundle) or −24 to −12 net (with Scalar bundle).** 
- `src/emit/mod.rs`: **+90 to +140** (Layer-1 tests only, monotone-non-decreasing witness surface).

### Invariant after the refactor

Every IN-scope arm's `WitPrimType::X => …` arm becomes a **single-expression** call to `build_pointer_arm(...)` (or `build_scalar_arm(...)` for the Scalar branches). The raw `format!` / string literals for the outer skeleton exist in EXACTLY ONE PLACE (the helper body).

## §7. Test plan — Layer-1 witnesses (zero-snapshot-delta strategy)

Zero snapshot delta is a Fence invariant — the acceptance test is `cargo test --test snapshots` green WITHOUT `BLESS=1`. This section enumerates the Layer-1 witnesses that make the zero-delta acceptance provable BEFORE the snapshot suite runs.

### Witness 1 — `p3_c8_consolidate_deserialize_arm_helper_present`

Purpose: pin the new helper's function symbol. Refutes: helper accidentally deleted / renamed / moved to a different file.

```rust
#[test]
fn p3_c8_consolidate_deserialize_arm_helper_present() {
    let src = include_str!("transpile.rs");
    assert!(
        src.contains("fn build_pointer_arm("),
        "C8-consolidate-deserialize-arm regressed: `fn build_pointer_arm(...)` helper missing from transpile.rs"
    );
    // Bundled scalar sub-factor (Q4 default YES-bundled):
    assert!(
        src.contains("fn build_scalar_arm("),
        "C8-consolidate-deserialize-arm regressed: `fn build_scalar_arm(...)` sub-helper missing"
    );
}
```

### Witness 2 — `p3_c8_consolidate_deserialize_arm_output_byte_identical_for_pointer_arms`

Purpose: prove the emitted JS is character-for-character identical to the pre-refactor form. This is the ZERO-SNAPSHOT-DELTA acceptance witness.

```rust
#[test]
fn p3_c8_consolidate_deserialize_arm_output_byte_identical_for_pointer_arms() {
    use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};

    // Frozen pre-refactor expected string for the String arm.
    // Copied verbatim from src/emit/transpile.rs:6920-6925 at baseline `cea326b`.
    let expected_string = "{ copy: (m, src, dst) => _copyBytes(m, src, m, dst, 8), \
                            copyCross: (srcMem, srcOff, dstMem, dstOff, srcRealloc, dstRealloc) => \
                                _copyString(srcMem, srcOff, dstMem, dstOff, dstRealloc), \
                            serialize: () => {}, \
                            deserialize: (m, ptr) => _liftString(m, ptr), \
                            size: 8, align: 4 }";
    assert_eq!(
        element_descriptor_pair_for_prim(&WitPrimType::String),
        expected_string,
        "C8-consolidate-deserialize-arm regressed: String arm output drifted from frozen baseline"
    );

    // Repeat for LOHST (with baked handle_first=true, handle_borrow=false, handle_resource_scope_idx=0
    // to match fixup-9's fixture-49 shape). Repeat for ErrorContext. Repeat for LOEC.
    // ... 3 more expected-frozen-string assertions.
}
```

**IMPORTANT — whitespace fidelity**: Rust's `\` line-continuation inside a string literal preserves EVERY leading whitespace of the next line. The pre-refactor form uses ~24 spaces of continuation indent (matches the `\    ` at column 25 of the source file's arm indent). The Implement agent MUST replicate this whitespace in the helper's `format!` template character-for-character, or Witness 2 will fail. Suggestion: paste the pre-refactor arm bodies as the "expected" strings first, run Witness 2 against the pre-refactor code as a smoke test, THEN begin the refactor. This locks the expected strings against baseline before the Rust structure changes.

### Witness 3 (bundled Q4) — `p3_c8_consolidate_deserialize_arm_output_byte_identical_for_scalar_arms`

Symmetric to Witness 2 but for the 6 Scalar sub-branches.

### Witness 4 — `p3_c8_consolidate_deserialize_arm_predecessor_arcs_hold`

Extends the fixup-11 predecessor-arcs-hold chain. Re-asserts every fixup-{1..11} + dual-table + fixup-12 (none — fixup-12 landed no witnesses) sentinel + adds this-arc probes:

```rust
#[test]
fn p3_c8_consolidate_deserialize_arm_predecessor_arcs_hold() {
    // ... verbatim replay of p3_c8_runtime_fixup_11_predecessor_arcs_hold body ...
    // Plus this-arc probes:
    let src = include_str!("transpile.rs");
    assert!(src.contains("fn build_pointer_arm("));
    // The critical zero-drift assertion — the exact JS-emit substrings the
    // fixup-9/10 witnesses grep for MUST still appear in transpile.rs source
    // (they now live as caller arguments to build_pointer_arm, still verbatim
    // in the file).
    assert!(src.contains("_liftString(m, ptr)"));
    assert!(src.contains("_liftListOfHandleStringTuple(m, ptr,"));
    assert!(src.contains("_liftErrorContext(_readU32(m, ptr))"));
    assert!(src.contains("_liftListOfErrorContext(m, ptr)"));
}
```

### Pre-existing witnesses that MUST continue to pass unchanged

These witnesses currently `include_str!("transpile.rs")` and grep for EXACT substrings. Post-refactor, these strings MUST still appear as literal text in transpile.rs source (they now live as caller arguments to `build_pointer_arm`, still verbatim):

| Witness | `src/emit/mod.rs` line | Sentinel grepped | Post-refactor preservation |
|---|---|---|---|
| `p3_c8_runtime_fixup_8_elem_desc_emits_deserialize` | :4466 | `deserialize: (m, ptr) => _readU32(m, ptr)` | Lives in `build_scalar_arm` helper body's `format!` template (`{read_op}(m, ptr)` doesn't textually match — SEE RISK G1 below) |
| `p3_c8_runtime_fixup_8_elem_desc_emits_deserialize` | :4471 | `src.matches("deserialize:").count() >= 12` | Post-refactor: `deserialize:` occurrences may drop from 21 to 1 (only inside the helper template) — SEE RISK G2 below |
| `p3_c8_runtime_fixup_9_elem_desc_string_deserialize_replaces_stub` | :4644 | `deserialize: (m, ptr) => _liftString(m, ptr)` | Preserved: helper caller arg `"_liftString(m, ptr)"` combined with the `format!` template `deserialize: (m, ptr) => {deserialize_expr}` — the raw literal `deserialize: (m, ptr) => _liftString(m, ptr)` DOES NOT APPEAR in source unless verified by Witness 5 (see below) |
| `p3_c8_runtime_fixup_9_elem_desc_lohst_deserialize_replaces_stub` | :4663 | `deserialize: (m, ptr) => _liftListOfHandleStringTuple(m, ptr,` | Same concern as fixup-9 String witness |
| `p3_c8_runtime_fixup_10_elem_desc_error_context_deserialize_replaces_stub` | :4854 | `deserialize: (m, ptr) => _liftErrorContext(_readU32(m, ptr))` | Same concern |
| `p3_c8_runtime_fixup_10_elem_desc_loec_deserialize_replaces_stub` | :4872 | `deserialize: (m, ptr) => _liftListOfErrorContext(m, ptr)` | Same concern |

### Witness 5 (MANDATORY per Q4 default) — force the exact fixup-9/10 sentinel substrings to appear as source-text in transpile.rs

The fixup-9 / fixup-10 witnesses grep for the FULL prefixed literal `"deserialize: (m, ptr) => _liftString(m, ptr)"`. Post-refactor, the raw literal DOES NOT APPEAR verbatim in source — instead, the helper template contains `"deserialize: (m, ptr) => {deserialize_expr}"` and the caller passes `"_liftString(m, ptr)"`. The two pieces exist separately but their concatenation is only observable at runtime.

**Mitigation** (design default): the Implement agent MUST add a `#[cfg(test)] const _PROSE_FOR_WITNESS_PRESERVATION: &str = "..."` block in `src/emit/transpile.rs` immediately below the helpers OR (preferred) rewrite the pre-existing fixup-9/10 witnesses to check the FUNCTION OUTPUT (via `element_descriptor_pair_for_prim(&WitPrimType::String).contains(...)`) rather than raw source text. See §10 Risk G1 for detail.

**Recommended sub-approach** (from §10 G1): rewrite the four pre-existing fixup-9/10 witnesses to test the FUNCTION OUTPUT rather than source text. This is a small correctness improvement (source-text greps are proxy for output-content; testing output directly is more precise) AND unblocks the consolidation cleanly. The rewrite must land in the SAME commit as the helper introduction so no intermediate state fails Layer-1.

### Post-implement verification

```
cargo test --lib -- p3_c8_consolidate_deserialize_arm     # new witnesses green
cargo test --lib -- p3_c8_runtime_fixup                    # all predecessor witnesses green (either via output-test rewrite OR prose-preservation const)
cargo test --lib                                            # full Layer-1 green
cargo test --test snapshots                                 # ZERO snapshot delta (no BLESS=1)
cargo test --test roundtrip                                 # 6 tests green (unchanged from fixup-11 baseline)
cargo test                                                  # all layers green
```

The `cargo test --test snapshots` PASS without `BLESS=1` is the **primary acceptance test**. Fixup-9/10 witness rewrites (per Witness 5 default) is the secondary acceptance criterion — either PATH keeps the assertion count green.

## §8. Snapshot-delta projection (per `[[snapshot-delta-projection-flaw]]` — 5 sub-lessons applied)

**Per the memory's 5 sub-lessons**:

1. **Identify the const boundary of the insertion point BEFORE projecting reach.** The insertion point is `src/emit/transpile.rs` — a Rust source file, NOT any `pub const JS_*` string. Const boundaries verified at baseline `cea326b` (identical to fixup-12 §9): `JS_RUNTIME:7-664` (JS_RUNTIME-embedding reach = 52 files), `JS_P3_WAITABLES:1060-1348` (reach = 19 files). Neither const is modified. **Reach into `.mjs` fixtures = 0 files.**

2. **Count fixtures per const.** Recorded for future reference:
   - `JS_RUNTIME`: 52 files (`rg -l 'function _translateHandle' tests/expected -g '*.mjs' | wc -l`).
   - `JS_P3_WAITABLES`: 19 files (`rg -l '_liftListOfErrorContext' tests/expected -g '*.mjs' | wc -l`).
   - Both figures preserved from fixup-12 for reproducibility; MUST re-grep at implement time.

3. **Estimate per-file line delta.** N/A — zero files affected. Fence CATDS-DELTA-1 (§12): `git diff main..HEAD -- tests/expected/ --stat | tail -1` shows `0 files changed`.

4. **State BOTH numbers with confidence.** **File count: 0 files, HIGH confidence.** **Line delta: 0 lines, HIGH confidence.** Rationale: the refactor mutates ONLY Rust source that composes JS strings; the byte-identity Witness 2 (§7) proves the composition produces character-for-character identical output; therefore no downstream emitter can output a different byte to any `.mjs` fixture.

5. **Bounded contingency budget for cascade-shakeout WAT-regen (sub-lesson #5, added by fixup-11 post-mortem).** N/A — no WAT is touched. No `.wasm` blob regenerates. Fence CATDS-DELTA-2 (§12): `git diff main..HEAD -- tests/fixtures/ | wc -l` == 0.

**Notes on this being the second zero-delta arc in a row** (fixup-12 was the first; this is the second):

- Fixup-12 was zero-delta because it landed NO source changes (docs-only triage arc).
- This arc is zero-delta because it MUTATES source but the mutation is provably byte-identical at the emit boundary.
- These are DIFFERENT flavors of zero-delta and stress the projection-floor for different reasons. Fixup-12 tests: "does projection method correctly handle a docs-only arc?" (trivially — no source diff at all). This arc tests: "does projection method correctly handle a pure-refactor arc that DOES mutate source but the emit is provably invariant?" — the answer must come from BYTE-IDENTITY WITNESSES (§7 Witness 2), not from grep-based sentinel projection. If Witness 2 passes and `cargo test --test snapshots` passes without `BLESS=1`, both projections are validated in-arc.

**Cite in commit body**: `[[snapshot-delta-projection-flaw]]` sub-lessons #1 + #4 (const-boundary awareness + BOTH-numbers-with-confidence discipline). Log the actual snapshot delta (expected: exactly 0/0) in the implement merge-commit body to complete the feedback loop per sub-lesson #5.

## §9. Open questions (4-7 Qs with recommended defaults)

**Q1 — Which consolidation approach: A (Rust helper `fn`) / B (Rust macro) / C (table-driven)?**
   - **DEFAULT: A (Rust helper `fn build_pointer_arm(...)`).**
   - Rationale: simple, byte-identity provable by inspection, no meta-language overhead. B rejected per §5.2 (macro adds cognitive load, no expressive gain); C rejected per §5.3 (struct variants + outer match make table redundant).

**Q2 — What to name the helper(s)?**
   - **DEFAULT: `fn build_pointer_arm(copy_expr, copy_cross_sig, copy_cross_body, deserialize_expr, size, align)` + (bundled Q4) `fn build_scalar_arm(read_op, write_op)`.**
   - Rationale: "pointer_arm" captures the shared invariant across the 4 pointer-carrying arms (they all have `copyCross` because they carry pointers); "scalar_arm" captures the sub-branch shape. Both names are single-purpose (mirrors the `build_pointer_arm` / `build_scalar_arm` naming used in the invoke-reading and make-subtask precedents — Option C thin-adapter pattern).
   - Alternative name considered: `build_deserialize_arm` (per the fixup-9/10 Q6 naming). Rejected because the helper builds the WHOLE arm object (copy/copyCross/serialize/deserialize/size/align), not just the deserialize field.

**Q3 — Include throw-stub arms in the factory (would they collapse too)?**
   - **DEFAULT: NO. Throw-stub arms stay verbatim.**
   - Rationale: each throw-stub carries its own unique sentinel string (`"unhandled ListOfString at fixup-8"`, `"unhandled Variant (size=..., align=...) at fixup-8"`, etc.) that IS the arm's identity for fail-loud debug. Factoring would either (a) delete the per-arm identity (folding all sentinels into a single `"unhandled arm"` string — fails C6b's fail-loud discipline) or (b) require passing the identity as an argument (defeating the deduplication motivation).
   - Additional consideration: fixup-12 §2 grep-verified all 11 throw-stub sentinels are dead code at baseline (zero fixture presence). A factor that eliminated these strings from source would break the archaeology trail future scouts rely on.

**Q4 — Layer-1 witness scope — assert emit-side identity or just assert helper is called?**
   - **DEFAULT: BOTH. Land Witness 1 (helper-present) + Witness 2 (byte-identity output for 4 pointer arms) + Witness 3 (byte-identity output for 6 Scalar arms, IF bundled). Additionally REWRITE the 4 pre-existing fixup-9/10 witnesses to test function output rather than source text (per §7 Risk G1 mitigation).**
   - Sub-question Q4.1: Bundle the Scalar sub-factor into this arc?
     - **DEFAULT: YES-bundled.** Rationale: Scalar sub-factor is a small, self-contained companion refactor (6 arms → 6 single-line calls, ~−18 LoC). Bundling doubles the test surface (6 Scalar Witness-3 assertions on top of 4 pointer Witness-2 assertions) but the cost is bounded. Un-bundling leaves the Scalar sub-branches as visual dead-weight when the pointer arms are already collapsed — the file's reading-flow would fragment.
     - Alternative: DEFER Scalar to a follow-up. Refuted because Q1's chosen shape (`fn build_pointer_arm`) is orthogonal to `fn build_scalar_arm` — they don't share code. No coupling cost from bundling.

**Q5 — Unify with `element_descriptor_pair_for_prim`'s `serialize` half too, or just `deserialize`?**
   - **DEFAULT: NO. Do NOT touch the `serialize:` field's shape.**
   - Rationale: `serialize:` for pointer-carrying arms is uniformly `() => {}` (no-op — the JS-value-to-memory bridge for pointer payloads uses the `_bridgeEndpoint` pump instead). It's already 6-chars per occurrence — factoring cannot reduce further. For Scalar arms, `serialize:` is `(m, val, dst) => {write_op}(m, dst, val)` — which is already parameterized on `{write_op}` within `build_scalar_arm`.
   - Sub-question Q5.1: does the RecordPod arm's `serialize: (m, val, dst) => _copyBytes(m, val, m, dst, {size})` fit the pointer-arm factor? NO — RecordPod's serialize is NOT `() => {}`; it's an active `_copyBytes` (because RecordPod is in-memory, not pointer-carrying). Adding a variant "with-serialize" to `build_pointer_arm` would compromise the shape. Deferred.

**Q6 — How to handle arms where `deserialize` is inline JS vs a helper call (fixup-10 Q1 chose inline for ErrorContext; helper for ListOfErrorContext)?**
   - **DEFAULT: pass the deserialize expression as a string argument.** Both patterns fit: caller passes `"_liftString(m, ptr)"` for helper-call arms, `"_liftErrorContext(_readU32(m, ptr))"` for inline-expression arms. Byte-identity is preserved either way.
   - No branch inside the helper needed — the `format!` template just interpolates whatever text the caller passes into `deserialize: (m, ptr) => {deserialize_expr}`.

**Q7 — Catch-all `_ =>` arm interaction — leave untouched?**
   - **DEFAULT: YES, leave the final `_ =>` catch-all at `:7036-7037` untouched.**
   - Rationale: the catch-all emits `"{ copy: () => {}, serialize: () => {}, deserialize: (m, ptr) => { throw new Error(...) } }"` — no size, no align, no copyCross, no meaningful copy. Its shape is unlike the pointer-arm shape (Handle / Aggregate / Endpoint arms all fall here). Factoring would require a fourth helper (`build_stub_arm`) whose only user is this one catch-all — negative refactor ROI. Preserve verbatim.

## §10. Risk table

### G-series (WL-B / lint interaction / witness-source-text interaction)

- **G1 — CRITICAL (mitigation MANDATORY per Q4 default)**: The four fixup-9 / fixup-10 pre-existing Layer-1 witnesses at `src/emit/mod.rs:4644, 4663, 4854, 4872` grep for EXACT substrings like `"deserialize: (m, ptr) => _liftString(m, ptr)"` via `include_str!("transpile.rs")`. Post-Option-A refactor, the raw literal `"deserialize: (m, ptr) => _liftString(m, ptr)"` DOES NOT APPEAR verbatim in transpile.rs — the helper template contains `"deserialize: (m, ptr) => {deserialize_expr}"` and the caller passes `"_liftString(m, ptr)"`. The two pieces exist separately. **Mitigation (MANDATORY, land in the same commit as the helper)**: rewrite each of the 4 witnesses from source-text grep to FUNCTION-OUTPUT test:

  ```rust
  // BEFORE (fixup-9 Test 1):
  let src = include_str!("transpile.rs");
  assert!(src.contains("deserialize: (m, ptr) => _liftString(m, ptr)"), ...);

  // AFTER (rewritten to test output):
  use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
  let arm = element_descriptor_pair_for_prim(&WitPrimType::String);
  assert!(arm.contains("deserialize: (m, ptr) => _liftString(m, ptr)"), ...);
  ```

  This is a small correctness improvement (output tests are more precise than source-text proxies) AND unblocks the consolidation. Coverage identical.

- **G2 — CRITICAL (mitigation SAME as G1)**: The fixup-8 witness at `src/emit/mod.rs:4471` asserts `src.matches("deserialize:").count() >= 12`. Post-Option-A refactor, the raw literal `deserialize:` appears in source only ONCE per helper (2 total: `build_pointer_arm` + `build_scalar_arm`). The current baseline count is **21 occurrences** (`grep -c "deserialize:" src/emit/transpile.rs`); post-refactor projection is **~2-3 occurrences** — below the `>= 12` threshold. **Mitigation (MANDATORY, land in the same commit)**: rewrite this witness too, from source-count to output-count:

  ```rust
  // BEFORE (fixup-8 Test 1 count assertion):
  let count = src.matches("deserialize:").count();
  assert!(count >= 12, ...);

  // AFTER: iterate over representative WitPrimType variants and confirm each carries a deserialize field:
  use crate::emit::transpile::{element_descriptor_pair_for_prim, WitPrimType};
  let variants = [
      WitPrimType::Scalar { byte_size: 4, float: false, /* signed: fill in */ },
      WitPrimType::String,
      WitPrimType::ErrorContext,
      WitPrimType::ListOfErrorContext,
      // ... at least 12 variant shapes to hold the count ≥ 12 semantic
  ];
  for prim in &variants {
      let arm = element_descriptor_pair_for_prim(prim);
      assert!(arm.contains("deserialize:"), "arm for {prim:?} missing deserialize field");
  }
  ```

  Confirms the semantic intent ("every material arm carries a deserialize field") without depending on source-text count.

- **G3 — LOW (bounded)**: A future contributor extending the WitPrimType enum with a new pointer-carrying variant may forget to route it through `build_pointer_arm` and instead paste the outer skeleton inline. Mitigation: the byte-identity witnesses (Witness 2 / Witness 3) don't catch this (they only verify the 4 named arms); a follow-up meta-witness `p3_c8_consolidate_deserialize_arm_no_inline_skeleton` could grep for `"copyCross: (srcMem, srcOff"` and assert it appears only inside the helper body. **Recommend deferred** — not this arc's scope; document in §11 as speculative defect #29.

### F-series (fixture parity)

- **F1**: Zero fixtures rebless (§8 sub-lesson #4 — HIGH confidence 0/0).
- **F2**: Sync fixtures byte-identical (they don't embed JS_RUNTIME or JS_P3_WAITABLES; refactor is transpile.rs-local).
- **F3**: JS_RUNTIME + JS_P3_WAITABLES unchanged (no `pub const` mutation).

### B-series (batch-9 fallback-path activation probe applied at design time — per `[[batch-9-scope-drift-latent-defect-cascade]]` sub-lesson)

- **B1**: NO new runtime fallback path is introduced. `element_descriptor_pair_for_prim` emits identical JS text; downstream runtime paths (`_liftFuture`, `_bridgeEndpoint`) consume the same JS values. Batch-9 fallback-activation probe is vacuously satisfied.
- **B2**: N/A — no ambiguity to resolve (no new dispatch surface).
- **B3**: N/A — no aliasing gap to consider (helper is a pure text-composition function; no state, no registration).

### R-series (refactor-specific)

- **R1 — MEDIUM**: whitespace fidelity between the `format!` template and the pre-refactor `\`-continuation raw string literals. Rust `\` line-continuation inside string literals preserves EVERY leading whitespace of the next line — the pre-refactor arms use ~24 spaces of indentation at column 25. The `format!` template MUST replicate the SAME whitespace (including the `\` line-continuations). Mitigation: land Witness 2's frozen expected strings BEFORE the refactor (verify against baseline), then transform the code; Witness 2 catches any whitespace drift immediately.
- **R2 — LOW**: helper argument-order mistakes (passing `deserialize_expr` in the `copy_expr` slot). Byte-identity Witness 2 catches this — the outer test-arm output would differ from the expected frozen string.
- **R3 — LOW**: LOHST's `handle_first / handle_borrow / handle_resource_scope_idx` args must be interpolated INSIDE the caller's argument strings (e.g. `format!("_liftListOfHandleStringTuple(m, ptr, {handle_first}, {handle_borrow}, {handle_resource_scope_idx})")`), NOT passed as separate params to `build_pointer_arm`. The design's helper signature is deliberately string-oriented for this reason. Reviewer should verify at implement time.

## §11. Speculative cascade defects (continuing enumeration from #27)

Fixup-11 stopped at defect #27 (fixture 49-runtime consumer degenerate realloc — cascade-shakeout-fixed at `dbe15c7`). This arc adds:

- **Speculative defect #28 — LOW severity, INFORMATIONAL**: If the Implement agent chooses Option B (macro) or Option C (table) contra the Q1 default, the resulting emit MAY still be byte-identical but the WITNESS surface for `include_str!("transpile.rs")` greps drifts unpredictably (macros expand to different string shapes; tables mask literals behind indexing). Recommend: Implement agent SHOULD land Option A (per Q1 default); if choosing B or C, MUST land a preserving `#[cfg(test)] const _PROSE_FOR_WITNESS_PRESERVATION` block to keep the pre-existing fixup-8/9/10 witnesses green. Q4 default (rewrite pre-existing witnesses to test output rather than source) supersedes this defect if adopted.

- **Speculative defect #29 — LOW severity, DEFERRED**: A future WitPrimType extension (e.g. `WitPrimType::Fixed { .. }`) may accidentally paste the outer skeleton inline instead of routing through `build_pointer_arm`. No Layer-1 witness catches this pattern. Mitigation deferred to a follow-up meta-witness arc (per §10 G3). Not this arc's scope.

- **Speculative defect #30 — LOW severity, INFORMATIONAL**: The scalar catch-all `_ =>` at `:6825-6827` (throw-stub for unsupported byte_size) is not consolidated. If Q4 bundles Scalar into `build_scalar_arm`, the catch-all still needs a separate return path. Implement MAY leave the catch-all as a bare inline expression (out-of-band from `build_scalar_arm`), OR create a companion `build_scalar_stub_arm(byte_size_diagnostic)` for symmetry. **Recommend**: leave catch-all inline (per Q3 throw-stub policy). Not a defect if handled per Q3.

## §12. Acceptance criteria

Implement must demonstrate the following ALL PASS:

1. **`cargo test --lib` green** — Layer-1 pass count == pre-arc baseline + N (where N is the count of new Witnesses 1/2/3/4 from §7; expected N = 4 with Scalar bundle, N = 3 without). Zero regressions in predecessor `p3_c8_runtime_fixup_*` witnesses (either preserved verbatim OR rewritten per Q4 default). Zero regressions in any other `p3_*` witness.

2. **`cargo test --test snapshots` green WITHOUT `BLESS=1`** — zero snapshot delta. This is the PRIMARY zero-snapshot-delta acceptance test.

3. **`cargo test --test roundtrip` green** — 6 tests pass (unchanged from fixup-11 baseline).

4. **`cargo test` overall green** — all layers.

5. **Line count of `element_descriptor_pair_for_prim` measurably reduced** — target: with Scalar bundle, `element_descriptor_pair_for_prim` body shrinks by 18-25 lines net. Without Scalar bundle, shrinks by 5-10 lines net. Fence CATDS-LOC-1 (`grep -c '^    Wit' src/emit/transpile.rs`, or equivalent function-body-line-count via `awk`, records the pre- vs post-arc delta). Bounded: `abs(δ) ≤ 40 AND δ ≤ −5` (matches the `docs/design-async-phase-c8-consolidate-async-task-factories.md` §5 CATF-3 fence pattern).

6. **Fixture / WAT drift = 0** — `git diff main..HEAD -- tests/expected/ tests/fixtures/ | wc -l` == 0 (CATDS-DELTA-1 + CATDS-DELTA-2).

7. **Const drift = 0** — `git diff main..HEAD -- src/marshal.rs | wc -l` == 0 (CATDS-CONST-1). The refactor never touches marshal.rs.

8. **Byte-identity witness (Witness 2) explicitly asserts** — the `assert_eq!` in Witness 2 compares `element_descriptor_pair_for_prim(&WitPrimType::String)` to the frozen expected string character-for-character. This assertion IS the byte-identity acceptance.

9. **Commit hygiene** — conventional commits format; body cites fixup-9 Q6 + fixup-10 Q6 + fixup-12 §15 origins; body cites `[[snapshot-delta-projection-flaw]]` per sub-lesson #5 (log actual delta 0/0).

10. **CATDS-WITNESS-1**: `cargo test --lib -- p3_c8_consolidate_deserialize_arm | rg "test result: ok"` reports 4 passing (Witness 1 + Witness 2 + Witness 3 + Witness 4). Zero Layer-1 tests skipped or ignored.

11. **CATDS-HELPER-1**: `grep -c "fn build_pointer_arm(" src/emit/transpile.rs` == 1 (helper defined exactly once). `grep -c "fn build_scalar_arm(" src/emit/transpile.rs` == 1 (if bundled per Q4).

12. **CATDS-CALLER-1**: `grep -c "build_pointer_arm(" src/emit/transpile.rs` == 5 (1 def + 4 callers). `grep -c "build_scalar_arm(" src/emit/transpile.rs` == 7 (1 def + 6 callers, if bundled).

## §13. Cross-links

- `docs/design-async-phase-c8-runtime-fixup-9.md` §10 Q6 (`:471-479`) — FIRST recommendation to spawn `C8-consolidate-deserialize-arm`.
- `docs/design-async-phase-c8-runtime-fixup-10.md` §10 Q6 (`:511`) — SECOND recommendation to spawn `C8-consolidate-deserialize-arm`.
- `docs/design-async-phase-c8-runtime-fixup-12.md` §15 CANDIDATE A (`:289-305`) — THIRD (STRONGLY RECOMMENDED) endorsement as batch 25.
- `docs/design-async-phase-c8-consolidate-async-task-factories.md` — precedent consolidate arc (JS_P3_SCHEDULER-side factory consolidation via Option C thin-adapter pattern); this arc mirrors its Fence naming rhythm and byte-for-byte-identity acceptance discipline.
- `docs/design-async-phase-c8-runtime-fixup-11.md` — most recent scout arc landing; witness-block insertion anchor (`p3_c8_runtime_fixup_11_predecessor_arcs_hold` at `src/emit/mod.rs:5208`).
- `docs/design-async-phase-c8-runtime-fixup-8.md` — Touch-point A landing that introduced the `deserialize` field; every fixup-N arm-body change since builds on this shape.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/snapshot-delta-projection-flaw.md` — 5-sub-lesson projection method. Applied in §8 (0/0 with const-boundary awareness); sub-lesson #4 (BOTH-numbers-with-confidence) cited in §12 acceptance.
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-9-scope-drift-latent-defect-cascade.md` — fallback-path activation probe rule. Vacuously honored in §10 B1 (no new runtime fallback path introduced).
- `~/.claude/projects/-Users-zacharywhitley-git-wit-js-bindgen/memory/batch-7-design-oversights.md` — elemDesc field enumeration guard-rail. Vacuously honored (no new field added; every arm's output is byte-identical, so field-count invariant holds by construction).

---

**Doc summary**: this is a pure-refactor arc factoring the shared arm-body construction of `element_descriptor_pair_for_prim` into `fn build_pointer_arm(...)` (Option A, §5.1) and optionally `fn build_scalar_arm(...)` (bundled per Q4 default). The four fixup-9/10 pointer-carrying arms + six Scalar sub-branches become one-line calls. Byte-identity of the emit is a Fence-level invariant, enforced by Witness 2 (frozen expected strings) + `cargo test --test snapshots` without `BLESS=1`. Zero fixture reblesses, zero JS runtime touch, zero downstream reach. The critical mitigation (per §10 G1/G2) is rewriting the 4-6 pre-existing fixup-8/9/10 witnesses from source-text grep to function-output test — this MUST land in the same commit as the helper introduction to keep Layer-1 green through the transition. This is the SECOND zero-delta arc in a row (fixup-12 was the first, docs-only; this is pure-refactor with byte-identical emit), stressing the snapshot-delta projection method's floor accuracy in a complementary flavor to fixup-12.
