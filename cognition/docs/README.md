# cognition — wire-contract docs

Every crate in this workspace that speaks a public wire
format keeps its schema docs under its own `docs/`
subdirectory. This page is the top-level index — start here
if you want to consume a workspace artifact from outside
the tree without grepping.

This repo also has a much larger body of spec-and-design
documents under `docs/spec/`. Those describe protocols and
architectures; this file catalogs the JSON / TOML wire
shapes that consumer tooling actually parses.

## Per-crate wire schemas

- **[cognition-continuity-cli](../crates/cognition-continuity-cli/docs/README.md)**
  — the inference-continuity ops CLI. Prose schema for the
  HandoffAck JSON + a machine-readable JSON Schema
  (`schemas/ack.schema.json`).

- **[cognition-continuity](../crates/cognition-continuity/docs/README.md)**
  — the bridge library the CLI wraps. Its own wire surface
  is the `ContinuityEnvelope` sealed by `wasm-continuity`
  upstream; the README points at the consumer wire
  contracts + design spec.

## Rendered as a single HTML page

For a browsable single-page view of the wire-contract docs
(sticky TOC, searchable via Ctrl+F), open
[`index.html`](index.html). Rebuild from the current
Markdown after any change:

```sh
scripts/build-docs-html.sh
```

The output is a single self-contained file — the Markdown
is inlined + rendered client-side via marked.js from cdnjs.
Scoped tightly to workspace-root `docs/README.md` + per-
crate `docs/*.md`; the larger `docs/spec/` architectural
tree stays out.

## Drift guards

Every schema doc has a matching drift-guard test that
parses the doc and cross-checks it against the code /
serialization it describes. Run them all together:

```sh
scripts/verify-docs.sh
```

The script is wired into CI's `test` job — any PR that
renames a Rust field without updating the doc (or the
other way around) fails the gate.

## Related repos

- **[xet-wasm](https://github.com/tegmentum/xet-wasm)** —
  sibling workspace hosting the CMP packaging tool
  (`cognitionc`) and the manifest / lockfile / distribution
  crates. Its own wire-contract docs live under its
  `docs/README.md` and cover four schemas
  (manifest-toml, lockfile-toml, verify-json, cli-json).

  A cross-repo worked-example tutorial covering
  shell/jq, Python + jsonschema, and TypeScript
  consumers of the wire contracts lives at
  `xet-wasm/docs/consuming-schemas.md`.

- **[wasm-continuity](https://github.com/tegmentum/wasm-continuity)** —
  the substrate hosting the `ContinuityEnvelope` type
  cognition-continuity re-exports. Ships
  `crates/wasm-continuity/docs/schemas/envelope.schema.json`
  for the on-wire envelope shape.

## Larger design corpus

- **[docs/spec/](spec/)** — architectural specs and design
  documents. Not consumer wire schemas — those live under
  the per-crate `docs/` directories above.

## Adding a new schema

1. Write the schema doc under the appropriate crate's
   `docs/` directory using the same Field reference table
   format as the existing docs.
2. Add a drift-guard test that parses the table, runs the
   producer, and cross-checks the two.
3. Register the test in `scripts/verify-docs.sh`.
4. Link the schema doc from the crate's `docs/README.md`.
5. Link the crate's `docs/README.md` from this file if
   it's the crate's first schema.
