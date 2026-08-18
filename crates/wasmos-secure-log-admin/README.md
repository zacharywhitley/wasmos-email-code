# wasmos-secure-log-admin

wasm32-wasip2 `cdylib` satisfying the
`wasmos:secure-log@0.1.0/admin-provider` WIT world (ADR-0020), with
the ADR-0021 policy layer wired in. Imports
`secure-log:log/{log,encoder,checkpoint}@0.1.0` (substrate) plus
`wasmos:host/{invocation-context,capability-authority}@0.1.0`
(runtime policy); exports `wasmos:secure-log/{types,control}@0.1.0`.
Every one of the 14 `control` operations prefaces its substrate
call with a `require(cap, constraints)?` gate that dispatches to
`wasmos:host/capability-authority.check(...)`.

See ADR-0020 (`docs/adr/ADR-0020-wasmos-secure-log-control-plane.md`) for
the WIT contract and the LogError→ControlError bridge shape, and
ADR-0021 (`docs/adr/ADR-0021-wasmos-host-capability-authority.md`) for
the policy-layer landing. See `src/lib.rs`'s module rustdoc for the
"reads gate on `wasmos:secure-log/read`, mutations on
`wasmos:secure-log/admin`" convention.

## Policy layer (per ADR-0021)

Every control-op runs through a `require(cap, constraints)?` helper
that dispatches to `wasmos:host/capability-authority.check(cap,
constraints)`:

- **Read ops** (`list-streams`, `stream-head`, `read-entry`,
  `read-range`, `list-segments`, `read-segment`, `verify-chain`,
  `build-inclusion-proof`, `verify-inclusion-proof`,
  `verify-segment-signature`, `verify-checkpoint-chain`) gate on
  `wasmos:secure-log/read`.
- **Admin ops** (`open`, `create-stream`, `deprecate-stream`,
  `close-segment`, `sign-segment`) gate on
  `wasmos:secure-log/admin`.

Ops that name a tenant-scoped resource (via `stream-id { tenant,
name }`) additionally pass the tenant through as a constraint —
`{ key: "tenant", value: json(tenant) }` — per the ADR-0011
tenant-constraint convention. A grant scoped to
`{ tenant: "acme-prod" }` covers every control-op the caller runs
against streams in that tenant and nothing else. Ops that name no
stream (`open`, `read-entry(seqno)`, `read-segment(segment-id)`,
proof helpers, signing helpers) pass an empty constraint list — the
grant scoping for those falls on the capability id alone.

On `Decision::Deny(reason)` from the check, the op short-circuits
with `ControlError::NotAuthorized(reason)`. That variant — dead in
the shape-baseline landing (see the git history) — is now populated
exclusively by the `require(...)` helper (never by the substrate).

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
and `wasmos:host/{invocation-context,capability-authority}@0.1.0`
(plus standard wasi-preview2 baggage) and export
`wasmos:secure-log/{types,control}@0.1.0`. The two `wasmos:host`
imports are the ADR-0021 policy layer — the composed `.wasm`
needs a linker that wires host-side impls of both (the runtime
landing wired alongside `wasmos-runtime`'s existing ADR-0018
`caps::host_invocation` registration).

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
- **Policy-enforcing** (per ADR-0021). The wrapper world imports
  `wasmos:host/capability-authority` and `src/lib.rs` prefaces every
  `control-*` op with a `require(cap, constraints)?` gate that
  dispatches to `check(...)` on that import. `Decision::Deny` short-
  circuits with `ControlError::NotAuthorized(reason)` — the arm
  the native backend never produces.

Both paths land the same LogError→ControlError bridge (see the
"canonical mapping" note at the top of ADR-0020 §Vendored substrate).
Substrate-side diagnostic strings are byte-identical across the two
paths so operator tooling that greps on error text works the same
way against either backend; the `NotAuthorized` arm is unique to
the composed path.

## What's deferred

- **AEAD-encrypted read path.** `secure-log:log` supports
  `append_encrypted` under a master KEK; the control surface does not
  expose a `read-entry-decrypted` symmetric op in v0.1. Adding one is
  a v0.2 shape decision — see ADR-0020 §What this ADR does NOT
  decide.
- **Entry-level tenant secondary check.** `read-entry(seqno)` and
  `read-segment(segment-id)` name no tenant at the request boundary
  (the tenant of the resulting row is not known until after the
  fetch). Today those gate on `wasmos:secure-log/read` alone; a v0.2
  landing may add a post-fetch check against the row's stream tenant
  when the substrate exposes a way to peek without materializing
  bytes.
