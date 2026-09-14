# Canonical ABI transformations — per-pattern checklist

**Status.** `src/canonical_analysis/mod.rs` walks the IR and reports
three canonical-boundary patterns worth attention. Historically the
walker has been strictly report-only per §52's guidance: rewrites
land pattern-by-pattern only after each one's soundness argument
is written down and paired with fixture coverage.

This doc is that per-pattern log. Each row records:

- what the walker flags,
- whether an existing pass already actions it (and, if so, at what
  milestone / safety class),
- for un-actioned rows, the soundness sketch plus the
  negative-fixture and positive-fixture the pass would have to
  ship with before landing.

The rows are exhaustive against `CanonicalAnalysisReport`'s
fields as of the file this doc was added; new report fields land
here first, then get a pass.

Cross-refs:
- `docs/canonical-boundary-elision.md` — the full CBE design (§CBE-0
  through §CBE-9). The rewrite machinery for pattern P2 below.
- `src/passes/canonical_fuse.rs` — the narrower zero-options pass
  that predates CBE and stays available under `--passes
  canonical-fuse-identity`.
- `src/canonical/proof.rs` — the obligation catalog (`ElisionBarrier`)
  the CBE pass uses. Any new pass in this space should classify
  its rejections against the same barrier enum so telemetry stays
  uniform.

## P1 — `redundant_lift_of_lower` (`Lift(core_func = Lower)`)

**What the walker sees.** A `ComponentFunc::Lift` whose `core_func`
resolves (directly or through the whitelisted identity plumbing —
`CoreFunc::Alias` + `CoreInstance::FromExports`) to a
`CoreFunc::Lower`. Semantically: a component function that reaches
its inner core body by first lowering some other component function
`F`, then lifting the lowered result back into component space.
The sandwich `lift(lower(F))`.

**Actioned by.** ✅ `canonical-boundary-elision` (`src/passes/
canonical_boundary_elision.rs`) — milestones CBE-3 through CBE-9,
`PassSafety::Safe` since 2026-09-13, wired into
`pipeline_for(OptLevel::O2)` at the CBE-9 milestone (widest safe
domain). Also — ✅ `canonical-fuse-identity` (`src/passes/
canonical_fuse.rs`), narrower: empty options on both sides, no
plumbing walk, no re-projection. Retired from -O2 (CBE-9 subsumes
it) but still callable via `--passes canonical-fuse-identity`.

**Coverage.** The CBE proof machinery discharges eight obligations
per candidate (§12–§19 in `canonical-boundary-elision.md`),
statistics roll up per-`ElisionBarrier`, and `--explain` renders
per-candidate rows. Positive coverage: 14 runtime differentials
under `tests/canonical_elision_differential.rs`. Negative coverage:
each `ElisionBarrier` variant has a pinned rejection fixture
somewhere in `tests/canonical_elision.rs` /
`tests/cbe_corpus_survey.rs`.

**Nothing outstanding here.** New sub-cases (async-callback,
CBE-8 result-side realloc, CBE-7 full Wasmtime-may-enter warrant)
are tracked in `docs/canonical-boundary-elision.md` under
"Remaining R&D-gated".

## P2 — `redundant_lower_of_lift` (`Lower(func = Lift)`)

**What the walker sees.** A `CoreFunc::Lower` whose `.func` (the
component function being lowered) is itself a `ComponentFunc::Lift`.
Semantically: a core function that reaches its callee by lifting
some core function `A` into component space, then immediately
lowering the lift back. The sandwich `lower(lift(A))` — the
mirror of P1.

