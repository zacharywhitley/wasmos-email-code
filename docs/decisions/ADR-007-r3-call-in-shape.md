# ADR-007 — R3 Runtime Call-In Shape for Generated Adapters

- Status: **Accepted** (Milestone 10 R3 landing)
- Date: 2026-07-23
- Depends on: [ADR-004](ADR-004-adapter-emission-strategy.md)
- Related: [`../milestones/README.md`](../milestones/README.md) row M10,
  `crates/wasmcm-adapter-gen/src/lib.rs`,
  `crates/wasmcm-runtime/src/marshal.rs`,
  `crates/wasmcm-runtime/src/plan.rs` (new)

## Context

ADR-004 accepted the R1 flat-passthrough wire under the honest label
"architecturally a rename" and deferred the runtime call-in shape to
R3. Two options were sketched:

- **Option (a)** — Runtime precomputes the flat projection cheaply
  and hands *that* to the adapter. Adapter stays purely core-Wasm
  signature-shaped (`[i32,i32]→[i32,i32]`, …). The concern was that
  precomputation cost eats into the win.
- **Option (b)** — Adapter takes component values directly. The
  emitted core-Wasm has to know a stable `ComponentValue` layout —
  drags a Rust enum's discriminant / niche layout into emitted code.

The R2 bench confirmed the R1 diagnosis: for `add(u32,u32) -> u32`
the generated-adapter path was ~85% slower than the interpreter
because the R1 adapter body is a flat-passthrough (a trampoline into
the target with the same flat args the interpreter would call
`engine.call` with directly) while the interpreter's per-call cost
lives *upstream* of the flat wire — in `marshal::lower_flat_value` /
`lift_flat_value` walking the component value tree, recursively
calling `flatten_vt` against `types_by_idx`, and allocating an
intermediate `Vec<CoreValue>` per call.

Two structural observations narrowed the R3 design.

### 1. For the R1-covered arms, the flat wire IS the wire signature

For **scalar** (`bool`, twelve numeric arms, `char`), **record**,
**tuple**, **enum**, **flags**, **own**, **borrow**, and any
aggregate transitively built of those, the canonical-ABI flat form
is bit-identical to the shape the guest core function already
expects:

- `record { x: u32, y: u32 }` → `[i32, i32]` — fields lay out in
  declaration order with no join-slot coercion.
- `flags { read, write, exec }` → `[i32]` — packed bits into one
  word; no per-flag lift/lower op.
- `enum { a, b, c }` → `[i32]` — sign-extended discriminant.
- `own<T>` / `borrow<T>` → `[i32]` — the rep, unchanged.

There is no bit-repack, no sign-extension, no reinterpret the
adapter body *could* emit for these arms that would be cheaper than
the passthrough. The interpreter's cost on these arms is entirely
`ComponentValue` → `Vec<CoreValue>` translation done in Rust.

### 2. The only arms with join-slot coercion work are variant / option / result

`variant<f32 | s32>` joins two payload flat sequences of different
core types into a single flat slot per position; the interpreter
does `f32.reinterpret_i32` / masks per case. Same for `option<f32>`
and `result<f32, s32>`. The adapter body *could* emit these
reinterpret ops as inline Wasm.

None of the M10 R1 / R2 bench fixtures exercises this shape (the
bench covers scalar `add`, aggregate `set-perm(flags)`, and
memory-mode `log(string)`). Landing join-slot coercion in the
adapter body is a separate concern with its own measurement story.

## Decision

**Adopt Option (a) with a per-binding marshal plan.**

Concretely:

1. **New module `crates/wasmcm-runtime/src/plan.rs`** — at bind time
   we walk the `FuncType` once and compile it into a `MarshalPlan`
   holding two ordered leaf-op sequences:
   - `LowerOp` for each param: how to extract a primitive from the
     `ComponentValue` tree (via an index chain into records / tuples)
     and emit its `Value` slot.
   - `LiftOp` for each result flat slot: which `Value` slot to
     consume and which `ComponentValue` constructor to fold it into.

   Flag label lists and enum case lists are resolved once at
   bind time and stored inside the plan, so the per-call work for
   `set-perm(flags)` becomes a single `HashSet::contains` per
   declared label rather than a fresh `resolve_labels` + `Vec<&str>`
   allocation on every call.

2. **`call_export_core` fast path** — when the plan is present *and*
   the export used the generated adapter (`used_adapter == true`),
   dispatch through `plan::lower_via_plan` / `plan::lift_via_plan`
   instead of `marshal::lower_flat_value` / `lift_flat_value`. When
   the plan is absent (memory-mode, deferred value family, or
   plan-builder rejected the shape) the interpreter path is
   unchanged — every call still goes through the same recursive
   walker as before.

3. **Adapter-gen R3 body — unchanged for the covered arms.** The
   emitted flat-passthrough body is bit-optimal for scalar / record /
   tuple / enum / flags / own / borrow (see observation 1); expanding
   it to "emit real marshalling" for these arms cannot be faster than
   the trampoline it already is. `generate_lift_adapter` /
   `generate_lower_adapter` gain a `TODO(M10 R3.1)` marker on the
   variant / option / result path noting the join-slot coercion is a
   future adapter-side concern (deferred as Option (b)-flavoured
   work).

