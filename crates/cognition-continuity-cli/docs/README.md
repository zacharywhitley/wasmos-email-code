# cognition-continuity-cli — wire-contract docs

The `cognition-continuity` CLI has two verbs — `handoff` and
`serve` — that print a `HandoffAck` JSON object at the end of
their round-trip. The shape is identical between the two verbs
(handoff prints what the destination told it, serve prints what
it just sent back), so downstream tooling that consumes either
uses the same parser.

## Schemas

- **[ack-json-schema.md](ack-json-schema.md)** —
  `HandoffAck` wire shape (activated + rejected variants),
  field reference, exit-code tables for both verbs,
  versioning stance.

## Machine-readable JSON Schema

Alongside the prose doc, the ack shape ships a JSON Schema
(draft 2020-12) under `schemas/`. Downstream tooling — VS
Code extensions, CI gates, TypeScript / Python clients,
JSON Schema validators — can consume it directly instead
of parsing the prose table.

- `schemas/ack.schema.json` — externally-tagged
  `oneOf` covering both activated and rejected variants.

Generated from the local `AckReport` type via `schemars`.
To regenerate after a Rust struct change:

```sh
cargo run --example gen_schemas -p cognition-continuity-cli
```

`tests/json_schema_drift.rs` fails if the committed file
doesn't match a fresh regeneration. AckReport is kept
local rather than derived upstream on
`wasm_continuity_transport::HandoffAck` to avoid a cross-
repo dep bump; the shape stays in sync with what the CLI
actually prints via the existing ack drift guard
(`tests/ack_schema_doc.rs`).

## Versioning

Field surfaces are treated as promises. Additions land as new
keys; renames, removals, and type changes are called out in
this crate's CHANGELOG and gated behind a new CLI flag so
existing gates keep working.

## Drift guards

- `tests/ack_schema_doc.rs` — parses the doc's Field reference
  table and spawns real serve+handoff round-trips to prove
  every emitted key is documented and every documented
  discriminant-mandatory key is emitted.
- `tests/verbs.rs` — round-trip happy paths (serve accept,
  serve reject, --help lists verbs).
- `tests/argv_edges.rs` — argv / exit-code / stdin edge cases
  that the happy-path suite doesn't cover.

Run them all at once from the workspace root:

```sh
scripts/verify-docs.sh
```

The sibling `xet-wasm/scripts/verify-docs.sh` runs the
cognitionc-side drift guards (verify + pack/inspect/lock/
unpack).

## Producer

`crates/cognition-continuity-cli/src/main.rs` — both
`cmd_handoff` and `cmd_serve` hand-build a `serde_json::json!`
value with the fields the doc names and print it via
`serde_json::to_string_pretty`. The underlying enum comes
from `wasm_continuity_transport::HandoffAck`.
