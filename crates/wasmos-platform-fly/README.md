# wasmos-platform-fly

F3 companion of the Fly.io Machines adapter under
[`deploy/container/fly/`](../../deploy/container/fly/). Surfaces the
two Fly-native runtime facilities the wasmos-daemon can reach from
inside a Firecracker microVM — persistent volumes (as identity-tagged
mount points) and the Fly Machines API — as ordinary
[`wasmos-capability`][wasmos-capability] `Provider` rows in the
[`wasmos-security`][wasmos-security]-shaped catalogue.

[wasmos-capability]: ../wasmos-capability/
[wasmos-security]: ../wasmos-security/

## What it does

- Exposes two provider ids, one per capability:
  - `platform-fly-volume`   — `storage.local-volume`
  - `platform-fly-machines` — `runtime.peer-machine`
- Volume rows carry identity metadata `wasi:filesystem` cannot
  express — which mount point corresponds to which Fly-volume name
  and region. Byte-level file I/O still flows through
  `wasi:filesystem`; this crate does not re-wrap it.
- Machines rows enable an `FlyMachinesClient` HTTP wrapper against
  Fly's internal `_api.internal:4280` DNS name so a peer machine can
  be spawned / listed / stopped from inside the same Fly app.
- Emits provider rows via two entry points:
  - `security::discover_providers(&FlyEnv, &FlyVolumeCatalog)` —
    pure inspection over caller-resolved env + catalogue. Used by
    unit tests and by embedders that construct their own
    `FlyEnv` / `FlyVolumeCatalog` from something other than env.
  - `discover_providers_from_env()` — top-level entry the
    wasmos-daemon boot flow calls once at startup. Wraps
    `resolve_env()` + `FlyVolumeCatalog::from_env(&env)` and returns
    the composed row vec. Idempotent — the daemon may re-enter the
    boot path in dev iteration without accumulating duplicate rows.
- Trust — both rows carry `ProviderProvenance::HostInterface` (Fly's
  runtime satisfies the contract; wasmos does not and cannot
  introspect it). Volume rows are `Persistent` (that's the whole
  point of a Fly volume); machines rows are `Ephemeral` because the
  fetch-transport surface is a request/response transport, not a
  trust root.

## Env vars

| Variable                | Fallback           | Meaning                                                                                       |
|-------------------------|--------------------|-----------------------------------------------------------------------------------------------|
| `WASMOS_FLY_API_BASE`   | `http://_api.internal:4280` | Machines API base URL. Overridable so tests can point at a local mock server.        |
| `WASMOS_FLY_API_TOKEN`  | `FLY_API_TOKEN`    | Fly-provided machine-scoped API token. Required for the machines row.                         |
| `WASMOS_FLY_APP_NAME`   | `FLY_APP_NAME`     | The Fly app the machine belongs to. Required for the machines row.                            |
| `WASMOS_FLY_VOLUMES`    | (auto-detect via /proc/mounts) | Optional volume manifest, `name1:/mount1,name2:/mount2`. Overrides /proc/mounts.  |
| `FLY_REGION`            | none               | Current Fly region. Stamped verbatim into each volume row's configuration bag.                |

Rule of emission (same shape as `security::discover_providers`):

- `platform-fly-machines` — emitted iff BOTH the Fly API token AND
  app name resolved (either the `WASMOS_FLY_*` alias or the standard
  Fly-provided fallback). Either one alone is treated as "operator
  did not enable the Machines API on this node" — the resolver
  never sees fake success.
- `platform-fly-volume` — one row per catalogue entry
  [`FlyVolumeCatalog::from_env`] surfaced. That uses
  `WASMOS_FLY_VOLUMES` first (explicit manifest wins), then falls
  back to `/proc/mounts` on Linux. On macOS / Windows without the
  manifest, no volume rows are emitted (the file does not exist).

Every env value is trimmed; blank / whitespace-only values count as
unset.

## How to enable

On the Fly Machine side, set the env vars for the surfaces the
operator wired in `fly.toml`:

```toml
# In deploy/container/fly/fly.toml [env]:
[env]
WASMOS_FLY_APP_NAME  = "my-wasmos-app"
# WASMOS_FLY_API_TOKEN is stamped by Fly's runtime as FLY_API_TOKEN
# on every machine, so no explicit override is needed unless the
# operator wants a different token scope.

# Optional — override /proc/mounts autodetection:
WASMOS_FLY_VOLUMES = "state:/var/lib/wasmos,logs:/var/log/wasmos"

[[mounts]]
source      = "state"
destination = "/var/lib/wasmos"

[[mounts]]
source      = "logs"
destination = "/var/log/wasmos"
```

Then boot the daemon — the F5 discovery wiring in
`crates/wasmos-daemon/src/platform.rs` fires
`discover_providers_from_env()` and logs the resulting row count on
the boot trace:

```text
INFO wasmos-daemon platform-crate discovery: 3 providers registered — platform-fly-volume,platform-fly-volume,platform-fly-machines
```

See [`deploy/container/fly/README.md`](../../deploy/container/fly/README.md)
"Enabling the wasmos-platform-fly capabilities" for the fly-toml-side
wiring detail.

## What it does NOT do

- No file I/O — byte reads/writes against a mounted volume flow
  through `wasi:filesystem`. This crate only carries identity
  metadata (name / mount point / region) that `wasi:filesystem`
  cannot express.
- No peer-machine capability contract beyond spawn/list/stop —
  individual peer machines expose their own capability rows through
  THEIR own daemons; this row is the transport handle, not a
  cross-machine capability aggregator.
- No live registration into a `System`-owned catalogue. The F5
  wiring runs discovery at boot and logs the result — extending
  `wasmos_runtime::bootstrap::System` to hold a
  `wasmos_capability::ProviderRegistry` is the follow-up seam. See
  the `wasmos-daemon::platform` module docstring for the current
  gap description.

## Testing

```sh
cargo check -p wasmos-platform-fly
cargo test  -p wasmos-platform-fly
```

Unit tests exercise every branch of `security::discover_providers`
(empty env, token-only, app-only, both, single-volume, multi-volume,
row-shape / trust / configuration-bag assertions) plus the
env-driven `discover_providers_from_env` entry point. The
Machines-API wire helpers (`machines` module) spin a tiny hyper
server on `127.0.0.1:0` — offline and deterministic, no wiremock.

The daemon-side integration test lives at
[`crates/wasmos-daemon/tests/platform_discovery.rs`](../../crates/wasmos-daemon/tests/platform_discovery.rs)
and exercises the env-driven entry point through the daemon's
`platform::discover_platform_providers` composer.

## Cross-references

- [`deploy/container/fly/`](../../deploy/container/fly/) — the Fly.io
  Machines adapter this crate targets.
- [`crates/wasmos-daemon/src/platform.rs`](../../crates/wasmos-daemon/src/platform.rs) —
  the daemon-side boot wiring that consumes
  `discover_providers_from_env`.
- [`crates/wasmos-platform-cloudflare/`](../wasmos-platform-cloudflare/) —
  sibling platform crate for Cloudflare Containers.
- [`crates/wasmos-platform-nanos/`](../wasmos-platform-nanos/) —
  sibling platform crate for the Nanos TPM 2.0 CRB syscalls. F5's
  wiring pattern deliberately does NOT copy nanos's Cargo-feature
  gating (nanos is single-target; the container daemon is multi-target
  and auto-detects at runtime).
