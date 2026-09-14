# Phase C — CoreType/Gc canon-option consumer scope scout (batch 49)

Small bounded **scope-only** scout arc — no code, no test, no fixture,
no snapshot delta. This memo bounds a follow-up implement arc if (and
only if) the trigger fires.

## §1 Goal

Determine what downstream lane, if any, would need to consume
`CanonicalOption::CoreType(u32)` or `CanonicalOption::Gc` if the
currently no-op arm at `src/emit/transpile.rs:3389` (comment
`:3385-3388`; `TODO(C3+)` clause on `:3387`) became live — so that
follow-up 4a (`docs/session-close-out-batches-20-40.md` §8.3) does
not drift into forgotten territory. Origin: batch 39 `docs/design-
async-phase-c-todo-c3-obsolescence.md` §4 (STILL OPEN, deferred to a
scope scout). Delivery-shape prompt from §8.3: "either (a) delete
the TODO if `Gc` is confirmed never-to-be-emitted, or (b) implement
the consumer arm when a `Gc`-emitting fixture is authored." This
scout is the inspection artifact called for by close-out §9 Path A.

## §2 The TODO(C3+) site verbatim

`src/emit/transpile.rs:3373-3393`, function `read_canon_options`. The
tail arm:

```rust
CanonicalOption::UTF8 => co.string_encoding = StringEncoding::Utf8,
CanonicalOption::UTF16 => co.string_encoding = StringEncoding::Utf16,
CanonicalOption::CompactUTF16 => co.string_encoding = StringEncoding::CompactUtf16,
// wasmparser 0.254 also carries `CoreType(_)` and `Gc`;
// these are intentionally unwired at C2 — the emitter has
// no consumer for them yet. TODO(C3+): revisit when the
// downstream lanes need them.
CanonicalOption::CoreType(_) | CanonicalOption::Gc => {}
```

Structurally the arm is the exhaustiveness catch-all for the
`wasmparser::CanonicalOption` match — every other variant maps to a
`CanonOptions` field. `read_canon_options` is invoked from ~14 sites
in `map_async_intrinsic` (`:3271-3359`) plus the Lift/Lower recording
arms at `:1533` / `:1542`; a no-op here simply means neither
CoreType nor Gc ever propagates a field to any consumer.

## §3 Canonical ABI reference — what CoreType and Gc mean

wasmparser 0.254 authoritative shape (`~/.cargo/registry/src/…/
wasmparser-0.254.0/src/readers/component/canonicals.rs:7-36`; binary
tag decoder at `:465-481`):

```rust
pub enum CanonicalOption {
    UTF8, UTF16, CompactUTF16,
    Memory(u32), Realloc(u32), PostReturn(u32),
    Async, Callback(u32),
    CoreType(u32),   // 0x08 — "core function type to lower this component function to"
    Gc,              // 0x09 — "use the GC version of the canonical ABI"
}
```

- **`CoreType(u32)`** — a hint the component author attached to a
  `canon lift` / `canon lower` directing the lowerer/lifter to
  produce against a *specific* core-func type index rather than the
  default flattening the canonical ABI would derive. The `u32` is
  an index into the enclosing component's core-type space.
- **`Gc`** — an opt-in signalling the canonical function should use
  the GC-aware lowering/lifting variant (references, structured
  types) rather than the linear-memory variant. Gated on the WASM GC
  proposal's integration with the component model.

Neither is P3-async-shaped: `CoreType` is a lowering hint (shape of
the underlying core func); `Gc` is an ABI-strategy switch. They
compose with async options rather than replacing them. Spec
references catalogued at `docs/design-async-phase-c.md:308-345`
(`design/mvp/Explainer.md` §Canonical Built-ins; `design/mvp/
CanonicalABI.md` §Canonical ABI Options / §GC ABI variant).

## §4 Current `CanonOptions` struct and why it lacks these fields

`src/emit/transpile.rs:1372-1385` — 6 fields:
`memory_core_index: Option<u32>`, `realloc_core_index: Option<u32>`,
`post_return_core_index: Option<u32>`, `is_async: bool`,
`callback_core_index: Option<u32>`, `string_encoding: StringEncoding`
(folds UTF8/UTF16/CompactUTF16). One-to-one with wasmparser variants
except the encoding fold.

Field-read audit (`rg '\.memory_core_index|…' src/`):

