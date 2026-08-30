# Peer-repo coordination messages

Drafts for the coordination the ADR-0029 workstream needs after
the WAMR MVP arc + wasmos-side landing (2026-08-30). Each
message is written for a specific team + can be sent as-is
(after light adjustment for tone / greeting).

Recipient list:

- [ducklink](./ducklink.md) — three migrations (`ExtensionStoreState`,
  `DotcmdState`, sqlink async) waiting on their schedule.
- [girder](./girder.md) — consumer refactor per the girder
  migration guide.
- [wasm-cm](./wasm-cm.md) — D1 wasmos-backed provider (~7-9
  sessions on their side).
- [tvm-wasm](./tvm-wasm.md) — D2 in-place rewrite (~6-8
  sessions on their side + ~2-3 on girder-side pickup).
- [wasm-continuity](./wasm-continuity.md) — D1 chosen +
  Session 1 landed; Session 4 timing coordination when
  they're ready to build `-preemption-wasmos`. (Historical
  asks — D1-vs-D3 decision, wasmtime 47→48 bump — both
  resolved; the message preserves the annotations.)
- [operator](./operator-publish.md) — crates.io publish
  coordination + version-pin switch guidance.

## Shared context

Every migration below is designed + wasmos-side complete.
Zero blockers on wasmos's side; each runs on the respective
team's schedule.

The **coordination discipline that matters** — after any
migration touches the `[patch]` block target between wasmos
and a peer repo, run `cargo check --workspace` on wasmos AND
each downstream consumer. Skipping this is what caused
the three coordination breaks documented in
`state-of-the-abstraction.md`. Publishing to crates.io
(`operator-publish.md`) fixes this long-term by replacing
git-rev pins with semver version pins.

## Verification the recipients can run locally

Every recipe below runs on any developer machine (no external
toolchain unless noted):

- `just conform-runtime-abstraction` — LTS + edge + differential.
- `just conform-runtime-abstraction-e2e` — cross-repo dlopen
  end-to-end (needs sibling checkouts of
  webassembly-component-orchestration + ducklink).
- `just conform-runtime-abstraction-wamr-sdk` — WAMR SDK-on
  variant (needs CMake + clang).
- `just conform-runtime-abstraction-all` — the load-bearing
  gate (workspace check + local conformance + cross-repo e2e).
