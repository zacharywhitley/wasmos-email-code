# Browser-delegate end-to-end integration harness

Closes the last non-substrate ADR-0015 §Rollout S7 follow-up: an
end-to-end smoke test that drives
[`wasmos-chronos-browser-delegate::WasiHttpBackend`](../../crates/wasmos-chronos-browser-delegate/)
(a wasm-guest) against a live
[`wasmos-chronos-http-server`](../../crates/wasmos-chronos-http-server/)
(a native axum server) via a real `wasi:http/outgoing-handler`
host — proving the wire path lights up end-to-end, not just the
delegate's in-process mock.

## Why wasmtime, not Playwright

`browser-wasi` Phase 2 backs `wasi:http/outgoing-handler` via
`browser:fetch`. `wasmtime-wasi-http` backs the same interface via
a native reqwest-style HTTP client. Both satisfy the same WIT
contract, so a wasm-guest that imports
`wasi:http/outgoing-handler` runs verbatim under either. Proving
the delegate's wire path end-to-end under wasmtime proves the
`browser-wasi` path modulo the backing transport — a legitimate
integration smoke without a browser runtime. A separate QA
follow-up may add a headless-Chrome + browser-wasi Playwright run
against the same server; the two are complementary.

## Layout

```
tests/e2e-browser-delegate/
├── Cargo.toml               # workspace root, members = [host]
├── README.md                # this file
├── host/
│   ├── Cargo.toml           # native wasmtime + wasmtime-wasi-http + http-server
│   ├── src/lib.rs           # fixture_path() + skip_message() + run_smoke_against_fixture()
│   └── tests/smoke.rs       # fixture-optional hard-assertion smoke
├── guest/                   # own [workspace] — NOT a member here
│   ├── Cargo.toml
│   ├── src/lib.rs           # drives WasiHttpBackend -> BrowserChronosDelegate
│   └── wit/world.wit        # exports smoke.run(base) -> result<string, string>
└── fixtures/
    ├── .gitkeep
    └── e2e-browser-delegate-guest.wasm   # operator-built, not tracked
```

## Build & run

### 0. Prerequisites

- `cargo` with the `wasm32-wasip2` target
  (`rustup target add wasm32-wasip2`). No `wasi-sdk`, no
  `wasm-tools`, no `wac plug` — the guest's only imports beyond
  its own smoke world are `wasi:*`, satisfied natively by the
  `wasm32-wasip2` target's componentization.

### 1. Build the guest fixture (per change)

```sh
cargo build --manifest-path tests/e2e-browser-delegate/guest/Cargo.toml \
  --target wasm32-wasip2 --release
cp tests/e2e-browser-delegate/guest/target/wasm32-wasip2/release/\
wasmos_chronos_browser_delegate_e2e_guest.wasm \
  tests/e2e-browser-delegate/fixtures/e2e-browser-delegate-guest.wasm
```

### 2. Run the smoke

```sh
cargo test --manifest-path tests/e2e-browser-delegate/host/Cargo.toml
```

No `--ignored` needed: the test is fixture-optional and returns
cleanly (with a diagnostic pointing at step 1) when the guest
`.wasm` is absent. When the fixture exists the assertions are
hard.

## What the smoke actually asserts

Baseline (always, if the fixture exists):

1. `wasmos-chronos-http-server::serve` boots on a random loopback
   port with a fresh `InMemoryStore`.
2. The composed guest component loads and instantiates cleanly
   under a `WasiCtx` + `WasiHttpCtx` linker (no allowed-hosts
   filter — loopback-only smoke).
3. `smoke.run(base-url)` (the guest export) drives one
   `create_job` → `get_job` → `list_jobs` round-trip through
   `WasiHttpBackend` and returns `Ok("smoke ok")`.
4. The local `InMemoryStore` afterwards contains exactly one job
   in the fixture's namespace/name — proves the wire round-trip
   actually reached the server, not just an in-guest illusion.

Every guest-side check (id, revision, namespace, name match; list
returns exactly one row) is a hard assertion in the guest; the
host then repeats the "one row in the fixture namespace" check
against the store directly so a bug that made the guest see the
wrong thing but wrote nothing to the server would still fail
loudly.

## Escape hatches

- **`wasi` crate 0.14 vs wasmtime-wasi-http 47 versions.** The
  guest is built against wasi 0.14 (which imports `wasi:http`
  packaged at 0.2.4). `wasmtime-wasi-http` 47.0.2 ships the host
  side at `wasi:http@0.2.12`. Component-model semver-minor
  compatibility rules say those satisfy each other; if the linker
  ever rejects the match on a future toolchain bump, the fix is
  a `wasi` crate bump on the delegate's `Cargo.toml`.

- **Outbound host allowlist.** `WasiHttpCtx::new()` (wasmtime 47)
  has no allow-list — every outbound HTTP call is permitted.
  Sufficient for a loopback-only smoke; if we ever need to point
  the guest at a real remote we'd wire `WasiHttpHooks` or a
  custom `hooks` field on `WasiHttpCtxView`.

- **TLS.** The server binds `http://` (no cert); the guest posts
  `http://` — no rustls handshake in the loop.

## Isolation

Own `[workspace]` block plus the top-level workspace not listing
this dir under `members` keeps `wasmtime-wasi-http`'s hyper +
rustls compile out of `cargo check --workspace`. Same isolation
pattern as
[`tests/e2e-chronos-guest-composed/`](../e2e-chronos-guest-composed/) and
[`tests/e2e-wasm32/`](../e2e-wasm32/).
