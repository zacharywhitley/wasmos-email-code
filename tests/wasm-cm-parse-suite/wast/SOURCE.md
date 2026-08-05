# Vendored `.wast` fixtures — provenance

## Upstream

- Crate: `wasm-tools 1.254.0`
- Path in tarball: `tests/cli/component-model/`
- Upstream URL: <https://github.com/bytecodealliance/wasm-tools/tree/v1.254.0/tests/cli/component-model>
- Local copy source: `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/wasm-tools-1.254.0/tests/cli/component-model/`
- Vendored on: 2026-08-04

## What's in here

Every `.wast` file at the top level plus the six subdirectories
(`async/`, `error-context/`, `gc/`, `memory64/`,
`shared-everything-threads/`, `values/`) copied verbatim. The
directory structure mirrors upstream so the harness can walk it
without any per-path translation.

## What's deliberately excluded

- `strict-legacy-*.wat` and their `.wat.stderr` sidecars — these test
  `wasm-tools`'s own CLI-legacy-warning behavior, not component-model
  parse/validate semantics.
- Any `snapshots/` directory — this suite is not a golden-output test.
  We're checking that our `wasmtime` dep parses+validates the same
  set of forms wasm-tools does, not that our diagnostics match
  byte-for-byte.
- The `;; RUN: wast ...` header comment on each file — it's a
  directive for wasm-tools' own test driver; the wast parser
  silently ignores it, so no action needed on our side.

## Refresh recipe

Re-copy from `~/.cargo/registry/src/.../wasm-tools-<version>/tests/cli/component-model/`
after bumping. When you bump: also bump the `wast = "=<version>"` pin
in `../Cargo.toml` to match wasm-tools' `wast` dep (check that crate's
own `Cargo.toml`; wasm-tools and `wast` are released in lockstep).
