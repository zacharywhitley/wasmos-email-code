# wasmos-platform-cloudflare

F2 companion of the Cloudflare Containers adapter under
[`deploy/container/cloudflare/`](../../deploy/container/cloudflare/).
Surfaces the three Cloudflare-native runtime facilities the
wasmos-daemon can reach from inside a Container — R2 object storage,
Workers KV, and Durable Objects — as ordinary
[`wasmos-capability`][wasmos-capability] `Provider` rows in the
[`wasmos-security`][wasmos-security]-shaped catalogue.

[wasmos-capability]: ../wasmos-capability/
[wasmos-security]: ../wasmos-security/

## What it does

- Exposes three provider ids, one per capability:
  - `platform-cloudflare-r2` — `storage.object-store`
  - `platform-cloudflare-kv` — `storage.kv`
  - `platform-cloudflare-do` — `runtime.stateful-actor`
- Provides matching HTTP-shaped clients — `CloudflareR2`, `CloudflareKv`,
  `CloudflareDurableObject` — that reach the sibling Worker's
  `/platform/*` routes over the container's `reqwest` client. See
  the crate-root rustdoc for the wire diagram.
- Emits provider rows via two entry points:
  - `security::discover_providers(&PlatformConfig)` — pure
    inspection over a caller-supplied `PlatformConfig`. Used by unit
    tests and by embedders that assemble a config from something
    other than env.
  - `discover_providers_from_env()` — top-level entry the
    wasmos-daemon boot flow calls once at startup. Reads the env vars
    below, composes a `PlatformConfig`, and returns the resulting
    row vec. Idempotent — the daemon may re-enter the boot path in
    dev iteration without accumulating duplicate rows.
- Trust — every row carries `ProviderProvenance::HostInterface`
  (Cloudflare's runtime satisfies the contract; wasmos does not and
  cannot introspect it). R2 + KV rows are `Persistent`; the DO row
  is `Ephemeral` because the fetch-transport surface this crate
  exposes is a request/response transport, not a trust root.

## Env vars

| Variable                  | Meaning                                                                                             |
|---------------------------|-----------------------------------------------------------------------------------------------------|
| `WASMOS_CF_WORKER_URL`    | Base URL of the sibling Cloudflare Worker exposing `/platform/*`. Default `http://localhost:8787`. |
| `WASMOS_CF_R2_BINDING`    | R2 bucket binding name (as declared in `wrangler.jsonc`). Presence gates the R2 row.                |
| `WASMOS_CF_KV_BINDING`    | Workers KV namespace binding name. Presence gates the KV row.                                       |
| `WASMOS_CF_DO_BINDING`    | Durable Object binding name. Presence gates the DO row.                                             |

Rule of emission — `WASMOS_CF_WORKER_URL` alone does NOT produce
rows. The worker URL describes where to reach the sibling Worker;
the binding env vars describe which bindings the operator wired. An
absent binding env var means "operator did not wire this on this
container" and the corresponding row is not emitted — the resolver
never sees fake success.

Every env value is trimmed; a blank or whitespace-only value counts
as unset (matches the shape a shell `export FOO=` yields).

## How to enable

On the Cloudflare Container side, add the env vars for the bindings
the operator wired in `wrangler.jsonc`:

```dockerfile
# In deploy/container/cloudflare/Dockerfile or wrangler.jsonc [env]:
ENV WASMOS_CF_WORKER_URL=https://my-worker.my-account.workers.dev
ENV WASMOS_CF_R2_BINDING=MY_BUCKET
ENV WASMOS_CF_KV_BINDING=MY_KV
ENV WASMOS_CF_DO_BINDING=MY_DO
```

Then boot the daemon — the F5 discovery wiring in
`crates/wasmos-daemon/src/platform.rs` fires
`discover_providers_from_env()` and logs the resulting row count on
the boot trace:

```text
INFO wasmos-daemon platform-crate discovery: 3 providers registered — platform-cloudflare-r2,platform-cloudflare-kv,platform-cloudflare-do
```

See [`deploy/container/cloudflare/README.md`](../../deploy/container/cloudflare/README.md)
"Enabling the wasmos-platform-cloudflare capabilities" for the
container-side wiring detail.

## What it does NOT do

- No storage semantics — R2 / KV size limits, DO fetch semantics,
  eventual-consistency windows are Cloudflare's; the capability
  contract stays platform-agnostic (see
  [`caps`](src/caps.rs) rustdoc).
- No `cf.*` / `platform.*` prefixes in the capability vocabulary —
  capability ids reflect WHAT the capability is
  (`storage.object-store`); provider ids carry the WHO
  (`platform-cloudflare-r2`).
- No live registration into a `System`-owned catalogue. The F5
  wiring runs discovery at boot and logs the result — extending
  `wasmos_runtime::bootstrap::System` to hold a
  `wasmos_capability::ProviderRegistry` is the follow-up seam. See
  the `wasmos-daemon::platform` module docstring for the current
  gap description.

## Testing

```sh
cargo check -p wasmos-platform-cloudflare
cargo test  -p wasmos-platform-cloudflare
```

Unit tests exercise every branch of `security::discover_providers`
(empty config, single-binding, all-three, row-shape / trust /
configuration-bag assertions) plus the env-driven
`discover_providers_from_env` entry point. The wire helpers
(`r2`, `kv`, `durable_object` modules) spin a tiny hyper server on
`127.0.0.1:0` — offline and deterministic, no wiremock.

The daemon-side integration test lives at
[`crates/wasmos-daemon/tests/platform_discovery.rs`](../../crates/wasmos-daemon/tests/platform_discovery.rs)
and exercises the env-driven entry point through the daemon's
`platform::discover_platform_providers` composer.

## Cross-references

- [`deploy/container/cloudflare/`](../../deploy/container/cloudflare/) —
  the container adapter this crate targets. The `/platform/*` proxy
  routes live in `src/index.ts`.
- [`crates/wasmos-daemon/src/platform.rs`](../../crates/wasmos-daemon/src/platform.rs) —
  the daemon-side boot wiring that consumes
  `discover_providers_from_env`.
- [`crates/wasmos-platform-fly/`](../wasmos-platform-fly/) — sibling
  platform crate for Fly.io Machines.
- [`crates/wasmos-platform-nanos/`](../wasmos-platform-nanos/) —
  sibling platform crate for the Nanos TPM 2.0 CRB syscalls. F5's
  wiring pattern deliberately does NOT copy nanos's Cargo-feature
  gating (nanos is single-target; the container daemon is multi-target
  and auto-detects at runtime).
