# wasmos-daemon Fly.io Machines adapter

F3 of the container arc — the **real microVM** deployment target. Fly.io
Machines run each container image inside a Firecracker microVM with a
full Linux userspace, native persistent volumes, and per-machine
region pinning. This is the closest thing to Nanos-shaped isolation
you get on a hosted platform.

## What this ships

| File | Purpose |
|---|---|
| `Dockerfile` | Multi-stage alpine + socat wrapper around the wasmos-daemon musl ELF. Same TCP-wrap strategy as F2 (Cloudflare); socat bridges TCP :8080 → the daemon's UDS. |
| `entrypoint.sh` | Provider-agnostic entrypoint — starts daemon + socat, tini forwards signals, clean SIGTERM shutdown. |
| `fly.toml` | Fly deploy config: build stanza, `[[services]]` for TCP ingress, `[mounts]` for persistent audit volume, `[[vm]]` sizing. |

## vs Cloudflare Containers (F2)

| | F2 Cloudflare | F3 Fly.io |
|---|---|---|
| VM shape | CF's Container class (isolate-adjacent) | Firecracker microVM |
| Persistence | Ephemeral disk per instance | Native `[mounts]` — audit chain survives restarts |
| Bootstrap token | Regenerated on every cold-start | Persistent for machine lifetime |
| Regions | Global (Worker fronts) | Per-machine region pin |
| TCP surface | Managed by Worker + CF ingress | Fly's built-in ingress on 80/443 |
| Cost model | Workers Paid + Container GiB-s | Machine hours + volume GB-months |

If you want the persistent audit chain + real microVM + region control,
F3 is the answer. If you want global-edge Workers integration + faster
cold-start, F2 is the answer.

## Prereqs

```sh
# 1. flyctl installed and logged in
brew install flyctl                # macOS
fly auth login

# 2. Local cross-compile of the daemon (same as F1/F2)
just build-daemon-x86_64-linux

# 3. Fly app created
fly apps create your-app-name
# → update `app = "your-app-name"` in fly.toml

# 4. Persistent audit volume in the deploy region
fly volumes create wasmos_state --size 1 --region iad
```

## Deploy

```sh
fly deploy --config deploy/container/fly/fly.toml
```

Fly's remote builder can also cross-compile the daemon (via
`--dockerfile deploy/container/fly/Dockerfile` + adjusting the
COPY path in the Dockerfile to build from source), but the F1/F2/F3
convention is to build locally so all three targets share one
artifact and one operator recipe.

## Reading the bootstrap admin token

Because Fly volumes are persistent, the token is minted once per
volume lifetime (until the daemon is restarted or the volume is
destroyed):

```sh
fly ssh console --config deploy/container/fly/fly.toml
# inside the machine:
cat /var/run/wasmos/wasmos-daemon.bootstrap-token
```

Save it in a secret manager. Or set `WASMOS_TOKEN` in fly.toml `[env]`
after minting for downstream service integrations that also live on
Fly and need to call the daemon.

## Talking to the daemon

Once deployed, the daemon is reachable at
`https://your-app-name.fly.dev/` (Fly's automatic .fly.dev hostname):

```sh
export TOKEN=$(fly ssh console --config deploy/container/fly/fly.toml \
    -C 'cat /var/run/wasmos/wasmos-daemon.bootstrap-token' | tr -d '\r\n')

curl -H "Authorization: Bearer $TOKEN" \
    -H 'Content-Type: application/json' \
    -X POST -d '{"args":[]}' \
    https://your-app-name.fly.dev/procedures/wasmos.components.list
```

## Scaling

Fly supports both horizontal (multiple machines) and vertical (bigger
VMs) scaling. For horizontal scaling **with wasmos**, note:

- Each machine owns its own audit chain (bound to its own volume).
  Aggregating across machines requires operator-side log-shipping.
- Component-manager state is per-machine — a component loaded on
  machine A is not visible on machine B.
- Capability grants are per-machine — issue-token on machine A
  cannot be validated by machine B.

For most single-tenant deploys, run 1 machine and scale vertically.
Multi-machine deploys are for high-availability with an active/passive
design (a load balancer + failover), not sharded active-active.

Vertical scaling:
```toml
[[vm]]
  memory = "2gb"
  cpu_kind = "performance"
  cpus = 2
```

## Cross-references

- `deploy/container/base/README.md` — base image env vars, uid gotchas.
- `deploy/container/cloudflare/README.md` — F2's identical TCP-wrap
  design; if F3 and F2 diverge further, extract a shared helper.
- `crates/wasmos-daemon/README.md` — daemon internals, CLI, ADRs.
