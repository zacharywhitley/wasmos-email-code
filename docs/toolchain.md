# Toolchain

Pinned tool versions for reproducible builds and fixture regeneration.
The `justfile` and CI invoke these versions verbatim; local dev should
match.

## Rust

Pinned in [`rust-toolchain.toml`](../rust-toolchain.toml). Uses the
`stable` channel with `clippy` and `rustfmt` components.

Minimum supported Rust version is whatever the pinned `wasmparser`
requires (v0.254 wants Rust 1.85+). We do not pin an MSRV separately.

## `wasm-tools`

Required for:

- Regenerating fixtures under `tests/fixtures/*/component.wasm` from
  hand-authored `source.wat` (via `just regenerate-fixtures`).
- Building the WIT-pipeline fixtures under `tests/conformance/large/`
  via `wasm-tools component embed` + `wasm-tools component new`.

Pinned version: **`0.254`** (matches the `wasmparser` crate in
`Cargo.toml [workspace.dependencies]`). Install:

```
cargo install wasm-tools --version ^0.254 --locked
```

The `just regenerate-fixtures` recipe currently only checks presence;
run `wasm-tools --version` after install to confirm you have a
compatible release.

## Wasmtime (differential oracle)

Milestones 3+ compare WasmCM's execution against Wasmtime's native
Component Model execution as the correctness oracle
(see [`decisions/ADR-003-component-ir.md`](decisions/ADR-003-component-ir.md)
context and plan §23). For Milestone 1 (parse + validate only), the
oracle is `wasmparser::Validator`, which is the same code Wasmtime and
`wasm-tools validate` use internally — so M1 does not require a
Wasmtime install.

When Wasmtime is pulled in (Milestone 3), pin here.

## Endive (target runtime)

Endive lives at `~/git/endive` (JVM-native, Maven build). WasmCM's
Endive adapter is Java and lives at `adapters/endive/` — not part of
the Cargo workspace. Not required until Milestone 8. Endive's build
requires JDK 11+ and Maven; see the Endive repo's `AGENT.md`.

## Corpus

External Component Model corpora used by the differential harness live
under `tests/corpus/` and are **gitignored + derived**. Populate them
locally with:

```
just fetch-corpus
```

The recipe:

- Shallow-clones `bytecodealliance/wasm-tools` and
  `bytecodealliance/wasmtime` into `target/corpus/upstream/` (git depth
  1, idempotent — re-runs skip existing clones).
- Extracts every `.wast` under
  `target/corpus/upstream/wasm-tools/tests/cli/component-model/` via
  `wasm-tools json-from-wast`, dropping the positive modules into
  `tests/corpus/wasm-tools/<basename>/*.wasm` and the negatives from
  `assert_invalid` / `assert_malformed` / `assert_unlinkable` into
  `tests/corpus/wasm-tools/<basename>/expect-reject/*.wasm`. A per-file
  `manifest.json` is kept alongside so the mapping stays auditable.
  `.wat`-only (non-binary) cases are skipped by design.
- Mirrors `target/corpus/upstream/wasmtime/crates/wit-component/tests/components/`
  under `tests/corpus/wasmtime/`, preserving relative paths.
- Prints a summary (accept + expect-reject counts per source, plus any
  `.wast` inputs `json-from-wast` declined).

Requires `wasm-tools`, `git`, and `python3` on `PATH`. Missing tools
exit non-zero with a clear message; network failures propagate the
`git clone` error.

The `tests/corpus/` and `target/corpus/` trees are large and derived —
don't commit them (see `.gitignore`).

## Optional

- **`componentize-py`** — for the `tests/conformance/large/` corpus
  entry `12-wasi-hello-adapter`. Kept out of default CI; invoked from
  a `just fixtures-heavy` recipe (planned).
