# Component-Opt Migration (Phase 18 of the roadmap)

**Status:** Design (Phase 18 of `docs/design/component-opt-roadmap.md`)
**Scope:** retire `crates/wasmos-component-opt/` in favor of the new
`component-ir` / `component-middle` / `component-backend` /
`component-compose` / `component-opt` / `wasmos-component` /
`wasmos-componentc` chain.
**Depends on:** roadmap Phases 2, 4, 5, 7 (feature parity floor).

---

## 1. Why

The legacy `wasmos-component-opt` crate is a single-IR optimizer. The
new chain is a two-IR compiler with explicit solver-guided + zero-copy
subsystems. Both coexist today — the new chain has NOT modified a
single file in the legacy crate — which is deliberate: Phase 18 is the
only phase that mutates the legacy source tree.

Retiring the legacy crate when the new chain delivers feature parity
avoids ongoing double-maintenance (bugs fixed in both, test fixtures
duplicated, deps duplicated, downstream consumers getting conflicting
guidance).

## 2. Feature parity floor

The migration can begin once the new chain delivers **every capability
the legacy crate currently ships**. The table below enumerates the
legacy surface area as of 2026-10-07 and maps each to its replacement.

| Legacy capability | Legacy module | New crate | Status |
|---|---|---|---|
| Decode `.wasm` → IR | `src/reader/` | `component-frontend::binary` | **Done** (Phase 1) |
| Component Model type decoding | `src/reader/types.rs` | `component-frontend::binary::types` | **Done** (Phase 1) |
| Emit IR → `.wasm` | `src/writer/` | `component-backend::emit` | **Done** (Phase 2.3; byte-identical pass-through for unedited inputs) |
| wasmparser validator round-trip | `src/writer/` + tests | `component-backend/tests/round_trip.rs` | **Done** (Phase 2.4; 10/10 corpus fixtures) |
| CLI `component-opt dump-ir` | `src/main.rs` | `wasmos-componentc dump-csir` | **Done** (Phase 1) |
| CLI `component-opt emit` | `src/main.rs` | `wasmos-componentc emit-wasm` | **Done** (Phase 2.5) |
| Composition (WAC) | n/a — uses `wasmos-compose` | `component-compose` | **Done** (Phase 3; wac-lite subset) |
| Pass manager | `src/passes/mod.rs` | `component-opt::pipeline` | **Done** (Phase 4) |
| Analysis manager | `src/passes/*_analysis.rs` | `component-opt::analysis` | **Done** (Phase 4.1) |
| Alias canonicalization | `src/passes/alias.rs` | `component-opt::passes::alias_canonicalize` | **Done** (Phase 4.3) |
| Dead-component elimination | `src/passes/dce.rs` | `component-opt::passes::dead_component` | **Done — reports-only; arena-GC pending** (Phase 4.4) |
| Dead-import / dead-export elim | `src/passes/dead_imports.rs` | `component-opt::passes::dead_port` | **Done — reports-only; arena-GC pending** (Phase 4.5) |
| Binding canonicalization | `src/passes/bindings.rs` | `component-opt::passes::binding_canonicalize` | **Done** (Phase 4.6) |
| Trivial adapter elimination | `src/passes/adapter_elim.rs` | `component-opt::passes::trivial_adapter_elim` | **Done — reports-only; arena-GC pending** (Phase 4.7) |
| `-O0..-O3/-Oz` levels | `src/facade.rs` | `component-opt::pipeline::OptLevel` | **Done** (Phase 4.2) |
| `--verify-each` | `src/facade.rs` | `component-opt::pipeline::PipelineOptions::verify_each` | **Done** (Phase 4.8) |
| `--explain` remarks | `src/facade.rs` | `component-opt::explain` | **Done** (Phase 4.9) |
| Lift/lower round-trip elim | `src/canonical/round_trip.rs` | `component-opt::canonical::LiftLowerRoundTripElim` | **Done — reports-only** (Phase 5.1) |
| Scalar forwarding | n/a | `component-opt::canonical::ScalarForwarding` | **Done — reports-only** (Phase 5.2) |
| Adapter fusion | `src/fusion/` | `component-opt::canonical::AdapterFusion` | **Done — reports-only** (Phase 5.3) |
| Capability analysis | `src/capabilities/` | `wasmos-component::authority` | **Done** (Phase 7.2) |
| Policy barrier recognition | n/a | `wasmos-component::boundary` | **Done** (Phase 7.3) |
| Capability minimization | `src/capabilities/minimize.rs` | `wasmos-component::CapabilityMinimizationPass` | **Done — reports-only** (Phase 7.4) |
| Metabolix policy selection | `src/metabolix/` | *(not ported)* | **Deliberate — moved to a solver profile in Phase 11** |
| Binaryen core-module opt | `src/core_opt/binaryen.rs` | *(not ported)* | **Deferred — Phase 2.3 ships a byte-identical pass-through; a future `component-core-opt` crate can host Binaryen when the use-case materializes** |
| `--dump-ir` / `--survey` | `src/survey/`, `src/inspect/` | `wasmos-componentc dump-csir` | **Done** (Phase 1) |
| wasm-smith fuzz smoke | `tests/fuzz_smoke.rs` | *(scaffold pending workspace dep)* | **Deferred — Phase 17.5** |

