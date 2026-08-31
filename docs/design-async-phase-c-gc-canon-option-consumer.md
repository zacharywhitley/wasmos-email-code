# Phase C — Gc canonical-option consumer scout (batch 60)

Scout arc — no source edit, no test, no fixture, no snapshot change.
This memo bounds the implement arc for the `CanonicalOption::Gc`
(binary tag `0x09`) consumer that batch 57 left unwired, and issues
a verdict on whether a "100% implement" arc is viable today.

Baseline: `main` at `eb78f6e` (verified via `git log -1 --oneline`).
Branch: `scout/gc-canon-option-consumer-v2`. Retry of a prior scout
attempt that dropped mid-write. Written incrementally, committed per
checkpoint to bound the blast radius of a repeat drop.

## §1 Goal

Answer the standing "100% implement" directive on the `Gc` arm at
`src/emit/transpile.rs:3407-3411` — the only unwired residual left
after batch 57 split the fused `CanonicalOption::CoreType(_) |
CanonicalOption::Gc => {}` catch-all. Cross-references:

- **Batch 49 scope memo** (`docs/design-async-phase-c-coretype-gc-
  canon-option-scope.md` §5 + §7) sized the CoreType lane at
  `~10-40 lines total, 0-2 witnesses` and the Gc lane at "hundreds
  to low-thousands of lines … own multi-batch arc, not appropriate
  as a single implement arc." That estimate is the anchor this scout
  refines.
- **Batch 57 (merge `4ee0d20`, `feat: capture CoreType canon-option
  into CanonOptions.core_type`)** completed the CoreType half — field
  added, arm split, comment updated to mark CoreType as CAPTURED and
  Gc as unwired. The current text at `:3401-3403` and `:3407-3411`
  explicitly reserves Gc for "a parallel GC-aware ABI lane (see
  batch 49 scope memo, own multi-batch arc)."
- **Batch 41 close-out** (`docs/session-close-out-batches-20-40.md`
  §8.3 follow-up 4a; §9 Path A) recorded the delivery-shape choice
  as "(a) delete the TODO if `Gc` is confirmed never-to-be-emitted,
  or (b) implement the consumer arm when a `Gc`-emitting fixture is
  authored." Path (b) is the "100% implement" direction; this scout
  tests whether the external landscape supports it today.
- **User directive** for 100% implementation asks whether Path (b)
  is reachable now with a bounded implement arc, or whether external
  spec / reference-impl gaps force it back to (a)-with-panic or
  keep-elective-STILL-OPEN posture.

The output is a verdict — GREEN / YELLOW / RED — plus a batch
sequence sized against the verdict.

## §2 Spec status audit

### 2.1 wasmparser variant shape (0.254, repo dependency)

`~/.cargo/registry/src/index.crates.io-*/wasmparser-0.254.0/src/
readers/component/canonicals.rs:7-36` (checked via Read):

```rust
pub enum CanonicalOption {
    UTF8, UTF16, CompactUTF16,
    Memory(u32), Realloc(u32), PostReturn(u32),
    Async, Callback(u32),
    CoreType(u32),   // 0x08 — core-func type index
    Gc,              // 0x09 — bare unit variant, no payload
}
```

`Gc` carries **no payload**. It is a presence-only flag on a
`canon lift` / `canon lower` directive, functionally analogous to
`Async`. Binary decoder at the same file `:465-481` maps tag `0x09`
directly to the bare variant.

Cross-checked all wasmparser versions present in the local registry
(233 through 258 — 20+ versions). Every version has the identical
bare-`Gc` shape. Zero API drift risk for the arm across the
foreseeable wasmparser upgrade path.

### 2.2 wasmparser validator gating

`~/.cargo/registry/src/…/wasmparser-0.258.0/src/validator/component.
rs:2770-2783` (latest published):

```rust
CanonicalOption::Gc => {
    if gc { return Err(…"specified more than once"…); }
    require_feature::cm_gc(
        self.features,
        "canonical option `gc` requires the `cm-gc` feature",
        offset,
    )?;
    gc = true;
}
```

`Gc` is behind the `cm-gc` feature flag — a component using it is
rejected at parse time unless the consumer opts into `cm-gc`. This
transpiler does not enable `cm-gc` today (the `Cargo.toml:24`
feature list is `["validate", "component-model", "hash-collections"]`
— no `cm-gc`).

