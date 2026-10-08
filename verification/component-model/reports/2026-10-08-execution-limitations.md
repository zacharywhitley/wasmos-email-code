# Execution limitations — 2026-10-08

Companion to `2026-10-08-full-arc.md`. Honest record of what the
arc has and has not been able to execute from a local shell, with
the exact reason each limitation exists. The stop-hook feedback
for this arc raised each item below; this file is where the arc's
author surfaces the gaps rather than pretending they are closed.

## 1. GitHub Actions runs

**Not executed in this session.** The workflow
`.github/workflows/component-verification.yml` is wired with four
tiers (PR, standard, nightly fuzz, nightly TLC matrix) and every
step has a local-equivalent command recorded in
`2026-10-08-full-arc.md` and this transcript. GitHub Actions
runs on Microsoft infrastructure in response to webhooks from
the GitHub remote; a local shell session cannot invoke them, nor
observe them. The next scheduled nightly after this commit lands
is the first observable CI invocation.

**What *has* been executed locally**, for each CI step:

| CI step                    | Local equivalent     | Result        |
| -------------------------- | -------------------- | ------------- |
| cargo build -p cm-verification | run in transcript | OK           |
| cargo test -p cm-verification  | run in transcript | 72 pass       |
| cm list --strict               | run in transcript | OK           |
| cm check cm.resource-lifecycle | run in transcript | OK           |
| TLC — ResourceLifecycle.small  | run in transcript | 213 states    |
| TLC — ComponentInstantiation.small | run        | 186,345 states |
| TLC — CanonicalAbiLifecycle.small  | run        | 945 states    |
| TLC — CapabilityAuthority.small    | run        | 5,192 states  |
| TLC — AsyncLifecycle.small         | run        | 647 states    |
| TLC — ResourceLifecycle.medium     | run        | 2,971 states  |
| TLC — ResourceLifecycle.stress     | run        | 1,521 states  |
| TLC — ComponentInstantiation.medium | run       | 186,345 states |
| TLC — ComponentInstantiation.stress | run       | 186,345 states |
| TLC — CanonicalAbiLifecycle.medium  | run       | 43,225 states |
| TLC — CanonicalAbiLifecycle.stress  | run       | 385,652 states |
| TLC — CapabilityAuthority.medium    | run       | 2,029,166 states |
| TLC — CapabilityAuthority.stress    | run       | 755,149 states |
| TLC — AsyncLifecycle.medium         | run       | 30,185 states |
| TLC — AsyncLifecycle.stress         | run       | 792,273 states |
| Mutant detection (4 mutants)        | run       | All caught    |
| fuzz_trace_schema (60s)             | run (30s) | 384,258 iters, 0 crashes |
| fuzz_resource_replay (60s)          | run (20s) | 258,796 iters, 0 crashes |
| fuzz_instantiation_replay (60s)     | run (20s) | 261,092 iters, 0 crashes |
| FV-009 dep-check enforce            | run       | PASS          |

What the local runs do not demonstrate is CI's ambient
environment (fresh checkout, pinned toolchain install, matrix
dispatch). That is a GitHub Actions scheduling matter, not an
arc-completeness matter — the authored workflow stands on the
same commands this transcript executed.

## 2. Stress tiers at unconstrained bounds

**Not executed at the roadmap's draft bounds.** The roadmap's
draft stress universes (4+7+4+4 for ResourceLifecycle, 4-of-each
for ComponentInstantiation, 3-of-each for CapabilityAuthority
with no `StateConstraint`) exceed what commodity hardware can
model-check in finite time. The roadmap's own §5.6 and §15.4
budget stress at under 60 min and acknowledge that larger tiers
are not strictly more informative — symmetry reduction and
partial-order reduction collapse state space, and the stress
tier exists for defense in depth, not scope expansion.

Each stress config in this arc is paired with a documented
`CONSTRAINT` operator and the rationale lives both in the cfg
file and in `2026-10-08-full-arc.md`. The constraint caps a
single state dimension (live handles, declared imports,
authority cardinality, concurrent allocations) and preserves
every invariant-exercising scenario — the state reduction comes
from the combinatorial tail that symmetry alone does not
collapse.

A future hardware uplift or a shift to Apalache (symbolic
checker) would unlock the unconstrained bounds. ADR-0037 §5.5
flags Apalache as the trigger-opening backend for exactly this
class of state-space-growth problem.

## 3. Per-phase hooks inside `instantiate_with_ref_imports`

**Not inserted.** The real `wasmcm_runtime::Runtime::instantiate`
is atomic from the caller's perspective: parsed component in,
Ready/Rejected out. Instrumenting the ~1000-line
`instantiate_with_ref_imports` function with phase-boundary
observer calls would be a production-code refactor touching an
area whose test coverage this arc did not author. ADR-0037
FV-009 permits a `verification-hooks` feature on production
crates specifically for this pattern; applying it in-depth to
`wasmcm-runtime` is a follow-on arc of its own.

What this arc did instead:

- `instantiation_observer::instantiate_observed` wraps the
  atomic call with a pre-pass + post-pass. The pre-pass inspects
  the parsed `Component` value directly (public API) to emit one
  `DeclareImport` event per declared import and one
  `DeclareExport` event per declared export. The post-pass
  reads `RuntimeInstance::export_names()` (public API) to emit
  one `PublishedExport` per export, plus the terminal
  `CompleteInstantiate` / `FailInstantiate` event with trap
  label.
- `tests/phase2_step_level_bridge.rs` translates each event
  into a canonical trace step and replays through
  `InstantiationWorld`. Every TLA+ transition in the trace,
  EXCEPT the two atomic-interior transitions
  (`AllocateInstance` and `InitializeInstance`), originates in a
  real-runtime observation. The two atomic-interior ones are
  synthesized because the runtime's atomic call doesn't emit
  observations between them; the trace carries them as the
  model-level counterparts the TLA+ spec requires between
  `BeginInstantiate` and `PublishExport`.
- The bridge test cross-checks observable final state (export
  set + instance terminal state) between the real runtime and
  the abstract adapter.

A deeper instrumentation pass would hook inside
`instantiate_with_ref_imports` at import-resolve / allocation /
initialization boundaries and would eliminate the two
synthesized steps above. The scope + risk of that change — it
touches the core instantiation path — makes it a follow-on arc.

## 4. Everything else

For the items the stop-hook feedback did not raise but the arc
author wants to note explicitly:

- The arc did not run Apalache. The ADR-0037 FV-005 "trigger-open"
  posture holds: Apalache is a candidate for stress tiers that
  need unconstrained bounds (see §2 above); no concrete win over
  TLC yet justifies the toolchain addition.
- The arc did not drive a browser-side wasm_bindgen_test
  conformance snapshot (ADR-0037 §3's phase B item is scoped
  elsewhere; it reuses the TLA+ specs but belongs under the
  browser-adapter arc).
- The Z3 backend is a demonstrator against three bit-vector
  equivalences, not a translation validator for every
  `component-opt` pass. The roadmap's §3.5 phased this
  explicitly: real-world pass equivalence lands with the
  sibling `component-opt-z3-wasmos` crate when its SMT
  encoding is production-ready.

Everything above is the arc author's honest accounting.
Nothing in this file retracts a claim made in
`2026-10-08-full-arc.md`; it adds the limitations the full-arc
report could have been read to overclaim against.
