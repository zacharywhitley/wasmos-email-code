# wasmos-secure-log-admin

wasm32-wasip2 `cdylib` satisfying the
`wasmos:secure-log@0.1.0/admin-provider` WIT world (ADR-0020). Imports
`secure-log:log/{log,encoder,checkpoint}@0.1.0`; exports
`wasmos:secure-log/{types,control}@0.1.0`. Every one of the 14
`control` operations is a direct pass-through to the substrate.

See ADR-0020 (`docs/adr/0020-wasmos-secure-log-control-plane.md`) for
the WIT contract and the LogError→ControlError bridge shape. See
`src/lib.rs`'s module rustdoc for the "no policy layer today" trust
posture.

## Shape baseline (per ADR-0020 §Rollout)

There is NO policy layer today — every op dispatches directly to
`secure-log:log/*`. That means:

- `create-stream` / `list-streams` / `deprecate-stream` bypass tenant
  scoping — a caller with a grant for tenant A can create or read
  streams under tenant B by supplying the appropriate `stream-id
  { tenant, name }` record.
- `control-error::not-authorized` is never produced today. That arm
  activates in a follow-up commit when the capability-authority WIT
  lands (proposed ADR-0021).

Functionally equivalent to `wasmosctl`'s native backend today
(`crates/wasmosctl/src/native_backend.rs`), but via the composed-wasm
sandbox path. Value:

1. **Composition is a supply-chain boundary** — one wasm-sandbox seam
   between the operator surface and the substrate's on-disk store.
2. **Integration tests can exercise the wac-plug path** — see
   [`tests/e2e-wasmosctl-composed/`](../../tests/e2e-wasmosctl-composed/)
   for the smoke that composes this provider with `secure-log-file`
   and drives it through `wasmosctl::AuditClient`.
3. **The future policy layer has a fixed target to slot into** — the
   WIT surface is pinned, the substrate mapping is pinned, and the
   code path this crate materializes is the exact seam the policy
   check would sit at.

## Why re-materialize?

The previous crate at `crates/wasmos-secure-log-admin` was removed in
`6c63801` with the reasoning "superseded by the wasmosctl audit CLI"
— but that was a misconception. `wasmosctl` is a **client** that
instantiates a composed `.wasm` provider (`AuditClient::from_provider_path`);
the provider is a distinct wasm-component that **satisfies** the
`wasmos:secure-log/admin-provider` WIT world. The client and the
provider are two ends of the same WIT contract, not one implementation
of the other.

This crate is what the client's `--provider <path.wasm>` argument
points at.

## Build

```sh
cargo build \
    --manifest-path crates/wasmos-secure-log-admin/Cargo.toml \
    --target wasm32-wasip2 \
    --release
```

The `wasm32-wasip2` target already emits a WASI Preview 2 *component*
(not a core module), so no separate `wasm-tools component new` step
is needed. Inspect the produced world with:

```sh
wasm-tools component wit \
    crates/wasmos-secure-log-admin/target/wasm32-wasip2/release/wasmos_secure_log_admin.wasm
```

It should import `secure-log:log/{log,encoder,checkpoint}@0.1.0`
(plus standard wasi-preview2 baggage) and export
`wasmos:secure-log/{types,control}@0.1.0`.

## Compose with a secure-log runtime component

The provider's `secure-log:log/{log,encoder,checkpoint}` imports need
a concrete component to satisfy them. Two options:

- **`~/git/secure-log/dist/secure-log-file.wasm`** — file-backed store,
  the recipe the e2e smoke uses:

  ```sh
  wac plug \
      --plug ~/git/secure-log/dist/secure-log-file.wasm \
      crates/wasmos-secure-log-admin/target/wasm32-wasip2/release/wasmos_secure_log_admin.wasm \
      -o dist/wasmos-secure-log-admin.composed.wasm
  ```

- **`~/git/secure-log/dist/secure-log-sqlite.wasm`** — sqlite-backed,
  additionally imports `sqlite:extension/*` that must be composed in
  first (via the sqlink SQLite engine); out of scope for the initial
  smoke.

The composed `.wasm` is what an operator drops at
`wasmosctl audit --provider <path.wasm>` to opt into the wasm-sandbox
path (see `docs/design/wasmos-audit-ops.md` §6a).

## Native tests

The crate is a `cdylib` whose sole output is the wasm32 component.
The `component` module is `#[cfg(target_family = "wasm")]`-gated, so
`cargo check` / `cargo test` on native emits an empty cdylib and does
nothing:

```sh
cargo check --manifest-path crates/wasmos-secure-log-admin/Cargo.toml
```

Useful as a shape-check for `Cargo.toml` + `wit/world.wit` +
`wit/deps/`. A full end-to-end wasm test (composed provider driving a
real substrate) lives in
[`tests/e2e-wasmosctl-composed/`](../../tests/e2e-wasmosctl-composed/).

## Why alongside `wasmosctl`'s native backend?

Two paths, one WIT surface. The native backend
(`crates/wasmosctl/src/native_backend.rs`) is:

- **Direct.** Reads the sqlite file through `NativeSecureLog` over
  `SqliteSecureLogStore` — no wasm sandbox in the way.
- **Rescue-tool posture.** Documented as such in
  `crates/wasmosctl/src/native_backend.rs` module docs. Works today,
  no external components required, no capability enforcement.

The composed-wasm path (this crate + `secure-log-file.wasm` +
`wasmosctl::AuditClient`) is:

- **Sandbox-boundary.** The operator's binary loads a `.wasm` and
  never touches the substrate's storage directly.
- **The seam for the future policy layer.** When capability-authority
  lands as a `wasmos:host` sibling WIT interface (proposed ADR-0021),
  the wrapper world here grows the import, `src/lib.rs` inserts a
  gate at the front of each `control-*` op, and the composed graph
  stays byte-compatible. Downstream callers see the same WIT surface.

Both paths land the same LogError→ControlError bridge (see the
"canonical mapping" note at the top of ADR-0020 §Vendored substrate).
Diagnostic strings are byte-identical across the two paths so operator
tooling that greps on error text works the same way against either
backend.

## What's deferred (proposed ADR-0021)

- **Policy layer.** Tenant scoping, grant enforcement,
  `control-error::not-authorized` fabrication. Requires a companion
  `wasmos:host/capability-authority` WIT interface the provider
  imports and the runtime satisfies.
- **AEAD-encrypted read path.** `secure-log:log` supports
  `append_encrypted` under a master KEK; the control surface does not
  expose a `read-entry-decrypted` symmetric op in v0.1. Adding one is
  a v0.2 shape decision — see ADR-0020 §What this ADR does NOT
  decide.