Implication: **a Gc-bearing component cannot survive wasmparser
validation in this transpiler today.** The `read_canon_options` arm
receives `Gc` only if we explicitly turn on `cm-gc`. A "100%
implement" arc must first flip that feature — a load-bearing choice
the batch 49 memo did not surface.

### 2.3 Component Model + GC integration spec

The Component Model spec (`WebAssembly/component-model` on GitHub)
references a "GC ABI variant" in `design/mvp/CanonicalABI.md` — the
`Gc` option flag exists to select it. Batch 49 §3 catalogued the
reference (`docs/design-async-phase-c.md:308-345`; `design/mvp/
Explainer.md` §Canonical Built-ins; `design/mvp/CanonicalABI.md`
§Canonical ABI Options / §GC ABI variant).

What the spec does NOT contain (as of the reference implementation
audit in §3): a stable, fully-specified lowering algorithm for
records, variants, lists, streams, futures, and resources into the
GC type system. The `Gc` flag is spec-reserved and its opt-in
mechanics are ratified; the *content* of the GC lane — how each
component-model type flattens into WASM GC struct/array refs — is
still in-progress upstream.

### 2.4 Verdict for §2

**Spec-drafted but not fully spec-stable.** The `Gc` option itself
is ratified (binary tag assigned, presence-only shape stable across
wasmparser 233-258, validator gated on a named feature). The
downstream ABI details — the actual per-type GC lowering algorithm —
are drafted but not fully specified at a level a from-scratch
implementer could match wasmtime bit-for-bit.

## §3 Reference implementation audit

Three surface areas checked: wasmtime, wit-bindgen, jco/wasm-tools.

### 3.1 wasmtime (latest: 48.0.1)

`~/.cargo/registry/src/…/wasmtime-environ-48.0.1/src/component/
translate.rs:1622-1651` — the capture site is analogous to this
transpiler's `read_canon_options`:

```rust
wasmparser::CanonicalOption::CoreType(idx) => { … debug_assert … }
wasmparser::CanonicalOption::Gc => { gc = true; }
…
Ok(LocalCanonicalOptions {
    …,
    data_model: if gc {
        LocalDataModel::Gc {}
    } else {
        LocalDataModel::LinearMemory { memory, realloc }
    },
})
```

Wasmtime captures `Gc` into an empty-struct `LocalDataModel::Gc {}`
variant. So far, mirror-able.

**Downstream: not implemented.** `rg 'DataModel::Gc'` across
wasmtime-environ-48.0.1 finds the flag consumed at:

- `src/fact.rs:204` — `panic!("`unwrap_memory` on GC")`
- `src/fact.rs:984` — `todo!("CM+GC")`
- `src/fact/trampoline.rs` — **28 distinct `todo!("CM+GC")` sites**
  spanning fact/trampoline lines 313, 339, 537, 1304, 1312, 1385,
  1392, 1413, 1422, 1436 (partial listing; full grep captured 28+
  hits).

Every actual lowering / lifting call site under the Gc data model
in the LATEST wasmtime (48.0.1, published 2026 within recent months)
panics unconditionally with `todo!("CM+GC")`. The reference
implementation captures the flag then refuses to lower.

Wasmtime's posture is: **Phase A + fail-loud panic downstream.**
That is the ceiling of the reference implementation today.

### 3.2 wit-bindgen

`grep -rln 'CanonicalOption::Gc\|LocalDataModel::Gc\|DataModel::Gc'`
across all wit-bindgen crate sources in the local cargo registry:
**zero hits.** wit-bindgen's Rust/C/etc host-binding generators do
not encounter or handle the Gc option — they consume WIT (source
level), not the binary canonical-option surface, so `CanonicalOption`
never crosses their code.

### 3.3 wasm-tools / jco

wasm-tools is not present in the local cargo registry (no
`wasm-tools*` directory under `~/.cargo/registry/src/`). jco is a
Node package, not a Rust crate — the local Rust cargo cache would
not surface it. Given wasmtime is the canonical Rust host-side
consumer of `CanonicalOption`, wasmtime's Phase-A+panic posture is
the strongest signal available.

### 3.4 Fixtures in this repo

