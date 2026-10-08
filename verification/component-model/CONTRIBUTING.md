# Contributing to component-model verification

**Parent:** ADR-0037 (`docs/adr/ADR-0037-formal-verification-architecture.md`).
**Roadmap:** `docs/design/formal-verification-roadmap.md`.

This file is the operator's guide to extending the verification tree.
If you need to add a new contract, invariant, model mutant, or
implementation mutant, you are in the right place.

## 1. Adding a new contract

A contract is a (markdown explanation + TLA+ spec + manifest + Rust
replay adapter) tuple. All four parts must land together — a TLA+
spec without a Rust adapter is a loose end, and vice versa.

**Checklist:**

1. Write `contracts/<name>.md` using
   `contracts/observations.md` + `contracts/resources.md` as
   references. Enumerate: implementation surface, abstract state,
   transitions, invariants (I1…In), assumptions, verification tiers,
   known limitations.
2. Write `tla/<Name>.tla`. Use `INSTANCE Common` for shared
   operators. Every invariant you introduce in the contract
   **must** appear in the module as a top-level operator with the
   same name — the manifest loader resolves names against the
   module.
3. Write `tla/<Name>.{small,medium,stress}.cfg`. Start with `small`
   (2–3 of each identity kind); grow the universe only when the
   model's coverage demands it.
4. Write `manifests/<name>.yaml` referencing the spec, the three
   cfg files, every declared property, every named assumption, the
   implementation crate + Cargo.toml path, and the adapter id.
5. If the contract has a corresponding Rust replay adapter, add a
   module under `crates/cm-verification/src/` and register it in
   `cli::replay_trace`'s match arm. If the contract is model-only
   (no Rust adapter yet), say so in `contracts/<name>.md` §Known
   limitations.
6. Run `cargo test -p cm-verification`. The manifest validation
   will fail loudly if any property name doesn't resolve.

**Observation envelope rule.** `contracts/observations.md` is the
single source of truth for what counts as observable. Do not expand
the envelope inside a contract document — if you need a new
observation category, update `observations.md` first and justify
the addition.

## 2. Adding a new invariant to an existing contract

Every new invariant must come with:

- The invariant itself, defined in `tla/<Name>.tla` as a top-level
  operator.
- An entry in the contract's `properties.safety` or
  `properties.liveness` manifest field.
- **A matching model mutant.** The whole point of mutation testing
  is to catch vacuous invariants. If your invariant can't be broken
  by a deliberate model mutation, it probably doesn't constrain
  anything. See §3.
- **A matching implementation mutant (if the invariant maps to a
  Rust check).** See §4.

A mutant-free invariant is reviewer-flagged. The reviewer may waive
the rule for an invariant that is purely structural (e.g. a `TypeOK`
derivative), but a counterexample must be documented in the
contract.

## 3. Adding a model mutant

A mutant is a `.tla` file alongside the base module that INSTANCEs
the base, overrides exactly one transition with a buggy version,
and expects TLC to produce an invariant violation.

**Steps:**

1. Create `tla/<Name>_<Defect>.tla`. Use the pattern from
   `tla/ResourceLifecycle_UseAfterDrop.tla`:
   - `Base == INSTANCE <Name>` to inherit shared state + helpers.
   - Alias every invariant via `Base!X`.
   - Define a `*_Buggy` version of the one transition under test.
   - Build a `Next` that uses `Base!*` for every unmutated transition
     and the `*_Buggy` version for the mutated one.
2. Create `tla/<Name>_<Defect>.cfg` with the SAME universe bounds
   as the base's `small` cfg.
3. Comment at the top of the mutant: the expected violated invariant.
4. `./verification/component-model/tools/run-mutants.sh` iterates
   automatically — nothing else to wire.

**Naming.** Use the defect's effect, not the fix. Prefer
`BorrowOutlivesScope` over `MissingEndScopeGuard`.

## 4. Adding an implementation mutant

Implementation mutants live behind the `verification-mutants` feature
on `wasmcm-*` crates. The feature is additive and inert at
`MutationMode::None`.

**Steps:**

1. In the production crate, add a variant to its `MutationMode`
   enum (see `wasm-cm/crates/wasmcm-resources/src/lib.rs` for the
   pattern).
2. Guard the single buggy branch with
   `#[cfg(feature = "verification-mutants")]` and a `matches!`
   check that defaults to the correct behavior when the feature
   is OFF.
3. Add an integration test in
   `crates/cm-verification/tests/implementation_mutants.rs`:
   - Baseline (`MutationMode::None`) must pass the trace.
   - Mutant must fail the trace with `ReplayFailure::Mismatch` at
     the predicted step.
4. If the mutant needs a specific trace shape (e.g. slot recycling
   for `SkipGenerationBump`), add a hand-authored fixture under
   `fixtures/hand-authored/` and register it in the manifest.

## 5. Running verification locally

```bash
# One-time: install TLA+ toolchain.
./verification/component-model/tools/install.sh

# Fast path (always available, no toolchain needed):
cargo test -p cm-verification --locked

# Full path (toolchain required):
cargo test -p cm-verification --locked
java -XX:+UseParallelGC \
     -cp verification/component-model/tools/_install/tla2tools.jar \
     tlc2.TLC \
     -config verification/component-model/tla/<Name>.small.cfg \
     verification/component-model/tla/<Name>.tla

# Mutant detection suite:
./verification/component-model/tools/run-mutants.sh

# Extract a counterexample into a canonical trace:
cargo run -p cm-verification -- cm counterexample \
    tla/<Name>_<Defect>.tla tla/<Name>_<Defect>.cfg

# Render the latest run's report:
cargo run -p cm-verification -- cm report
```

## 6. The FV-009 rule — do not weaken it

**No production crate may depend on `cm-verification`.** This is
mechanically enforced by `runtime/dep-check/tests/fv009_enforce.rs`:
if your PR adds a Normal/Build edge from any production crate to
`cm-verification`, CI blocks here.

The correct response is one of:

- Move the shared type into the production crate itself as pure
  metadata (ADR-0038 pattern — `component-opt::VerificationContract`
  is defined in `component-opt`, read by `cm-verification`).
- Make the edge a `[dev-dependencies]` entry if the consumer is a
  test-only consumer.

Never relax the rule by adding to the allowlist.

## 7. When to open a follow-on ADR

The verification roadmap tracks slices as implementation work in
`docs/design/formal-verification-roadmap.md`. A new ADR is required
only when:

- A new architectural invariant is introduced (e.g. a new
  verification-status variant, a new pass-contract field).
- A new runtime dependency crosses the FV-009 boundary.
- The orchestrator's output format breaks evidence-bundle
  consumers.

A new TLA+ model, a new mutant, or a new contract markdown file is
NOT an ADR trigger — it belongs in the roadmap's slice tracking.
