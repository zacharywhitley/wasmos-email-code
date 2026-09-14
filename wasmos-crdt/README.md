# wasmos-crdt

[![CI](https://github.com/tegmentum/wasmos-crdt/actions/workflows/ci.yml/badge.svg)](https://github.com/tegmentum/wasmos-crdt/actions/workflows/ci.yml)

Portable CRDT capability for [wasmos]. A provider-neutral WIT interface
(`wasmos:crdt@0.1.0`) with pluggable backends — Loro, Yjs (via `yrs`),
Automerge, and hand-composed primitives from `rust-crdt` — registered as
capabilities in the wasmos `ProviderRegistry`.

**Status**: 0.1 substantially landed. The wire contract, all four
backends (Loro, yrs, Automerge, rust-crdt), the host-side registry
with pick / explanation surface, and change-event subscriptions
across every provider are in tree and tested. See
[`docs/design/wasmos-crdt-design.md`](docs/design/wasmos-crdt-design.md)
for the interface shape and rollout, and the worked example below
for a five-minute tour of the surface.

## Try it

Two worked examples ship under
`crates/wasmos-crdt-registry/examples/`:

```text
cargo run --example shared_config   -p wasmos-crdt-registry
cargo run --example collab_document -p wasmos-crdt-registry
```

(`make example` still runs `shared_config`.)

- **`shared_config`** — registers three providers (Loro, yrs,
  rust-crdt — the default set the resolver picks from; Automerge
  ships as its own crate but is not registered by this example,
  pin it via `DocConfig::provider_id`), walks four resolver
  outcomes plus one impossible-combo failure demo, and syncs a
  shared config between two hosts making concurrent edits. About
  forty lines of narration.
- **`collab_document`** — a collaborative-notepad scenario that
  exercises the sub-caps the first example leaves out: Text
  (concurrent title inserts), Counter (concurrent votes), and Tree
  (concurrent section moves). Each phase dumps one host's
  `take_pending_changes` stream so the reader can watch the
  change-event surface flow.

## What this is

A wasmos capability that exposes CRDT documents to WebAssembly
components without pinning them to a particular CRDT library. Consumers
depend on `wasmos:crdt/doc` (and typed sub-interfaces — `map-ops`,
`array-ops`, `text-ops`, `counter-ops`, `set-ops`, plus provider-
specific `tree-ops` / `movable-list-ops` / `awareness-ops`
extensions) rather than on Loro or Yjs directly. The resolver picks
a backend at runtime based on which sub-interfaces the manifest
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

## Layout

```
wasmos-crdt/
├── wit/                                    # WIT interfaces
│   └── wasmos-crdt.wit                     #   core + typed sub-interfaces + extensions
├── crates/
│   ├── wasmos-crdt-types/                  # shared value / error / config types
│   ├── wasmos-crdt-provider/               # CrdtProvider / CrdtDocument trait surface
│   ├── wasmos-crdt-registry/               # host-side registry + pick/explain resolver
│   ├── wasmos-crdt-loro-provider/          # Loro backend       (doc + map + array + text + counter + set + tree + movable-list)
│   ├── wasmos-crdt-yrs-provider/           # Yjs (yrs) backend  (doc + map + array + text + counter + set + awareness)
│   ├── wasmos-crdt-automerge-provider/     # Automerge backend  (doc + map + array + text + counter)
│   ├── wasmos-crdt-crdts-provider/         # rust-crdt primitives (doc + counter + set)
│   ├── wasmos-crdt-host/                   # wasmtime host bindings — wires CrdtRegistry into a Linker<HostCrdt>
│   ├── wasmos-crdt-interop/                # value-level cross-provider bridge (map / array / text / counter / set)
│   ├── wasmos-crdt-guest-example/          # target: wasm32-wasip1; built via cargo-component; drives the host-side guest_integration test
│   └── wasmos-crdt-bench/                  # criterion benchmarks across every backend
└── docs/
    └── design/
        └── wasmos-crdt-design.md           # comprehensive design (this repo's spec)
```

The `shared_config` worked example lives at
`crates/wasmos-crdt-registry/examples/shared_config.rs`; there is no
top-level `examples/` directory yet.

## Host embedder

Runtime embedders wire the capability into a wasmtime component via
[`wasmos-crdt-host`](crates/wasmos-crdt-host/README.md): construct
a `HostCrdt`, call `add_to_linker` once against a
`Linker<HostCrdt>`, and every guest `wasmos:crdt/doc + map-ops +
array-ops + text-ops + counter-ops + set-ops` call dispatches to
the registered provider.

A live-guest proof lives at
`crates/wasmos-crdt-host/tests/guest_integration.rs` — a compiled
`.wasm` component (built from `crates/wasmos-crdt-guest-example`)
imports `wasmos:crdt/*`, gets wired through the host bindings, and
round-trips a real Loro-backed document. Feature-gated behind
`--features guest-wasip2` (still reachable as `--features guest`
via the alias) because it needs `cargo-component` plus a
`wasm32-wasip1` (or `wasm32-wasip2`) target — see
[CONTRIBUTING.md](CONTRIBUTING.md) for the toolchain setup and
`make guest-test` shortcut.

The wasmos:crdt WIT interface is version-neutral (no `wasi:io`
imports, no `stream<T>`), so the same host binary can wire a
component through either the wasip2 or the wasip3 WASI ABI.
`wasmos-crdt-host` carries two mutually-additive features encoding
that split:

- `guest-wasip2` — wires `wasmtime_wasi::p2::add_to_linker_sync`
  alongside the CRDT bindings. This is the ABI the shipped guest
  example targets today.
- `guest-wasip3` — wires `wasmtime_wasi::p3::add_to_linker` (the
  newer async-native ABI) alongside the CRDT bindings. Compiles
  and links today against wasmtime 47; the round-trip test
  (`tests/guest_integration_wasip3.rs`) is scaffolded and
  `#[ignore]d` until a `wasm32-wasip3` rustc target or a
  wasip3-flavour `wit-bindgen` adapter ships. See that test's
  module doc for the tooling block.

`guest = ["guest-wasip2"]` stays as an alias so existing embedders
depending on `--features guest` do not have to change anything.

## Development

The workspace is standard cargo — `cargo test --workspace` runs all
232 tests, `cargo fmt --all --check` enforces the format, `cargo
clippy --workspace --all-targets -- -D warnings` matches the CI
gate. `Makefile` wraps the common combinations (`make test`,
`make lint`, `make fmt`, `make example`, `make guest-test`).

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for coding conventions,
the local CI story, commit format, and the pointer to
[`docs/adding-a-provider.md`](docs/adding-a-provider.md) — the
step-by-step recipe distilled from the four existing provider
landings. [`CHANGELOG.md`](CHANGELOG.md) at the repo root carries
the release-shaped landing notes previously kept in design §14.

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
