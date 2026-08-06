# wasmos-daemon Cloudflare Containers adapter

F2 of the container arc. Deploys the `wasmos-daemon` as a Cloudflare
Containers instance behind a thin Worker that forwards HTTP requests
to the container.

## Files

| File | Purpose |
|---|---|
| `Dockerfile` | Alpine-based image: socat + tini + the daemon ELF. Bridges TCP :8080 -> `/var/run/wasmos/tegmentum.sock`. |
| `entrypoint.sh` | Boots the daemon, waits for the socket, launches socat. |
| `src/index.ts` | Worker entrypoint: `WasmosDaemonContainer` DO class + fetch router. |
| `wrangler.jsonc` | Container binding + DO binding + migrations. `image_build_context` points at the repo root. |
| `package.json` | `@cloudflare/containers`, `wrangler`, `workers-types`. |
| `tsconfig.json` | Minimal strict-mode TS config. |

## Design (option A: socat wrapper)

Cloudflare Containers require the container to listen on TCP at
`defaultPort`. The F1 base image (`wasmos-daemon-base`) is
distroless-static and exposes the daemon on a **Unix socket** only —
no shell, no libc, no TCP listener. So this F2 image:

- FROMs `alpine:3.20` (not the F1 base — distroless has no shell for a
  two-process entrypoint).
- Adds `socat` + `tini`.
- Copies the same daemon ELF the F1 base uses
  (`target/x86_64-unknown-linux-musl/release/wasmos-daemon`) from the
  build context.
- Runs `entrypoint.sh`, which starts the daemon in the background and
  socat in the foreground, bridging TCP 8080 -> the daemon's Unix
  socket.

Auth-passthrough: socat copies the raw HTTP bytestream. The
`Authorization: Bearer <token>` header the Worker forwards reaches the
daemon intact — the capability-authority (G3) is the sole
authorization mechanism, exactly as it is in the F4 generic K8s ingress
path (Unix-socket peer-uid is not available over TCP either way).

Alternatives considered and rejected:

- **(B) Add a TCP listener to the daemon** — real crate-level feature,
  out of F2 packaging scope. Track separately if there's demand.
- **(C) CF-specific daemon build (TCP only)** — splits the build
  matrix; every cross-compile step becomes twice as long. Not worth it
  for one target.

## Prerequisites

