# Release cadence coordination with wasm-cm

wit-js-bindgen structurally couples to `@tegmentum/wasm-cm` via the
crates `wasmcm-parser`, `wasmcm-types`, `wasmcm-canonical`, and
`wasmcm-ir`. This document decides how that coupling is versioned.

- Status: **Draft**.
- Referenced by: [`README.md`](../README.md),
  [`design.md`](design.md).

## The question

Three plausible cadence strategies:

1. **Head-tracking:** `Cargo.toml` pins wasm-cm crates by git rev
   (`branch = "main"` or a specific SHA). Every wasm-cm change is
   immediately visible; wit-js-bindgen keeps in lockstep at head.
2. **Tagged-release chase:** wit-js-bindgen pins wasm-cm crate
   versions to specific published tags. Follows the "wasm-cm 0.2.0"
   → "wit-js-bindgen 0.5.0 compatible with wasm-cm ^0.2" pattern.
3. **Versioned IR contract:** the IR format itself is versioned
   independently of wasm-cm crate versions. wit-js-bindgen declares
   which IR versions it accepts; wasm-cm declares which IR version
   it emits. Compatible pair works regardless of internal wasm-cm
   changes.

## Decision (draft): **head-tracking during pre-1.0, tagged-release from 1.0 onward**

Reasoning:

**During pre-1.0** (both projects), head-tracking is the honest
posture. wasm-cm is at Phase 0 with no implementation; its IR shape
will churn as Milestone 1 lands. wit-js-bindgen is scaffolded with
no code. Trying to freeze crate versions between projects before
either has a stable interface is pretend-stability — it forces
either false version bumps every time we change our minds or long
compatibility windows for interfaces nobody has stabilized on.

Concrete pre-1.0 rules:

- `Cargo.toml` pins wasm-cm crates by `git = "https://github.com/tegmentum/wasm-cm.git", branch = "main"` — always chase head.
- Both projects' CI runs the other project's smoke tests on every
  push so breakage surfaces immediately.
- When either project ships a breaking IR change, the other project
  fixes forward in the same day (or wasm-cm's PR is blocked until
  wit-js-bindgen's fix is ready).
- Neither project publishes to crates.io / npm during this window.

**From 1.0 onward**, tagged-release chase becomes primary:

- wasm-cm cuts semver-clean release tags. Its `wasmcm-*` crates
  publish to crates.io.
- wit-js-bindgen depends on `wasmcm-*` at a caret range
  (`wasmcm-canonical = "^1"`).
- Breaking IR changes require a wasm-cm major bump; wit-js-bindgen
  either follows in a matching major or supports both via a compat
  shim during a deprecation window.

## The versioned-IR-contract option

Option 3 (a versioned IR contract independent of crate versions) is
appealing but premature. Rationale to defer:

- It only pays off with multiple independent implementations of
  wasm-cm's crates. Today there is one implementation of each; a
  version-contract layer would be pure overhead.
- The IR shape is exactly the surface currently being designed
  ([wasm-cm ADR-003](https://github.com/tegmentum/wasm-cm/blob/main/docs/decisions/ADR-003-component-ir.md)).
  Stabilizing a versioned wire format before the format itself is
  proven would freeze mistakes.
- If Option 3 becomes worth adopting later — for example, if a
  non-Rust bindgen wants to consume wasm-cm's IR — introducing a
  version header at that point is straightforward. It doesn't have
  to exist from the start.

## Consequences of the pre-1.0 head-tracking choice

Explicit tradeoffs the team accepts under this policy:

- **CI turns red across two repos when wasm-cm breaks the IR.** By
  design. The alternative is silently accepted drift.
- **Contributors need both repos checked out for meaningful work
  on the coupling.** Documented in the READMEs.
- **`cargo update` in wit-js-bindgen pulls a fresh wasm-cm HEAD.**
  Reproducibility comes from checking in `Cargo.lock`, not from
  version pinning.
- **No consumer of wit-js-bindgen can pin a stable version until
  1.0.** Consumers who want stability early either wait or vendor
  their own snapshot.

## Signal for moving to 1.0

Both projects converge on 1.0 when:

- wasm-cm has shipped Milestone 3 (execution) with the IR
  format proved stable across a full component-model surface.
- wit-js-bindgen has passed contract tests for every WIT type kind
  (primitives, records, variants, options, results, enums, flags,
  lists, tuples, resources, futures, streams).
- At least one downstream consumer (`wasmos-host-js`) has migrated
  from the current jco-emitted glue to generated bindings and stayed
  green for a full release cycle.

Until then, both stay at 0.x, both track head.

## References

- [wasm-cm ADR-003 — Component IR](https://github.com/tegmentum/wasm-cm/blob/main/docs/decisions/ADR-003-component-ir.md)
- [`design.md`](design.md) — scope and coupling rationale.