**Actioned by.** ✅ `src/passes/canonical_reverse_fuse.rs`
(`--passes canonical-reverse-fuse`, `PassSafety::Safe`, wired
into the default `-O2` pipeline 2026-09-13). Covers the
CBE-7-equivalent resource-transparent slice AND the CBE-9-
equivalent symmetric-async slice (widening landed 2026-09-13).
Per-milestone dispatch names `cbe-3-reverse` / `cbe-4-reverse`
/ `cbe-5-reverse` / `cbe-7-reverse` / `cbe-9-reverse` mirror
P1's `cbe-3` / `cbe-4` / `cbe-5` — construction goes through
`CanonicalReverseFuse::new(P2Milestone::{Scalar, FlatComposite,
MemoryBased, ResourceTransparent, SymmetricAsync})`. The pass's
default (bare `--passes canonical-reverse-fuse`) is
`SymmetricAsync`, matching -O2's widest safe wiring; narrower
milestones are opt-in for callers who want to isolate a runtime
warrant to one class of shape. Milestone refactor landed
2026-09-14 as a pure narrowing knob — the -O2 behavior is
unchanged.
The wrapped signature satisfies
`CanonicalRequirements::is_async_symmetric` (widened from
`is_resource_transparent` on 2026-09-13), and A (the lift's
`core_func`) is not itself another `CoreFunc::Lower`.
`is_async_symmetric` is `!uses_non_transparent_resource`, so the
type-space gate accepts scalars, flat composites, same-scope
`own<R>` / `borrow<R>` handles (LocalDefinition / Imported /
SameScopeAlias origins per `canonical::requirements`'s resource-
origin classifier), AND — new under the CBE-9 mirror —
async values (`stream<>` / `future<>`) and async func types
when paired with symmetric-async canonical options. It still
rejects first-class func handles, direct `Resource(_)`-typed
values, opaque / unresolved refs, and cross-instance / opaque
handles. Options-side gate: `prove_async` (§16) from
`canonical::proof` — reused verbatim from the P1 CBE-9 pass —
demands `lower.async_ == lift.async_` and rejects a lift-side
`Callback` payload. Non-async options are constrained to
canonical defaults, except that a matched `Memory` + `Realloc`
pair is accepted (spec-required for async lift/lower per
canonical ABI, and safe under elision when both sides agree —
the caller / callee-shared memory view is preserved). A
defensive type-vs-options cross-check pairs the func type's
`async_` flag with the normalized `async_` on BOTH boundary
options so a spec-illegal binary (async type + sync options)
cannot slip past. Same-scope is enforced implicitly — the P2
candidate walker resolves `inner_lift.ty` in the outer arena,
so any accepted signature is inherently same-scope.

**§30 warrants.**
- Scalar slice: `tests/canonical_elision_differential.rs::
  p2_scalar_sandwich_differential_wasmtime`. The un-collapsed
  `lift(lower(lift(A)))` sandwich in a single component traps
  in Wasmtime with `wasm trap: cannot enter component instance`
  — the exact may-enter guard §18 flags. After the pass elides
  the inner `lower(lift(A))` down to A directly and DCE reclaims
  the orphan boundary entities, the artifact reduces to `lift(A)`
  and Wasmtime runs it cleanly, returning A's ground-truth value.
  So the pass turns a Wasmtime-unrunnable spec-legal shape into
  a runnable equivalent, and the constant survives end-to-end.
- CBE-7 widening: pipeline-coverage warrant
  `p2_cbe7_borrow_resource_sandwich_optimizes_cleanly`. Same
  single-component sandwich shape but the func type is
  `(borrow<widget>) -> u32` over an imported `widget` resource.
  Verifies: the pass fires (`r.changed == true`), the full
  `-O2` pipeline emits wasmparser-valid output, and the
  optimized artifact is strictly smaller than the input. The
  full-runtime differential (`p2_cbe7_resource_full_runtime_
  differential`) is kept `#[ignore]`d: Wasmtime's may-enter
  guard fires on the borrow-of-imported-resource shape, mirror
  of P1 CBE-7's `cbe7_resource_full_runtime_differential`.
  Same class of upstream restriction — the pipeline-coverage
  warrant carries the substrate on both orientations.
- CBE-9 widening: validate-only warrant
  `p2_symmetric_async_sandwich_optimized_validates`. Positive
  IR-level fixture: an outer `lift(lower(lift(A)))` sandwich
  built at the crate's IR layer where both boundaries carry
  `CanonicalOption::{Async, Memory, Realloc}` (with matched
  payloads) and the func type's `async_` flag is set. The pass
  MUST fire (`r.changed == true`); post-pass the outer Lift's
  `core_func` MUST point at A directly. Encoding through
  `wasm-encoder` + the full-runtime differential are held out:
  driving a real async ABI through a Wasmtime linker requires
  the runtime's async task machinery (`task.return`, subtask
  polling / cancellation) which is out of scope for this test
  harness; the IR-level positive assertion pairs with the P2
  unit-test negative-fixture coverage (mixed async/sync,
  lift-side callback) to establish the pass's soundness on
  this slice. Runtime differential lands when the harness
  grows async host bindings.