`grep -rn '\bgc\b\|core-type\|CoreType' tests/fixtures/` returned
zero hits. `grep -in 'Gc\|core-type' tests/*.rs` returned zero hits.
`grep -n 'CanonicalOption::Gc' src/ tests/` returns only the arm
itself in `src/emit/transpile.rs:3407` and the batch-57 witness at
`src/emit/mod.rs:5281` that locks the "no consumer today" comment
in place. **No fixture in this repo emits Gc.**

### 3.5 Verdict for §3

**Some-partial (fail-loud).** The only reference implementation
(wasmtime) captures the flag into a placeholder empty-struct
variant, then panics with `todo!("CM+GC")` at every downstream site.
Wit-bindgen does not see the option. There is no full reference
implementation of a Component Model + GC lowering to mirror. A
"100% implement" arc would be authoring against spec text alone,
against a target upstream itself has not yet implemented.

## §4 Current state of this repo's Gc arm

Post-batch-57, `src/emit/transpile.rs:3407-3411`:

```rust
CanonicalOption::Gc => {
    // Gc canonical option — no consumer today; drops silently
    // per batch 49 scope memo (Gc lane requires parallel ABI
    // implementation, own multi-batch arc).
}
```

Struct `CanonOptions` at `:1372-1398` has 7 fields — 6 pre-batch-57
plus batch-57's `core_type: Option<u32>`. **No `is_gc` / `is_gc_lane`
field exists.** The Gc flag is neither captured nor propagated.

Batch 57 committed the CoreType half deliberately as forward
preparation — it added `core_type: Option<u32>` with an explicit
struct-level `#[allow(dead_code)]` and a field-level
`#[allow(dead_code)]` marker. Following the same pattern for `Gc`
would add `is_gc_lane: bool` (or `is_gc: bool` — naming per batch 49
§5) and flip it in the arm. That is the Phase A shape.

Silent drop behaviour today: any Gc-bearing component reaching
`read_canon_options` (currently impossible per §2.2 — `cm-gc` not
enabled, so wasmparser rejects the component earlier) would have
the `Gc` flag dropped, and every downstream reader (14+ sites of
`read_canon_options`, then the emit-side consumers at `:8377,
:8395, :8589, :8601, :8645, :9244`) would proceed as though the
component asked for linear-memory ABI. **This is a correctness bug
only when `cm-gc` is enabled** — until then, the arm is unreachable.

The batch 57 witness at `src/emit/mod.rs:5269-5287` locks the arm's
literal text in place — it asserts `src.contains("CanonicalOption::
Gc =>") && src.contains("no consumer today")`. Any implement arc
must update that witness assertion as part of the same commit.

### 4.1 A correction to batch 49's §5 sizing

Batch 49 §5 wrote: "`src/marshal.rs` (~7-8 kLOC) assumes linear-
memory ABI; a GC lane would be a parallel path, not a small local
branch." That estimate is **incorrect at the level of what would
change**. `src/marshal.rs` (checked: 2631 lines, not 7-8 kLOC) is
a Rust constant containing the emitted JavaScript runtime — string
literal `JS_RUNTIME`. The Rust-side lift/lower code lives in
`src/emit/transpile.rs` (11 099 lines, 58 top-level fns) and
`src/emit/mod.rs` (11 192 lines, 20 top-level fns). The GC lane
would fork the *emitted JS shape* and the Rust code that produces
it — a substantially larger blast radius than `src/marshal.rs`
alone. §9 refines the effort estimate on the corrected footprint.

## §5 GREEN branch — if spec + reference support full implement

**GREEN is not the reality per §2 + §3.** Written for completeness.

Under a hypothetical GREEN world (spec fully specified + wasmtime
lands the CM+GC lane), the batch sequence would be:

1. Enable `cm-gc` feature in `wasmparser` deps (`Cargo.toml`).
2. Add `is_gc_lane: bool` to `CanonOptions` (~2 lines struct, ~1
   line arm) — mirrors CoreType capture pattern exactly.
3. Fork every emit-side lift/lower touchpoint:
   - `:8377-8407` (canon-lift memory resolver)
   - `:8588-8654` (canon-lift trampoline with realloc)
   - `:9244+` (canon-lower)
   - `map_async_intrinsic` cluster `:3283-3374` (all Task*/Stream*/
     Future*/ErrorContext* returning `CanonOptions`) — these read
     nothing GC-shaped today but would need a GC path when their
     data crosses lift/lower.