4. **Runtime call-in shape.** The runtime hands the adapter a
   `Vec<Value>` in the flat wire shape the plan produced. The
   adapter body reads them via `local.get` in the flat form its
   type-section declares. No `ComponentValue` layout crosses the
   wire.

## Rationale

Option (b) — emitting code that walks a stable `ComponentValue`
layout in linear memory — would require:

- A stable in-memory representation of the `#[non_exhaustive]`
  `ComponentValue` enum (twenty-plus arms today, growing with M11+
  additions like `stream` / `future`).
- The runtime materialising every `ComponentValue` tree into a
  guest-visible memory region before every call (currently the
  runtime treats `&ComponentValue` as a Rust-native view — no wire
  materialisation).
- Duplicated logic on the adapter side for every value family the
  interpreter already handles (record field iteration, flags
  bitpacking, enum case indexing, own/borrow rep translation).

The offsetting benefit for the R1-covered arms is zero: the flat
wire is already what the guest expects; the emitted adapter body
has nothing to add.

Option (a) with a precomputed plan gives us a real per-call
speedup where the cost actually lives (Rust-side type walk) without
any of Option (b)'s architectural cost. It also stays cache-friendly
in the way ADR-004 required: the plan is a pure function of the
resolved `FuncType`, so two exports sharing a shape share a plan
under the same `FuncTypeFingerprint` we already key the adapter
cache on. The plan itself lives on the binding rather than the
runtime cache because it holds resource-type indices resolved
through the owning instance's `resource_id_by_type_idx` map, which
is per-instance.

## Consequences

- `LocalBinding` gains an `Option<Arc<MarshalPlan>>` field. `None`
  means the shape falls outside the plan's covered surface (memory-
  mode, variant / option / result payload arm, or unresolved ref);
  the interpreter path handles these cases unchanged. `Arc` so the
  per-call clone that hands the plan into the dispatch frame is
  O(1) refcount bump, not a Vec copy.
- `call_export_core` grows a **two-axis dispatch**:
  - Axis 1 — which core func to call. When the plan is present the
    R1/R2 flat-passthrough adapter body adds nothing on top of a
    direct `core_func` call; the runtime skips the adapter frame and
    calls `core_func` directly, eliminating a wasmtime cross-
    instance call boundary that dominated the R2 numbers (~3–4µs).
    When the plan is absent the adapter still dispatches, preserving
    the R4 fused-mode landing surface for `string` / `list`.
  - Axis 2 — which marshaller. Plan when present; interpreter
    walker otherwise. Independent of Axis 1.
- New observability counter
  [`RuntimeInstance::adapter_bypassed_by_plan_count`] separates
  "adapter frame on the call path" (memory-mode fallback) from
  "plan short-circuited past the adapter" (R3 covered arms).
  Invariant: `used + bypassed == available`.
- New bench mode `Runtime::set_marshal_plan_enabled(false)` isolates
  the plan's contribution from the compiled-adapter wire's
  contribution — required for the honest R3 vs R2-wire comparison.
- **Measured outcome (see `docs/milestones/README.md` M10 row):**
  R3 does *not* consistently beat the interpreter on the two-arg
  scalar and single-flags-arg shapes the bench covers — the
  interpreter's own walker on those tiny shapes is a few hundred
  nanoseconds, dominated by the wasmtime `engine.call` cost that
  every path pays. R3's honest win is against the R2 wire (adapter
  compiled AND dispatched with no plan): scalar 8.8µs → 5.2µs,
  aggregate 9.0µs → 5.1µs. In effect R3 closes the R2 regression
  and restores parity with the interpreter — it does *not*
  outperform it. Larger aggregates and multi-arg shapes are where
  the plan's precomputed leaf sequence should earn its keep; a
  future round should add a bench fixture that exercises that.
- No new external dep. No `unsafe`. Deterministic. Compatible with
  the `no_std` posture (the plan uses `alloc::vec::Vec` and does
  not reach for `HashSet`; label lookup is linear over the label
  list since M10 fixtures cap flags at 32 labels per the canon spec).

## Deferred (explicitly not decided here)

- **Adapter-emitted join-slot coercion for variant / option / result.**
  The join-of-payloads rule is spelled out in
  `wasmcm_canonical::layout::join_types`; emitting the corresponding
  reinterpret op sequences (`i32.reinterpret_f32`, `i64.extend_i32_u`,
  masking) inside the adapter is an R3.1 concern once a bench
  fixture exercises the shape. R3's plan handles these shapes on
  the interpreter path unchanged.
- **Fused lift-then-lower for string / list.** Still R4; the plan
  builder refuses these arms up-front and the interpreter's
  memory-mode path stays authoritative.
- **Option (b) — ComponentValue-shaped adapter input.** Not on the
  roadmap; would only pay for itself if a future round finds an arm
  where the Rust-side plan cost dominates and cannot be reduced
  further. R3 does not close that door but does not open it either.