- `memory_core_index`: 3 reads (`:8355`, `:8567`, `:9222`).
- `realloc_core_index`: 3 reads (`:8373`, `:8579`, `:8623`).
- `post_return_core_index`, `callback_core_index`, `string_encoding`,
  `is_async` (on `CanonOptions`): **0 reads** each — recorded, never
  consumed. (The widespread `f.kind.is_async()` calls in
  `src/emit/{transpile,js,ts}.rs` are on `FunctionKind`, not
  `CanonOptions`.)

Half of the existing struct is already recording-only. Documentation
of the deliberate CoreType/Gc omission lives only at the no-op arm
comment (`:3385-3388`) plus `docs/design-async-phase-c2-canon-
options.md:99` and `docs/design-async-phase-c.md:1473`, both
rendering the identical catch-all as the design's intended shape.

## §5 Hypothetical downstream lane requirements

Touchpoints if the trigger fires. Nothing landed — projected only.

- **`CoreType(u32)`.** (1) `CanonOptions` struct: `+core_type_index:
  Option<u32>` (~2 lines). (2) `read_canon_options`: split the merged
  arm (~1 line). (3) Downstream reader in the lift/lower emitter
  path (`:8350-8380` and mirror at `:8560-8630`), choosing between
  flattened-default and author-directed core-func type (~5-15 lines
  per site). (4) `CanonFunctionWiring`: no shape change; the option
  rides the existing `options: CanonOptions` payload already present
  in `Lift` / `Lower` / `AsyncIntrinsic`.
- **`Gc`.** (1) Struct: `+is_gc: bool` (~2 lines). (2) Arm: `Gc =>
  co.is_gc = true` (~1 line). (3) Downstream reader — GC is a
  *strategy* switch, so this is not additive at one site but
  replaces the linear-memory marshal path with a GC-aware one at
  every lift/lower emission that reads `options`. `src/marshal.rs`
  (~7-8 kLOC) assumes linear-memory ABI; a GC lane would be a
  parallel path, not a small local branch. (4) `CanonFunctionWiring`:
  no shape change.

Touchpoint aggregate: struct 1 file / ~4 lines; arm 1 file / 2 lines;
downstream **0 today** for either — the pressure that would demand
consumers is precisely the trigger this scout is looking for.

## §6 What actually surfaces these variants?

Grep across the tree at baseline `49adf0e` (branch
`scout/coretype-gc-canon-option`):

- `rg -in 'core-type|core_type' tests/` → **0 hits** in fixture
  WAT/WIT (wasmparser-internal `CoreTypeId` references are core-
  type-section infrastructure, not the canonical-option surface).
- `rg -inw 'gc' tests/` → **0 hits** in fixtures.
- `rg -n 'CoreType|Gc' docs/` → 15 hits, all in design memos
  discussing this same TODO's intentional catch-all (batches 35, 39,
  41 close-out, C2 design, Phase C parent, this scout). No spec-
  derived pressure documented.

Verdict:

- **`CoreType(u32)`** — ratified canonical-ABI surface, but the WIT
  authoring surface does not expose it as a source-level construct
  today. No fixture, no known upstream toolchain (wasm-tools, cargo-
  component, wit-bindgen) synthesises it. Classification: **Rare/
  optional spec surface** — present in the binary format, may be
  encountered from a non-current toolchain, but not in any fixture
  or authoring path in current use.
- **`Gc`** — spec-defined but gated on the WASM GC proposal's
  integration with the component model. Classification: **Future
  spec extension** — not yet a standard part of the P3 surface this
  transpiler consumes.

Neither variant is under active pressure. The `TODO(C3+)` remains
genuinely elective.

## §7 Effort estimate for the future implement arc

CoreType-only (the more likely trigger): struct addition ~2 lines;
arm-body ~2 lines; downstream consumers 1-2 sites at ~5-15 lines
each; witnesses 0-2 needles (0 if emitted JS is unchanged and this
is pure Rust-side plumbing). Snapshot delta projection per
`[[snapshot-delta-projection-flaw]]`: no fixture surfaces the option
today, so projected reach is 0 — Rust-side struct+arm additions land
at delta 0/0; only the fixture-authoring step that surfaces the
pressure would produce a delta, scoped to that one fixture.
Aggregate: ~10-40 lines total, 0-2 witnesses, projected delta 0/0
until a fixture arrives.

Gc: the marshal-family parallel path is substantially larger (hundreds
to low-thousands of lines) — its own multi-batch arc, not appropriate
as a single implement arc.

## §8 Trigger assessment

