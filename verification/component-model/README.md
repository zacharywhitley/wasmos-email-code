# Component Model verification artifacts

This tree holds the formal-verification sources, manifests, fixtures,
and evidence bundles for `wasm-cm`. The architectural decisions are
in [`docs/adr/ADR-0037-formal-verification-architecture.md`](../../docs/adr/ADR-0037-formal-verification-architecture.md).

**Not a runtime subsystem.** Nothing here ships. The Rust orchestrator
is `crates/cm-verification/`; production crates MUST NOT depend on it.

## Layout

| Path            | What lives here                                                                             |
| --------------- | ------------------------------------------------------------------------------------------- |
| `contracts/`    | Human-readable semantic contracts — one per formally verified domain. Markdown.             |
| `tla/`          | TLA+ specifications and `.cfg` configurations.                                              |
| `smt/`          | Z3/SMT problems. Empty until FV-WP11 lands.                                                 |
| `manifests/`    | YAML manifests binding each contract to its spec, configuration, properties, and adapter.   |
| `fixtures/`     | Replayable traces. `hand-authored/` is handwritten, `generated/` is checker-emitted, `regressions/` holds minimized counterexamples. |
| `tools/`        | Toolchain pin (`toolchain.json`) and the opt-in installer (`install.sh`).                   |
| `reports/`      | Evidence bundles from verification runs. Gitignored.                                        |

## Running a verification pass

```bash
# One-time: install the pinned TLA+/TLC/Z3 toolchain locally.
./verification/component-model/tools/install.sh

# List known contracts and configurations.
cargo run -p cm-verification -- cm list

# Validate manifest schema (fast; always available).
cargo run -p cm-verification -- cm list --strict

# Run model-check + replay for one contract (requires toolchain).
cargo run -p cm-verification -- cm check resource-lifecycle --config small

# Replay a canonical trace against wasmcm-resources.
cargo run -p cm-verification -- cm replay fixtures/hand-authored/<trace>.json
```

See `docs/adr/ADR-0037` §Scope for what is in-scope right now (FV-1
Resource Semantics) and what is deferred.

## Reporting rules

Terminology from the design is binding (§17.2):

- **Passed bounded verification** — no violation found inside the
  checked model and configuration.
- **Proven within formal model** — a proof obligation discharged under
  the stated semantics and assumptions.
- **Implementation conformance tested** — concrete execution matched
  the model on replayed traces.
- **Differential agreement** — tested executions agreed with the
  reference adapter under the comparison policy.

None of these automatically means `wasm-cm` is formally verified.
Evidence bundles in `reports/` preserve the distinction per run.
