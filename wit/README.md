# Vendored WIT packages

The packages under `wit/deps/` are **vendored copies** of WIT packages
whose canonical source lives in `wasmos-runtime` (formerly
`wasmtime-wit`, at `wit/deps/*`).

`crates/compose-dynlink-adapter` and `crates/controller-allow-all`
reference these via `[package.metadata.component.target.dependencies]`
Cargo entries with `path = "../../wit/deps/<pkg>"`, so the relative
layout must be preserved.

## Vendored packages

- `wasmos-runtime` — the portable runtime frontend
  (wasmos:runtime@0.1.0)
- `wasmos-admission` — the guest-exported admission decision
  contract (wasmos:admission@0.1.0)
- `bootstrap` — host:bootstrap@0.1.0 one-shot startup handoff
- `compose-dynlink` — compose:dynlink@0.1.0 composition primitives
- `sys-compose` — sys:compose runtime blob store / events / exec

## Drift check

These vendored copies MUST stay bit-identical with `wasmos-runtime`'s
`wit/deps/*` upstream copies. Drift risk goes up once the two repos
have separate PR flows, so we enforce the invariant in CI:

- **Script:** [`scripts/check-wit-drift.sh`](../scripts/check-wit-drift.sh)
  — fetches wasmos-runtime WIT at a specified rev (default: main) and
  diffs it recursively against `wit/deps/<pkg>` for every vendored
  package. Exit 0 on match, 1 on any drift, with a per-file diff.
  Run locally with `WASMOS_RUNTIME_LOCAL=<path>` to point at a sibling
  checkout and skip the fetch.
- **CI:** [`.github/workflows/wit-drift.yml`](../.github/workflows/wit-drift.yml)
  runs the script on every push / PR that touches `wit/deps/**` plus
  a nightly schedule to catch upstream-only drift.

When a canonical WIT package changes in `wasmos-runtime`, the change
must be mirrored here before the corresponding downstream adapter or
controller consumer is bumped. The mirror is a fresh vendor —
`rm -rf wit/deps/<pkg> && cp -R <wasmos-runtime>/wit/deps/<pkg> wit/deps/`
— never a hand-edit.