- Docker running locally (wrangler shells out to `docker build`).
- A [Workers Paid plan](https://developers.cloudflare.com/containers/)
  — Cloudflare Containers is not available on Free.
- `wrangler login` completed. Verify with `wrangler whoami`.
- The daemon binary cross-compiled to musl-static x86_64:
  ```sh
  # from the repo root
  just build-daemon-x86_64-linux
  ```
  Same prerequisite as the F1 base image. The binary lands at
  `target/x86_64-unknown-linux-musl/release/wasmos-daemon`.

## Deploy

From this directory:

```sh
npm install                                 # first time only
(cd ../../.. && just build-daemon-x86_64-linux)
wrangler deploy
```

On first deploy CF takes several minutes to provision the container —
requests to the Worker will 5xx from the container-not-ready path
during that window. Subsequent deploys reuse image layers and are fast.

Check status:

```sh
wrangler containers list
wrangler containers instances wasmos-daemon
```

Tail Worker logs (includes container stdout/stderr):

```sh
wrangler tail
```

## Local development

```sh
wrangler dev
```

This boots a real container locally via Docker and proxies your Worker
requests to it. The daemon's bootstrap-token behavior is identical to
production (see next section for how to read it).

## Dry-run validation

Validate `wrangler.jsonc` + Worker code without uploading anything:

```sh
(cd ../../.. && just build-daemon-x86_64-linux)
wrangler deploy --dry-run
```

## Reading the bootstrap token from a deployed instance

**This is the awkward part.** The daemon mints a bootstrap admin token
on boot and writes it to
`/var/run/wasmos/wasmos-daemon.bootstrap-token` inside the container.
That path lives on the container's ephemeral disk, not on any external
volume — CF Containers don't support persistent bind-mounts today.

Consequences:

- Every fresh instance boot produces a **new** bootstrap token.
- The token is 0600 owned by uid 65532; you need to read it as that uid.
- CF sleeps idle instances after `sleepAfter` (10 min by default). When
  an instance wakes up, the daemon reboots and regenerates the token.

Two supported ways to retrieve it:

### Option 1 — `wrangler containers ssh` (recommended)

Since March 2026, wrangler can open an SSH session to a running
container (this image uses alpine, which has a shell — the F1
distroless base doesn't, so this recipe wouldn't work there). Add a
public key to `wrangler.jsonc` (uncomment the `wrangler_ssh` /
`authorized_keys` block — omitted from the shipped config so operators
opt in deliberately):

```jsonc
{
  "containers": [
    {
      // ... existing config
      "wrangler_ssh": { "enabled": true },
      "authorized_keys": [
        { "name": "ops-laptop", "public_key": "ssh-ed25519 AAAA..." }
      ]
    }
  ]
}
```

Redeploy, then:

```sh
INSTANCE_ID=$(wrangler containers instances wasmos-daemon --json | jq -r '.[0].id')
wrangler containers ssh "$INSTANCE_ID" -- \
    cat /var/run/wasmos/wasmos-daemon.bootstrap-token
```

Note the leading `--` on the ssh command; without it the arguments
attach to wrangler's own flag parser.

### Option 2 — hit a bootstrap-fetch RPC over the Worker

Not implemented in this shipped adapter, but the pattern (for
operators who want it) is:

- Add a Worker route (e.g. `GET /admin/bootstrap-token`) protected by
  a shared secret from a `[[secrets]]` binding.
- On the container side, expose the same behavior via a new daemon
  procedure (e.g. `wasmos.daemon.bootstrap-token`).
- Worker forwards the request; daemon returns the token file's contents.

This is *not* the recommended path — it turns a boot-time file into a
network-exposed secret, which changes the threat model. Prefer SSH.

### First-boot workflow

On a fresh instance:

1. Deploy: `wrangler deploy`.
2. Wait ~3 minutes for CF to provision (`wrangler containers list`
   will show the instance as `running`).
3. SSH in and grab the token (option 1 above).
4. Use it: `export WASMOS_TOKEN=<value>` and make CLI calls to the
   Worker URL. The Worker forwards the `Authorization: Bearer $WASMOS_TOKEN`
   header untouched.
5. Mint a longer-lived tenant grant off the bootstrap grant via
   `wasmos.tenants.mint-grant` and rotate off the bootstrap token —
   the bootstrap grant is meant only for initial provisioning.

## Talking to the deployed daemon

Once you have a token:

```sh
WORKER_URL="https://wasmos-daemon.<your-account>.workers.dev"
export WASMOS_TOKEN=<bootstrap-token-value>

curl -s "$WORKER_URL/"
# → {"status":"ok","runtime":{...}}   (public, no auth)

curl -s -X POST \
    -H "Authorization: Bearer $WASMOS_TOKEN" \
    -H 'Content-Type: application/json' \
    -d '{"args":[]}' \
    "$WORKER_URL/procedures/wasmos.components.list"
# → {"components":[...]}
```

Same HTTP surface as the F1/F4 UDS-served daemon; the only difference
is the transport (TCP -> socat -> UDS on the container side).

## Sleep + persistence gotchas

- **Sleep loses in-memory state.** Loaded components, active sessions,
  and the current bootstrap-token file are all gone after `sleepAfter`
  expires. The daemon reboots when the next request comes in.
- **Audit records are also lost on sleep** in this shipped adapter —
  the audit DB lives on the container's ephemeral disk. To survive
  sleep, mount the audit stream onto the Container DO's SQLite storage
  via a new bridge (F2 follow-up; not part of the initial cut).
- **Sleep is a knob.** Bump `sleepAfter` in `src/index.ts` if your
  workload can't tolerate cold starts, at the cost of more billable
  container-minutes.

## Platform routes — R2, KV, Durable Objects

The Worker also serves a second surface, `/platform/*`, that is NOT
forwarded to the container. These routes expose the CF-native bindings
(R2 buckets, Workers KV namespaces, Durable Object stubs) to the
wasmos-daemon, which runs as a native Rust process inside the container
and therefore has no direct handle on `env.MY_BUCKET.get(...)`.

The daemon-side client for these routes is the sibling Rust crate
[`wasmos-platform-cloudflare`](../../../crates/wasmos-platform-cloudflare/)
— it makes HTTP calls to the routes below via `reqwest`, and emits
`wasmos-security` Provider rows (`platform-cloudflare-{r2,kv,do}`) for
each binding the operator has configured.

Wire shape:

| Route                                       | Method | Notes |
|---------------------------------------------|--------|-------|
| `/platform/r2/{binding}/{key}`              | GET    | Response: `{ present: bool, value_base64?: string }` |
| `/platform/r2/{binding}/{key}`              | PUT    | Body: raw bytes; response: 204 |
| `/platform/r2/{binding}/{key}`              | DELETE | Response: 204 |
| `/platform/r2/{binding}?prefix=<...>`       | GET    | Response: `{ keys: string[], truncated: bool }` |
| `/platform/kv/{binding}/{key}`              | GET    | Response: `{ present: bool, value_base64?: string }` |
| `/platform/kv/{binding}/{key}[?ttl=<sec>]`  | PUT    | Body: raw bytes; response: 204 |
| `/platform/kv/{binding}/{key}`              | DELETE | Response: 204 |
| `/platform/kv/{binding}?prefix=<...>&limit=<n>` | GET | Response: `{ keys: string[], list_complete: bool, cursor?: string }` |
| `/platform/do/{binding}/{id}`               | POST   | Body: `{ method, path, body_base64? }`; response: `{ status, body_base64 }` |

Key segments are percent-decoded on arrival, so a wasmos-daemon key of
`session/42` (which the platform crate encodes as `session%2F42` on the
wire) round-trips correctly to the R2/KV binding.

Missing binding → `404 { "error": "binding \"X\" is not present in wrangler.jsonc" }`.
This is the diagnostic operators see when they add a binding to the
daemon's Provider config but forget to add the matching entry to
`wrangler.jsonc`.

### Enabling the platform bindings

`wrangler.jsonc` ships with the R2 / KV / additional-DO bindings
commented out — operators uncomment + fill in the ones they need. See
the "Platform bindings" section at the bottom of the file for the
template values.

The daemon-side counterpart lives on
[`wasmos-platform-cloudflare::PlatformConfig`](../../../crates/wasmos-platform-cloudflare/src/security.rs)
— construct one, chain `.with_r2("MY_BUCKET")` / `.with_kv("MY_KV")` /
`.with_durable_object("MY_DO")` for each binding, and pass it to
`discover_providers` at boot. The daemon reads the sibling Worker's URL
from `WASMOS_CF_WORKER_URL` (default `http://localhost:8787` for
`wrangler dev`).

### Enabling the wasmos-platform-cloudflare capabilities

F5 wires
[`wasmos-platform-cloudflare`](../../../crates/wasmos-platform-cloudflare/)
into the wasmos-daemon boot flow so the R2 / KV / DO capability rows
land in the daemon's provider catalogue on every boot. The daemon
depends on the crate unconditionally — no compile-time feature — and
auto-detects which surfaces to enable via the env vars operators set
on the Container.

Set the env vars in `wrangler.jsonc`'s `[containers.env]` block (or
in `Dockerfile` for a hardcoded default):

