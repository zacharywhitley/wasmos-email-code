# Vendored WIT packages

The packages under `wit/deps/` are **vendored copies** of WIT packages
whose canonical source lives in `wasmos-runtime` (formerly
`wasmtime-wit`, at `wit/deps/*`).

`crates/compose-dynlink-adapter` and `crates/controller-allow-all`
reference these via `[package.metadata.component.target.dependencies]`
Cargo entries with `path = "../../wit/deps/<pkg>"`, so the relative
layout must be preserved.

## Vendored packages

- `tegmentum-runtime` — the portable runtime frontend
  (tegmentum:runtime@0.1.0)
- `tegmentum-admission` — the guest-exported admission decision
  contract (tegmentum:admission@0.1.0)
- `bootstrap` — host:bootstrap@0.1.0 one-shot startup handoff
- `compose-dynlink` — compose:dynlink@0.1.0 composition primitives
- `sys-compose` — sys:compose runtime blob store / events / exec

## Drift check

These vendored copies MUST stay bit-identical with `wasmos-runtime`'s
`wit/deps/*` upstream copies. Drift risk goes up once the two repos
have separate PR flows. A CI job that diffs `wasmos/wit/deps/` against
`wasmos-runtime/wit/deps/` (SHA-comparing each `.wit` file) is the
cheap insurance. Land that CI as an early follow-up.

When a canonical WIT package changes in `wasmos-runtime`, the change
must be mirrored here before the corresponding downstream adapter or
controller consumer is bumped.
