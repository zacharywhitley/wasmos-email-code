# cm-verification fuzz targets (Phase 6.2)

This directory holds `cargo-fuzz` targets for the orchestrator.
Fuzzing is COMPLEMENTARY to formal verification — it stress-tests
the orchestrator's own parsing + state machines against malformed
inputs, not the production WasmOS crates.

Currently defined (placeholders — enable via `cargo install cargo-fuzz`
and `cargo fuzz init` when first exercising):

- `fuzz_trace_schema` — Fuzz the canonical-trace JSON parser.
  Input: arbitrary bytes. Pass: parser rejects cleanly or
  round-trips through serde without panicking.
- `fuzz_resource_replay` — Fuzz the resource-lifecycle replay
  state machine with a generated sequence of operations. Pass: no
  unwrap panic; every outcome falls in `{Succeeded, Rejected(known_trap)}`.
- `fuzz_instantiation_replay` — Same as above for the
  component-instantiation adapter.

Not wired into the default CI tier because `cargo-fuzz` requires
nightly and a dedicated target directory. The nightly tier is the
appropriate home when the targets land in a follow-on.
