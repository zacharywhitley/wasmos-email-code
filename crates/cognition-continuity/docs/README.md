# cognition-continuity — wire-contract docs

This crate is the bridge library that wires
`cognition_llm::Session` to `wasm_continuity`'s freeze /
hydrate substrate. It ships the Rust types that back a
mid-flight inference handoff — `SourceBridge`,
`DestinationBridge`, `ContinuityEnvelope`,
`CognitionSessionState` — but its own wire surface is the
`ContinuityEnvelope` sealed by `wasm_continuity` upstream,
not a JSON / TOML shape this crate defines.

The consumer-facing wire contract lives on top: the CLI
that ships envelopes over HTTP. Everything an integrator
usually parses is documented there.

## Consumer wire contracts

- **[cognition-continuity-cli — ack schema](../../cognition-continuity-cli/docs/README.md)** —
  the HandoffAck JSON both `cognition-continuity handoff`
  and `cognition-continuity serve` print. Prose schema
  + machine-readable JSON Schema.

## Machine-readable JSON Schema

The `ContinuityEnvelope` shape itself is authored in
`wasm-continuity` (a separate repo) — the schema lives
there, alongside the type:

- `~/git/wasm-continuity/crates/wasm-continuity/docs/schemas/envelope.schema.json`

This crate re-exports the type unchanged, so an integrator
parsing an envelope uses that JSON Schema directly.

`cognition-continuity` does NOT ship a `JsonSchema` derive
today — no CLI report exposes its types verbatim; the CLI
projects state into local shapes that DO carry
`JsonSchema` (see `cognition-continuity-cli::AckReport`).

## Design + spec

- **`docs/spec/cognition-inference-continuity.md`** — the
  authoritative design + phase plan. Lives at the repo
  root under `docs/spec/`, alongside the rest of the
  architectural corpus.
