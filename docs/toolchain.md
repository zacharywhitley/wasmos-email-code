# Toolchain

Pinned tool versions for reproducible builds and fixture regeneration.
The `justfile` and CI invoke these versions verbatim; local dev should
match.

## Rust

Pinned in [`rust-toolchain.toml`](../rust-toolchain.toml). Uses the
`stable` channel with `clippy` and `rustfmt` components.

Minimum supported Rust version is whatever the pinned `wasmparser`
requires (v0.254 wants Rust 1.85+). We do not pin an MSRV separately.

The `wasmcm-runtime-guest` deterministic-build receipts
(`EXPECTED_TASK36_SHA` / `PRE_WASM_OPT_SHA` in
`crates/wasmcm-runtime-guest/tests/componentize.rs`) were last
refreshed on **rustc 1.97.1 stable (release 2026-07-14)**. Different
rustc patch versions on the `stable` channel occasionally shift
codegen enough to drift the receipt; if `guest_blob_sha_matches_task36_receipt`
now warns (soft-skip) on your machine, check that your rustc matches
this baseline before regenerating the receipt.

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

## `wasm-opt` (Binaryen)

Required for:

- The canonical `just build-runtime-guest` recipe, which pipes
  `cargo build --release` output through `wasm-opt` (M11 blob-shrink
  initiative — see the `[profile.release]` block in the workspace
  `Cargo.toml`).

Pinned version: **Binaryen `^131`** (`wasm-opt version 131`, from the
2026-08-18 receipt refresh). Install via the Binaryen release you
prefer — Homebrew (`brew install binaryen`) picks up the latest
release; if that outpaces the pin, download a specific release from
<https://github.com/WebAssembly/binaryen/releases>.

Toolchain drift on this pin will shift the deterministic post-wasm-opt
SHAs receipted in
`crates/wasmcm-runtime-guest/tests/componentize.rs`. The
`guest_blob_sha_matches_task36_receipt` test soft-skips (prints an
`eprintln!` diagnostic + returns) on a drift rather than hard-failing,
so an out-of-pin contributor sees a clear "your toolchain produces SHA
X, receipt is Y" message instead of red CI. Refreshing the receipt
requires a canonical build on the pinned toolchain.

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
- Runs `git submodule update --init --depth 1 tests/spec_testsuite`
  inside the wasmtime clone so the WebAssembly `spec_testsuite`
  submodule is populated (per wasmtime's own contributing-testing
  docs). The differential test `spec_core_wast_agrees` requires this
  and SKIPs cleanly if the directory is missing or empty.
- Extracts every `.wast` under
  `target/corpus/upstream/wasm-tools/tests/cli/component-model/` via
  `wasm-tools json-from-wast`, dropping the positive modules into
  `tests/corpus/wasm-tools/<basename>/*.wasm` and the negatives from
  `assert_invalid` / `assert_malformed` / `assert_unlinkable` into
  `tests/corpus/wasm-tools/<basename>/expect-reject/*.wasm`. A per-file
  `manifest.json` is kept alongside so the mapping stays auditable.
  `.wat`-only (non-binary) cases are skipped by design.
- Prints a summary (accept + expect-reject counts, plus any `.wast`
  inputs `json-from-wast` declined).

`wasmtime_cm_wast_agrees`, `wasmtime_misc_wast_agrees`, and
`spec_core_wast_agrees` in `tests/differential` read directly out of
`target/corpus/upstream/wasmtime/tests/` — there is no separate
`tests/corpus/wasmtime/` mirror step. Wasmtime used to ship a
`crates/wit-component/tests/components/` fixture tree that we mirrored
under `tests/corpus/wasmtime/`; that subtree was deleted upstream when
wit-component was folded into wit-bindgen, and the mirror step was
removed. If a future revival is needed, pin a wasmtime SHA from before
the removal instead of cloning HEAD.

Requires `wasm-tools`, `git`, and `python3` on `PATH`. Missing tools
exit non-zero with a clear message; network failures propagate the
`git clone` error.

The `tests/corpus/` and `target/corpus/` trees are large and derived —
don't commit them (see `.gitignore`).

## Optional

- **`componentize-py`** — for the `tests/conformance/large/` corpus
  entry `12-wasi-hello-adapter`. Kept out of default CI; invoked from
  a `just fixtures-heavy` recipe (planned).