Fixture tests: `positive_scalar_no_options_rewrites_outer_lift_to_a`,
`positive_cbe7_borrow_resource_rewrites_outer_lift_to_a`,
`positive_symmetric_async_rewrites_outer_lift_to_a`,
`negative_post_return_option_rejects`,
`negative_async_mixed_rejects`,
`negative_lift_callback_rejects`,
`negative_lift_only_async_rejects_mirror_direction` pin the
accept / reject behavior at the pass level; the three
differential tests (P2 scalar, P2 CBE-7 pipeline-coverage, P2
CBE-9 validate-only) pin the runtime / pipeline warrants.

Wider domains (flat composites — CBE-4 mirror, memory-based
signatures — CBE-5 mirror) remain future slices — each needs
its own §30 warrant, mirroring how CBE-4/-5 progressed on the
P1 side. The pass's module-level comment records what is NOT
yet handled and why.

The CBE walker in `src/canonical/candidate.rs` still traces
**backward from every Lift**, not from Lowers — the reverse-
orientation sandwich never becomes a `BoundaryCandidate` and
`canonical-fuse-identity` also anchors on the outer Lift. The new
P2 pass anchors on the outer Lower instead, closing that
orientation gap on the scalar slice.

Note that the CBE proof machinery *does* care about this shape —
`prove_reentrancy_safety` on P1 (via `ReentrancyRisk`) specifically
rejects `Lift(Lower(Lift(F)))` sandwiches, i.e. P1 candidates whose
lower's source is itself a P2 sandwich. So the shapes interact, and
any P2 rewrite has to keep the layered reentrancy proof honest — the
new pass's "A must not be another Lower" gate keeps it conservative
against the interacting shape.

**Why not landed yet.** The soundness argument is non-trivial:

1. **Signature-level equivalence.** The natural claim is
   `lower(lift(A)) ≡ A` at the core level, provided the Lift's
   options and the Lower's options are canonical-ABI-equivalent
   under `normalize_options` (§13). This mirrors P1's obligation
   1 (`prove_type_equivalence`) and obligation 2
   (`canonical_option_equivalence`).

2. **Scope-level realizability.** `A` lives at the scope that owned
   the Lift (typically an inner core instance). The outer Lower's
   result core func `B` lives at the outer component's core scope.
   Substituting `A` for `B` on the callers of `B` requires that `A`
   be *reachable at the outer core-func space* — either it already
   is (via an alias) or a fresh alias / re-projection has to be
   synthesized. CBE-4's cross-arena named-ref re-projection matrix
   (see `docs/canonical-boundary-elision.md` §CBE-4) is the closest
   precedent; the reverse direction needs its own planner.