4. Author parallel emitters for each ABI primitive in the emitted
   JS: replace linear-memory `DataView` reads/writes with WASM GC
   `struct.get` / `array.get` calls; component-type flattening
   changes from byte-offset-tuples to typed-ref-tuples.
5. Author fixtures for records / variants / lists / handles /
   streams / futures under Gc.
6. Snapshot delta: every canon-lift/lower snapshot fork.

Touchpoint aggregate under GREEN: **hundreds of lines in Rust,
hundreds-to-thousands in emitted-JS runtime helpers, parallel
snapshot corpus.** Batch 49 §7's "hundreds to low-thousands" is
the correct order of magnitude but concentrated in emit/*.rs and
`marshal.rs` (JS_RUNTIME), not `src/marshal.rs` alone.

## §6 YELLOW branch — spec stable, reference incomplete

**YELLOW is the closest match to current reality.** The Gc flag is
spec-defined; wasmtime captures it but does not lower it. Three
sub-plans of increasing invasiveness:

### 6.A Fail-loud detection (Phase B)

- Enable `cm-gc` in wasmparser deps so Gc-bearing components can
  parse.
- Flip the arm from silent-drop to `panic!("Component Model + GC
  ABI lane not yet implemented — see docs/design-async-phase-c-gc-
  canon-option-consumer.md")`.
- Or use `bail!` / `anyhow::anyhow!` to convert to a `Result` error
  at the transpile boundary (preferred: this transpiler already
  returns `Result` from its outer entry points).
- Effort: ~10-20 lines, 1 witness locking the fail-loud message.
- Behaviour: any Gc-bearing component now errors LOUDLY at
  transpile time with a clear diagnostic. Same functional posture
  as wasmtime's `todo!("CM+GC")`, but returns an error instead of
  panicking (matches this repo's `Result`-shaped API discipline).

### 6.B Capture + emit-side refusal (Phase A + Phase C)

- Do 6.A plus: add `is_gc_lane: bool` to `CanonOptions` and set it
  in the arm (matches batch 57 CoreType pattern).
- Add a downstream check at the emit-side lift/lower entry points
  (`:8377`, `:8589`, `:9244`, etc.) that early-returns an error
  when `is_gc_lane` is true.
- Effort: ~50-100 lines across ~5-6 emit sites + 1 witness for the
  capture arm + 1 witness for the fail-loud paths.
- Behaviour: same user-visible outcome as 6.A. The extra investment
  buys a `CanonOptions.is_gc_lane` field that a future full-Gc-lane
  arc can consume without re-splitting the arm.

### 6.C Full spec-text-driven implementation (Phase D)

- Enable `cm-gc`, capture the flag, then implement a complete
  parallel emit-side pipeline that produces WASM-GC-flavoured JS
  bindings for every component-model type.
- **Divergence risk: HIGH.** Wasmtime has not implemented this;
  the emitted output cannot be cross-validated against a working
  reference. Any correctness bug requires spec re-reading rather
  than diff-against-reference.
- Fixture problem: no upstream toolchain (wit-bindgen, cargo-
  component, wasm-tools) is documented as emitting Gc today, so
  the fixture corpus must be hand-authored `.wat` — bypassing the
  standard fixture pipeline this repo uses.
- Effort: **low thousands of lines** across Rust (parallel lift/
  lower emitters, ~10-15 fn analogs) + emitted JS runtime (a full
  GC-aware helper family in `marshal.rs`'s `JS_RUNTIME` — new
  helpers for `struct.get`/`array.get`, ref-typed local layouts,
  ref-typed function signatures) + a hand-authored fixture corpus
  covering primitives / records / variants / lists / handles /
  streams / futures. Multiple batches; not a single implement arc.
- Cannot honestly be sized without the upstream ABI details
  landing — the effort ceiling is "as much as it takes to match a
  spec that is not yet stable enough to match."

## §7 RED branch — spec not stable enough

**RED is partially the reality** for the "100% implement" path. §2.3
+ §3.1 findings:

- The `Gc` flag itself is spec-stable (bare unit variant since at
  least wasmparser 0.233, feature-gated on `cm-gc`, ratified binary
  tag `0x09`).
- The Canonical ABI's GC variant — the actual lowering algorithm
  the flag selects — is spec-drafted (`design/mvp/CanonicalABI.md`
  §GC ABI variant) but not implemented by the reference host
  (wasmtime 48.0.1, `todo!("CM+GC")` at ~30 lift/lower sites).

What SPECIFICALLY is missing:

1. **Per-type lowering rules for records into `(struct ...)`** —
   spec discusses the intent; a from-scratch implementer would
   need to make choices upstream has not committed to (field
   ordering, packing, nullability).
2. **Handle lowering into `(ref ...)`** — resource tables today
   are integer-indexed; the GC lane would presumably use ref
   handles directly. No wasmtime code to mirror.
3. **List lowering into `(array ...)`** — same shape uncertainty.
4. **Stream/future ABI under GC** — Phase C's most delicate
   surface (subtask scheduling, waitables) already runs on the
   linear-memory model. The GC-lane interaction is not documented
   in the spec at implementer-actionable resolution.
5. **WIT syntax for gc-marked components** — no fixture in this
   repo, no upstream toolchain observed to emit them.

**Upstream watchpoints for readiness:**

- `WebAssembly/component-model` repo — issues/PRs tagged `gc` or
  `cm-gc`. Track whether `design/mvp/CanonicalABI.md` §GC ABI
  variant gains concrete per-type lowering tables.
- `bytecodealliance/wasmtime` — `todo!("CM+GC")` count in
  `wasmtime-environ/src/fact/trampoline.rs`. When these are
  replaced with real lowering code, the reference impl is landing.
- `bytecodealliance/wit-bindgen` — first appearance of a
  `CanonicalOption::Gc` or `LocalDataModel::Gc` reference.
- `bytecodealliance/wasm-tools` — `wasm-tools component new`
  gaining a `--gc` or equivalent flag; `wit-parser` growing GC
  data-model awareness.

**Interim posture if RED confirmed:** tighten the arm from
silent-drop to fail-loud (§6.A). This is a bounded ~10-20-line
change that converts a latent silent-mislowering-into-linear-memory
bug (only reachable if we enable `cm-gc`, but a footgun for future
maintainers) into a clear transpile-time diagnostic. It is the
same posture wasmtime carries today.

## §8 Snapshot-delta projection per outcome

Per `[[snapshot-delta-projection-flaw]]` (correction method for
JS_RUNTIME-embedding vs byte-frame-codec fixtures + comment-banner
sizing): reach depends entirely on whether a fixture surfaces the
option.

- **Phase A (capture-only, §5 step 2 alone):** Rust-side struct+arm
  additions land at delta **0/0**. No fixture surfaces `Gc` today
  (§3.4). Same shape as batch 57 CoreType: dead-code capture, no
  emitted-JS reach.
- **Phase B (fail-loud, §6.A):** delta **0/0** in absence of a
  Gc-emitting fixture. If a fixture is authored to prove the fail-
  loud, the delta is scoped to that single fixture's error output
  — the sanity check is "empty snapshot for a component that
  transpile-errored," not a shape change in successful outputs.
- **Phase C (refusal, §6.B):** delta **0/0** until a fixture
  arrives; then scoped to the one fixture's error output.
- **Phase D (full lane, §6.C):** delta is *every fixture that
  emits a canon-lift or canon-lower*, if the emitter branches
  runtime-checked on the flag — even flag-off fixtures may see
  comment-banner or helper-emission shifts. Under a parallel-emitter
  discipline (two separate emit paths, chosen at wiring time), only
  Gc-lane fixtures see delta, but the JS_RUNTIME embedded blob
  gains a GC-helper block that lands in every emitted `.mjs` and
  shifts helper offsets throughout. **JS_RUNTIME-embedding
  projection risk is HIGH** — expect wide delta if the parallel
  emitters share a runtime.

## §9 Effort refinement

Refining batch 49's "hundreds to low-thousands" against the actual
code footprint corrected in §4.1:

| Phase | Scope | Lines (Rust) | Lines (JS_RUNTIME) | Witnesses | Snapshot delta |
|-------|-------|--------------|--------------------|-----------| ---------------|
| **A** | Capture into `CanonOptions.is_gc_lane` | ~5-10 | 0 | 1 | 0/0 |
| **B** | Fail-loud panic/bail! at arm | ~10-20 | 0 | 1-2 | 0/0 (or 1 error-shape fixture) |
| **C** | Capture + downstream refusal at emit sites | ~50-100 across ~5-6 emit fns | 0 | 2-3 | 0/0 (or 1 error-shape fixture) |
| **D** | Full parallel Gc emitter | **~800-2000+** across ~10-15 Rust fn analogs | **~500-1500+** in JS_RUNTIME | 15-30 (parallel to CoreType/async catalog) | wide (all fixtures if shared runtime; ~10-30 Gc-lane fixtures otherwise) |

Phase D's ceiling is uncertain because the reference (wasmtime)
does not implement it. Every line count for Phase D is an implementer-
side guess against an underspecified target.

Additional cost not visible in the table:

- **Cargo.toml flip:** ~1 line adding `cm-gc` to wasmparser
  features. Cascades to any wasmparser wrapper that iterates
  known-feature sets.
- **Hand-authored `.wat` fixture corpus:** Phase D needs ~10-30
  fixtures. This repo's `tests/fixtures/` today uses WIT-driven
  fixtures via a component-authoring toolchain that does not emit
  `Gc`. Hand-authoring `.wat` bypasses the standard pipeline and
  requires per-fixture snapshot review.
- **Cross-catalog consistency:** existing catalogs (async-present,
  sync-cluster, cluster-h/i/j/k) would need Gc-lane analogs or
  explicit "Gc-lane out of scope" annotations to prevent silent
  drift.

## §10 Recommendation

**Verdict: YELLOW with a RED sub-verdict on Phase D.**

The Gc flag itself is spec-stable (YELLOW). Phase A / B / C are
implementable today with bounded, honest effort. Phase D — the
"100% implement" reading the user directive most naturally invokes
— hits a RED wall: the Component Model + GC ABI is spec-drafted
but not implementer-actionable, wasmtime has 28+ `todo!("CM+GC")`
sites in its lift/lower trampoline, and this repo has no fixture
authoring path. A Phase D arc today would be authoring novel ABI
code against an incomplete spec, with no reference to diff against.

**Concrete recommendation matching the "100% implement" directive
most honestly: Phase B (fail-loud) in this arc, plus Phase A
(capture) folded in as forward preparation.** This achieves:

1. **100% consumer:** the arm is no longer a silent drop. Every
   `CanonicalOption::Gc` reaching `read_canon_options` is
   observed, captured into `is_gc_lane`, and refused at transpile
   time with a clear diagnostic. No option is ignored.
2. **Correctness safety:** eliminates the latent silent-mislowering-
   into-linear-memory hazard that would emerge the first time
   anyone enables `cm-gc` in the wasmparser deps without a full
   Phase D.
3. **Forward preparation:** the `is_gc_lane` field mirrors the
   batch 57 `core_type` field as dead-code-with-explicit-marker,
   ready for a future Phase D consumer without another arm split.
4. **Parity with reference impl:** matches wasmtime's Phase-A +
   fail-loud posture, so this transpiler behaves the same way as
   the reference host for Gc-bearing components.
5. **Bounded blast radius:** ~50-100 lines across ~5-6 sites, 2-3
   witnesses, snapshot delta 0/0. Fits in a single implement arc.

Phase D remains STILL OPEN as a multi-batch arc, blocked on
upstream spec + reference-impl readiness (§7 watchpoints).

### 10.1 Recommended batch sequence

- **Batch 61 (implement, ~50-100 lines):** Phase A + B combined.
  Add `is_gc_lane: bool` to `CanonOptions`; set it in the Gc arm;
  add fail-loud check at each of the ~5-6 emit-side lift/lower
  entry points that returns `bail!("Component Model + GC ABI lane
  not yet implemented — see docs/design-async-phase-c-gc-canon-
  option-consumer.md §6")`. Update batch 57 witness at
  `src/emit/mod.rs:5269-5287` (the "no consumer today" text
  disappears; new witness locks the fail-loud path). Add 1-2 new
  witnesses locking the capture arm + a per-emit-site fail-loud
  invariant. Do NOT flip the `cm-gc` wasmparser feature — the arm
  becomes reachable only if a future arc enables it, and the fail-
  loud check remains dead code until then, but its presence
  prevents accidental silent mislowering.
- **Batch 62 (optional, ~10-20 lines + 1 fixture):** flip `cm-gc`
  in wasmparser deps + author one hand-authored `.wat` fixture
  that carries a Gc option, verify it transpile-errors cleanly.
  Only if the maintainer wants observable proof of the fail-loud
  path.
- **Phase D (deferred, multi-batch, blocked):** open when either
  (a) wasmtime lands CM+GC lift/lower (watch `todo!("CM+GC")`
  count in `wasmtime-environ/src/fact/trampoline.rs`), or (b) an
  external user reports a Gc-bearing component failing to
  transpile. Whichever fires first.

### 10.2 Alternative honest reading of "100% implement"

If "100% implement" is read strictly as "produce Gc-lane JS
bindings," the honest answer is **not viable today** — RED. Batch
49 §7's "hundreds to low-thousands" underestimated the emit-side
footprint (§4.1) and did not account for the reference-impl gap
(§3.5). Attempting Phase D now would produce code that cannot be
validated against any working reference and would need to be
rewritten once the spec stabilises. Recommendation 10.1 above is
the strongest honest reading that respects the "100%" adjective on
the *consumer* dimension (no silent drops) while not overcommitting
on the *lowering* dimension (which is spec-blocked).

## §11 Cross-links

- **Batch 49 origin memo:** `docs/design-async-phase-c-coretype-gc-
  canon-option-scope.md` §5 (touchpoint enumeration, corrected
  in §4.1 here) + §7 (effort estimate, refined in §9 here).
- **Batch 57 (CoreType capture):** merge `4ee0d20` (`feat: capture
  CoreType canon-option into CanonOptions.core_type`); witness at
  `src/emit/mod.rs:5269-5287` locks the Gc arm's current text and
  must be updated by any implement arc (§10.1).
- **Batch 41 close-out:** `docs/session-close-out-batches-20-40.md`
  §8.3 (follow-up 4a) + §9 Path A. This memo answers Path (b) —
  "implement the consumer arm when a `Gc`-emitting fixture is
  authored" — with the finding that the arc is bounded to Phases
  A+B today, not full Phase D.
- **Batch 39 origin:** `docs/design-async-phase-c-todo-c3-
  obsolescence.md` §4 (STILL OPEN, merge `89e68ec`). This scout
  supersedes the "STILL OPEN" verdict for the Gc half with a
  concrete YELLOW / Phase-A+B recommendation.
- **Component Model spec:** `WebAssembly/component-model` repo
  (`design/mvp/Explainer.md` §Canonical Built-ins; `design/mvp/
  CanonicalABI.md` §Canonical ABI Options + §GC ABI variant);
  spec refs also catalogued at `docs/design-async-phase-c.md:
  308-345` and `:1473`.
- **WASM GC proposal:** `WebAssembly/gc` repo — Phase 4+ as of
  last widely-published status; the *component-model integration*
  is the pinch point, not the WASM GC proposal itself.
- **wasmparser:** `Cargo.toml:24` (`wasmparser = "0.254"`, features
  `["validate", "component-model", "hash-collections"]` — no
  `cm-gc`); enum at `~/.cargo/registry/src/…/wasmparser-0.254.0/
  src/readers/component/canonicals.rs:7-36`; decoder `:465-481`;
  validator gating at `~/.cargo/registry/src/…/wasmparser-0.258.0/
  src/validator/component.rs:2770-2783` (latest published cross-
  check).
- **wasmtime (reference impl for capture pattern):** `~/.cargo/
  registry/src/…/wasmtime-environ-48.0.1/src/component/translate.
  rs:1622-1651` (capture into `LocalDataModel::Gc {}`); refusal
  panics at `src/fact.rs:204, :984` and `src/fact/trampoline.rs`
  (28+ `todo!("CM+GC")` sites).
- **Memory cross-links:** `[[snapshot-delta-projection-flaw]]`
  invoked in §8 (JS_RUNTIME embedding risk under Phase D shared-
  runtime discipline). Batch 7 / Batch 9 memory notes not
  applicable — no CONTINGENT-A / fallback-path drift surface in
  this scope.

Not cross-linked (deliberately): scheduler / waitables cluster
memos (Cluster H/I/J/K) — they read `is_async` on `FunctionKind`,
not on `CanonOptions`, and do not interact with the Gc option's
surface. Their integration would happen only under Phase D, at
which point every cluster memo needs a Gc-lane annotation.