Has anything since batch 39 (merge `89e68ec`) or since baseline
`49adf0e` raised pressure? Batches 40-48 (drift investigation,
close-out, Cluster F extension, Cluster H/H' scheduler-surface,
Cluster I waitables-scaffolding): none touched `CanonOptions`,
`read_canon_options`, or added a consumer reading a CoreType/Gc-
derived field. **No new pressure.**

What would move this ELECTIVE → REQUIRED:

1. **Fixture authoring** — a `.wit` or hand-authored `.wat` with a
   `canon lift`/`canon lower` using `core-type` or `gc`. Zero today.
2. **Upstream spec update** — a WASI 0.3+/0.4 revision making
   CoreType or Gc mandatory on a built-in this transpiler already
   handles. Not observable in `component-model` main as of 2026-08-29.
3. **wasmparser API break** — a release that fails to compile the
   current no-op arm (e.g. splitting `Gc` into sub-variants).
   Bounded to a mechanical fix at the version-bump PR.
4. **Downstream user report** — an external-toolchain component fails
   to transpile because the emitter silently drops one of these
   options. Surfaces as trigger 1 (fixture reproducer).

None of 1-4 has fired.

## §9 Recommendation

**STILL OPEN with trigger documentation** — do NOT close by design.

Rationale. The `TODO(C3+)` is not obsolete: it accurately describes
an elective extension point that would activate under any of the
four §8 triggers. Removing it (delivery-shape prompt (a) in close-
out §8.3) would erase institutional memory of the design's
intentional catch-all. The batch-34 CLOSED-BY-DESIGN escape hatch
applies to residuals where the design *actively chose* not to
implement (a witness would fire on a shape the code is intentionally
leaving absent). CoreType/Gc is not that — it is a deferred
implementation awaiting concrete downstream pressure. Different in
kind; batch-34 precedent does not extend. Delivery-shape (b) —
"implement the consumer arm when a `Gc`-emitting fixture is
authored" — is the correct posture; this scout gives the future arc
its scope bound (§5, §7).

Concrete recommendation:

1. Leave the arm and its comment unchanged at `src/emit/transpile.
   rs:3385-3389`. No source edit in this batch.
2. Reference this scout memo from the arm comment on the next
   *unrelated* touch of `read_canon_options` (not this batch —
   scope-only): "See `docs/design-async-phase-c-coretype-gc-canon-
   option-scope.md` for the trigger list."
3. Do not add a witness locking the no-op shape. Witnesses hold live
   behaviour, not intentional absence; the source comment already
   carries the contract.
4. When trigger 1 (fixture) arrives, open a small implement arc per
   §7 estimates; use this memo as scope spec.

Escalation to upstream (spec / wasm-tools) is unnecessary — the
no-op is compliant with both the spec (unrecognised options MAY be
dropped when there is no consumer) and with wasmparser's exhaustive
matching (all variants are named).

## §10 Cross-links

- Batch 39 origin: `docs/design-async-phase-c-todo-c3-obsolescence.
  md` §4 (STILL OPEN verdict, unedited); merge `89e68ec`.
- Batch 41 close-out: `docs/session-close-out-batches-20-40.md` §8.3
  (follow-up 4a) + §9 Path A ("delete-or-retain scout" pointer).
- Batch 35 origin: `docs/design-async-phase-c-status-review-batch-35.
  md` §8 (the enumeration that missed this site).
- C2 design memo: `docs/design-async-phase-c2-canon-options.md` §Step
  1 (introduced `CoreType(_) | Gc => {}` as the catch-all) + §Confirm
  all wasmparser variants (audit discipline).
- Phase C spec refs: `docs/design-async-phase-c.md:308-345` +
  `:1473`.
- Cargo dep: `Cargo.toml:24` — `wasmparser = "0.254"`; enum at
  `~/.cargo/registry/src/…/wasmparser-0.254.0/src/readers/component/
  canonicals.rs:7-36`; decoder `:465-481`.
- Memory: no cross-linkage required (out-of-catalog scope).
  `[[snapshot-delta-projection-flaw]]` is referenced in §7 only as a
  sanity check that a future implement arc's projected delta is
  legitimately 0/0 until a fixture surfaces.

Not cross-linked (deliberately): `src/marshal.rs`, async/sync catalog
artifacts (batches 27-34, 42-48), Phase B CI artifacts, Cluster H/I
scheduler-surface work — none interacts with the canonical-option-
consumer surface.