3. **Component-instance boundary semantics.** A Lower's job in the
   Component Model is to bridge from component-instance code back
   to core code at the *caller*'s side. A `lower(lift(A))` core func
   invocation, in the general case, still crosses an instance
   boundary — dropping the boundary would skip the may-enter guard
   Wasmtime enforces (`ElisionBarrier::ReentrancyRisk`). The safe
   sub-case is when caller and `A`'s owning instance are the same
   effective component instance, i.e. no boundary is crossed in
   the first place. Proving that at analysis time requires either a
   same-scope walk (analogous to CBE-7's
   `is_resource_transparent_domain`) or a cross-instance identity
   proof (analogous to CBE-6's alias-source substrate).

4. **Option-side coverage.** Empty options / scalar types are the
   trivial slice — analogous to `canonical-fuse-identity`'s
   coverage of P1. Memory-based signatures need canonical-memory
   agreement (§13), realloc agreement (§21), and string-encoding
   agreement (§21) — identical proof rows to P1's, with the sides
   swapped.

**Soundness sketch (target for the future pass).** For every
`Lower(P)` where `P` resolves to `Lift(A)`:

- discharge P1's obligations 1, 2, 4, 5, 6, 7, 8 unchanged
  (`type_equivalence`, `canonical_option_equivalence`,
  `resource_safety`, `post_return_safety`, `async_safety`,
  `reentrancy_safety`, `start_effect_safety`);
- add a *scope-realizability* obligation: `A` is reachable at the
  outer core-func space, either directly or via a synthesizable
  alias plan;
- redirect every core-level user of `B` (the outer Lower) to `A`
  (or to the alias planned above), then let DCE reclaim the Lower
  + Lift + supporting plumbing.

**Negative-fixture requirements** (what a pass MUST reject):

- `lower_of_lift_options_mismatch` — Lift and Lower carry different
  string encodings. Barrier: `StringEncodingMismatch`.
- `lower_of_lift_memory_mismatch` — Lift and Lower reference
  different `memory` options on a signature with a `string` or
  `list` field. Barrier: `CanonicalMemoryMismatch`.
- `lower_of_lift_post_return_present` — Lift declares `post-return`
  on a memory-based signature. Barrier: `PostReturn`.
- `lower_of_lift_callback_present` — Lift declares `callback`.
  Barrier: `Callback`.
- `lower_of_lift_async_mismatch` — one side async, the other sync.
  Barrier: `Async`.
- `lower_of_lift_resource_carrying_type` — signature transitively
  contains `own<T>` or `borrow<T>` at a milestone below the
  resource-transparent gate. Barrier: `ResourceSemantics`.
- `lower_of_lift_cross_instance_may_enter` — `A` and the caller of
  `B` live in different component instances; skipping the boundary
  would skip a runtime may-enter check. Barrier: `ReentrancyRisk`.
- `lower_of_lift_scope_unrealizable` — `A` is not reachable in the
  outer core-func space and no alias plan is available for the
  shape. Barrier: `ComponentDomainMismatch`.

**Positive-fixture requirements** (what a pass MUST rewrite):

- `lower_of_lift_scalar_no_options` — nullary or scalar-parameter
  Lift+Lower with empty options in the same component instance;
  `A` already sits in the outer core-func space via an existing
  alias. Post-rewrite: DCE reclaims both boundary entities and the
  export / core-level caller resolves to `A` directly.
- `lower_of_lift_scalar_matched_options` — same as above but both
  sides normalize to a non-empty option set (`Utf8`, matching
  memory). Post-rewrite: identical shape.

**Where the pass sits.** Shipped module `src/passes/
canonical_reverse_fuse.rs` — the empty-options mirror. Runs under
`--passes canonical-reverse-fuse` and inside the default -O2
pipeline. Promoted to `PassSafety::Safe` 2026-09-13 alongside the
§30 warrant at
`tests/canonical_elision_differential.rs::
p2_scalar_sandwich_differential_wasmtime`.

Widening to CBE-4/5/7/9 domains lands on a general
`canonical_reverse_boundary_elision.rs` module (name to match the
CBE precedent's split) once the same widening substrate — the
mirror of `candidate.rs`, cross-arena named-ref re-projection, and
symmetric-async proof paths — is in place. The empty-options mirror
here does not need any of that; scalar signatures carry no named
refs, options are empty by gate, and async is rejected by the
"lift options must be empty" precondition.

## P3 — `option_set_clusters`

**What the walker sees.** `option_signature()` hashes each
`Lift.options` and `Lower.options` into a sorted string signature
and reports every signature that appears on more than one operation.

**Actioned by.** ❌ Not by any rewrite pass, and intentionally so.
This row is descriptive analytics — it tells the reader "these N
canonical operations share a memory / realloc / encoding
configuration, so any shared-glue optimization would find its
alignment here." No rewrite is claimed.

**Why not a rewrite.** "Share glue" is not a single canonical-ABI
transformation. Depending on which glue, the corresponding pass
already exists elsewhere:

- shared *memory* imports across core instances → out of scope for
  canonical-ABI passes; a core-module concern surfaced by
  `capabilities` analysis (§20).
- shared *realloc* / *post-return* function bodies → covered
  transitively by `type-dedup`, `module-dedup`, and
  `cross-component-dedup` when the underlying function bodies are
  structurally equal.
- unifying the *signatures* themselves — i.e. rewriting two
  Lift/Lower operations with identical options into a single shared
  operation — would collapse component-model identity in a way §64
  (no stringly-typed semantics) and §67 (correctness before
  compression) both reject as unsound-by-default. Any future pass in
  this direction would need its own justification row here, not a
  generic "cluster fusion".

**Nothing outstanding.** Kept in the walker for its analytics value
(surfacing plausible alignment for downstream tooling and human
readers). If a specific shared-glue rewrite becomes desirable, it
lands as its own row above with its own soundness sketch.

## Adding a new pattern

The walker in `src/canonical_analysis/mod.rs` is the source of
truth for what the report surfaces. To add a fourth pattern:

1. Extend `CanonicalAnalysisReport` + `CanonicalTotals` +
   `render_text` in the same file. Keep the pattern purely
   descriptive at that layer — no rewrite claims.
2. Add a section to this doc: what the walker sees, whether it's
   actioned, and — if not yet — the soundness sketch + negative
   and positive fixture requirements above.
3. Only then is the pass fair game. §67 (correctness before
   compression) requires the soundness argument to precede the
   rewrite, not the other way around.