| Env var                | Notes                                                                                            |
|------------------------|--------------------------------------------------------------------------------------------------|
| `WASMOS_CF_WORKER_URL` | Base URL of THIS Worker (`https://<worker>.<account>.workers.dev`). Default `http://localhost:8787` for `wrangler dev`. |
| `WASMOS_CF_R2_BINDING` | R2 bucket binding name from `wrangler.jsonc` (e.g. `MY_BUCKET`). Presence gates the R2 capability row. |
| `WASMOS_CF_KV_BINDING` | Workers KV namespace binding name. Presence gates the KV capability row.                          |
| `WASMOS_CF_DO_BINDING` | Durable Object binding name. Presence gates the DO capability row.                                |

Rule of emission — `WASMOS_CF_WORKER_URL` alone does not enable any
capability. Each binding env var independently gates one row. An
absent binding env var means "operator did not wire this on this
container" and the corresponding row is not emitted; the resolver
never sees fake success.

On boot the daemon logs one line summarising what was discovered:

```text
INFO wasmos-daemon platform-crate discovery: 3 providers registered — platform-cloudflare-r2,platform-cloudflare-kv,platform-cloudflare-do
```

If the log line shows `0 providers registered (no platform env vars
set)`, the daemon is running (probably locally) with no binding env
vars — set the ones above to enable the corresponding capabilities.

The `WASMOS_CF_*_BINDING` name MUST match the binding declared in
`wrangler.jsonc`. A mismatch produces the `404 { "error": "binding
\"X\" is not present in wrangler.jsonc" }` diagnostic on the first
request that goes through the platform crate — a wasmos-security
capability resolution succeeds because the row is present in the
catalogue, but the wire call fails with the operator-legible 404.

### Reaching R2/KV/DO locally with `wrangler dev`

`wrangler dev` supports the R2 and KV bindings via local simulators
(disk-backed, per-project). See
<https://developers.cloudflare.com/workers/wrangler/configuration/#r2-buckets>
and <https://developers.cloudflare.com/workers/wrangler/configuration/#kv-namespaces>
for the local dev flags. Durable Objects run against a local SQLite
inside `.wrangler/state/`.

## Cross-references

- `deploy/container/base/README.md` — F1 base image contract.
- `deploy/container/generic/README.md` — F4 reference (docker-compose + K8s).
- `deploy/container/fly/` — F3 Fly.io adapter (TBD).
- `crates/wasmos-daemon/README.md` — daemon HTTP surface, env vars, ADRs.
- `crates/wasmos-platform-cloudflare/` — the daemon-side client crate
  for the `/platform/*` routes on this Worker. See the crate-root
  rustdoc (`cargo doc -p wasmos-platform-cloudflare --open`).