**Three deliberate gaps:**

1. **Metabolix policy selection** — the legacy crate hardcodes a tiny
   policy; the new chain subsumes this via `OptimizationProfile` +
   solver objectives. No functional loss, more flexible model.
2. **Binaryen core-module optimizer** — core-wasm instruction-level
   optimization is **explicitly out of scope** for the new chain
   (roadmap §16 non-goal). If a workload needs it, add a sibling
   `component-core-opt` crate that pipes a core module through the
   Binaryen wasm component after `component-backend` emission.
3. **`wasm-smith` fuzz smoke** — scaffolded in Phase 17.5, lands when
   the workspace adds `wasm-smith` as a dev dep.

Everything else — the user-visible surface — is at parity *now*.

## 3. Migration plan

### Slice 18.1 — Audit (done by this doc)

The table in §2 is the audit. Every capability maps to a new crate or
to a deliberate scope decision. No surprises.

### Slice 18.2 — Compat shim (optional)

A thin binary `wasmos-component-opt` whose only job is to dispatch its
CLI flags to `wasmos-componentc` with the equivalent arguments. Keeps
downstream scripts working through a deprecation window.

```rust
// crates/wasmos-component-opt-shim/src/main.rs
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    // Map legacy flags to the new CLI, then exec `wasmos-componentc`.
    //   component-opt dump-ir X      → wasmos-componentc dump-csir X
    //   component-opt emit X -o Y    → wasmos-componentc emit-wasm X -o Y
    //   component-opt optimize X --O2 → wasmos-componentc optimize X --opt-level O2
    // ...
}
```

The shim is **optional** — if no downstream pipeline depends on the
legacy binary name, skip the shim and go straight to §18.3.

### Slice 18.3 — Downstream migration

Enumerate every path-dep of `wasmos-component-opt` in the workspace:

```sh
grep -lR 'wasmos-component-opt' crates/ examples/ runtime/ \
  --include=Cargo.toml
```

For each hit, replace the dep with the equivalent new crate:
- `wasmos-component-opt::ir::*` → `component-ir`
- `wasmos-component-opt::reader::*` → `component-frontend`
- `wasmos-component-opt::writer::*` → `component-backend`
- `wasmos-component-opt::passes::*` → `component-opt`

Rebuild the workspace; run each affected crate's test suite; land
each migration as its own Conventional-Commits commit (`refactor(X):
migrate to component-ir`).

### Slice 18.4 — Removal

Once no workspace crate references `wasmos-component-opt`:

```sh
rm -rf crates/wasmos-component-opt
```

Update the workspace manifest if the glob doesn't already pick up the
new crates (today it does: `members = ["crates/*", ...]`, so no
`Cargo.toml` edit is needed on removal).

Final `cargo test --workspace` must be green. The acceptance criteria
from the roadmap §12 then hold:

- No workspace crate references `wasmos-component-opt`.
- Every downstream pipeline that used it now uses `wasmos-componentc`
  and produces equivalent or improved output.
- Full regression suite green.

## 4. When to execute

Phase 18 should NOT be executed until:

1. The reports-only passes (Phase 4.4 / 4.5 / 4.7 / 5.1 / 5.2 / 5.3 /
   7.4) have been upgraded to real rewrites, OR the downstream
   consumers are confirmed not to depend on actual arena-GC today.
2. The feature parity table in §2 has no "pending" rows left for
   capabilities the downstream relies on.
3. A soft-landing announcement has been made at least one release
   cycle before removal.

Until then, both chains coexist. The new chain's `wasmos-componentc`
is the forward-looking entry point; `wasmos-component-opt` is in
maintenance only.

## 5. Risk register (migration-specific)

| Risk | Mitigation |
|---|---|
| A downstream consumer path-deps a specific `wasmos-component-opt::ir::*` type that has no exact structural equivalent in `component-ir` | Add a `wasmos-component-opt-compat` shim crate that re-exports the equivalent types under the old names; let it live one release cycle. |
| A legacy pass produced wasm bytes that depended on a specific `wasm-encoder` emission detail (e.g. section ordering) | Phase 2.4 round-trip + Phase 17.4 differential canonical-ABI oracle catch this before migration lands. |
| Metabolix consumers assume the legacy policy model | Document the move to `OptimizationProfile` in release notes; provide a 1:1 example mapping in the migration doc. |
| Binaryen consumers need a replacement | Point them at the deferred `component-core-opt` crate; keep the legacy crate's `binaryen-component` feature available via the compat shim until then. |

## 6. Non-goals (migration)

- No wholesale rewrite of downstream crates — only their `use ...::*`
  imports change. Logic stays the same.
- No change to the CLI output format of either tool during the overlap
  window.
- No change to the WIT type system, canonical ABI shape, or Component
  Model wire format.
