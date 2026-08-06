# wasmos-crdt

[![CI](https://github.com/tegmentum/wasmos-crdt/actions/workflows/ci.yml/badge.svg)](https://github.com/tegmentum/wasmos-crdt/actions/workflows/ci.yml)

Portable CRDT capability for [wasmos]. A provider-neutral WIT interface
(`wasmos:crdt@0.1.0`) with pluggable backends — Loro, Yjs (via `yrs`),
Automerge, and hand-composed primitives from `rust-crdt` — registered as
capabilities in the wasmos `ProviderRegistry`.

**Status**: 0.1 in progress. The wire contract, both baseline
backends (Loro and yrs), and the host-side resolver are landed and
tested. See [`docs/design/wasmos-crdt-design.md`](docs/design/wasmos-crdt-design.md)
for the interface shape and rollout, and the worked example below
for a five-minute tour of the surface.

## Try it

```text
cargo run --example shared_config -p wasmos-crdt-registry
```

Or `make example` if you prefer.

The example
(`crates/wasmos-crdt-registry/examples/shared_config.rs`) registers
both providers, walks through four resolver outcomes (unique match,
rank-based pick, three flavours of missing coverage), and syncs a
shared config between two hosts making concurrent edits. Output is
about forty lines of narration and shows both peers converging to
the same state after a bidirectional delta exchange.

## What this is

A wasmos capability that exposes CRDT documents to WebAssembly
components without pinning them to a particular CRDT library. Consumers
depend on `wasmos:crdt/doc` (and typed sub-interfaces — `map`, `list`,
`text`, `counter`) rather than on Loro or Yjs directly. The resolver
picks a backend at runtime based on which sub-interfaces the manifest
declares and which provider is registered.

## What this is not

- **Not a new CRDT algorithm.** Every backend is an existing, published
  library. This crate is glue and a WIT-level contract, not a research
  project.
- **Not a cross-library sync bridge.** Loro bytes cannot sync into a
  Yjs document; the interface makes provider identity explicit rather
  than pretending otherwise. See design §7 (Interop).
- **Not tied to arborist.** The arborist project ships a bespoke
  in-tree CRDT (`plugins/treering/src/crdt/`) welded to its typed CST
  arena. That does not lift out; `wasmos-crdt` is designed from scratch
  for the wasmos provider pattern.

## Layout (planned)

```
wasmos-crdt/
├── wit/                                    # WIT interfaces
│   └── wasmos-crdt.wit                     #   core + typed sub-interfaces + extensions
├── crates/
│   ├── wasmos-crdt-types/                  # shared value / error / config types
│   ├── wasmos-crdt-provider/               # CrdtProvider / CrdtDocument trait surface
│   ├── wasmos-crdt-registry/               # host-side registry + resolver
│   ├── wasmos-crdt-loro-provider/          # Loro backend (primary)
│   ├── wasmos-crdt-yrs-provider/           # Yjs (yrs) backend
│   ├── wasmos-crdt-automerge-provider/     # Automerge backend (later)
│   ├── wasmos-crdt-crdts-provider/         # rust-crdt primitives (later, optional)
│   └── wasmos-crdt-bench/                  # criterion benchmarks across every backend
├── docs/
│   └── design/
│       └── wasmos-crdt-design.md           # comprehensive design (this repo's spec)
└── examples/                               # WIT-consumer components
```

## Development

The workspace is standard cargo — `cargo test --workspace` runs all
68 tests, `cargo fmt --all --check` enforces the format, `cargo
clippy --workspace --all-targets -- -D warnings` matches the CI
gate. `Makefile` wraps the common combinations (`make test`,
`make lint`, `make fmt`, `make example`).

### Running CI locally

The `.github/workflows/ci.yml` workflow (fmt + clippy + tests +
WIT validation) is also runnable locally via
[`nektos/act`](https://github.com/nektos/act) — useful while this
repo is private and cloud Actions minutes are metered:

```text
brew install act        # one-time
make ci                 # runs every workflow job under Docker
make ci-wit             # just the WIT validation job (fast)
```

`.actrc` pins the runner image (`catthehacker/ubuntu:act-latest`)
and the linux/amd64 architecture. The `wit` job uses a direct
wasm-tools download (respecting `uname -m`) rather than the
`taiki-e/install-action` marketplace action because act sets
`RUNNER_ARCH` from the host, not from the emulated container, and
install-action trusts `RUNNER_ARCH` — the mismatch fetches the
wrong binary. Reading `uname -m` locally works both on real GitHub
runners and under act. The `test` job also skips `Swatinem/rust-cache`
under act (act has no persistent GHA-cache backend to talk to).

Both special-cases are marked with rationale comments in
`.github/workflows/ci.yml`. Once this repo flips public and the
cache actually helps, only the workflow-side note about
`RUNNER_ARCH` needs to stay.

## Benchmarks

Criterion benchmarks comparing all four providers on map / text /
counter / sync operations live in
[`crates/wasmos-crdt-bench`](crates/wasmos-crdt-bench/README.md).
Not wired into CI — `cargo bench -p wasmos-crdt-bench` runs them
and criterion writes HTML reports under `target/criterion/`.

## Related

- [`wasmos`](https://github.com/tegmentum/wasmos) — the runtime this
  capability plugs into.
- [`wasm-continuity`](https://github.com/tegmentum/wasm-continuity) —
  freeze/restore substrate wasmos already uses. Same shape of
  provider-branded state that `wasmos-crdt` uses for CRDT documents.
- Upstream libraries: [Loro](https://github.com/loro-dev/loro),
  [yrs](https://github.com/y-crdt/y-crdt),
  [Automerge](https://github.com/automerge/automerge),
  [rust-crdt](https://github.com/rust-crdt/rust-crdt).

## License

Dual-licensed under MIT OR Apache-2.0, matching the rest of the wasmos
family.

[wasmos]: https://github.com/tegmentum/wasmos
