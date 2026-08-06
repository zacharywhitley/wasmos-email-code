# wasmos-daemon container base image

F1 of the container arc. Ships a minimal, distroless-static image
containing the `wasmos-daemon` bin (musl-static) with sensible defaults
for its socket + audit paths. Reusable base for the F2/F3/F4
target-specific adapters (Cloudflare Containers, Fly.io Machines,
generic Docker/Kubernetes).

## What's in the image

- `/usr/local/bin/wasmos-daemon` — the daemon binary (x86_64 musl-static,
  ~13 MB).
- Base: `gcr.io/distroless/static-debian12:nonroot`. No shell, no libc,
  runs as uid 65532.
- Total image size target: **< 25 MB**.

## What's NOT in the image

- Shell (`sh`, `bash`). If you need to `docker exec` for debugging,
  layer a debug image FROM this one that adds busybox — do NOT bake a
  shell into the base.
- `curl` / other tools. The base has no healthcheck; target-specific
  images add their own via a wrapper that hits the Unix socket.
- CA certificates. If a target's use case needs outbound TLS from
  the daemon (e.g. Cloudflare Workers proxying to third-party APIs),
  layer a `ca-certificates`-carrying image FROM this one.
- Any wasm workload. Workloads are deployed to a running daemon via
  `POST /procedures/wasmos.components.load`, not baked into the image.

## Configuration (env vars)

| Var | Default in image | Purpose |
|---|---|---|
| `WASMOS_SOCKET` | `/var/run/wasmos/tegmentum.sock` | Unix socket the daemon listens on |
| `WASMOS_AUDIT_STORAGE_PATH` | `/var/lib/wasmos/audit.db` | secure-log-sqlite backend for the audit stream |
| `WASMOS_TOKEN` | (unset) | Bearer token for CLI subcommands. See "Talking to the daemon" below. |

Additional daemon-side env vars (from `wasmos-runtime` bootstrap) can be
passed through with `-e` — see the daemon's own docs.

## Running locally

**Build the image**:
```sh
just build-container-base
```
(From the repo root — this runs the cross-compile via cargo-zigbuild
then `docker build`.)

**Run**:
```sh
mkdir -p /tmp/wasmos-run /tmp/wasmos-state
sudo chown 65532:65532 /tmp/wasmos-run /tmp/wasmos-state   # match distroless nonroot uid

docker run --rm -d --name wasmos \
    -v /tmp/wasmos-run:/var/run/wasmos \
    -v /tmp/wasmos-state:/var/lib/wasmos \
    wasmos-daemon-base:latest
```

**Verify** (see [Talking to the socket](#talking-to-the-socket) below —
bind-mount + host-curl works on Linux, but macOS colima needs a sidecar):
```sh
# On Linux:
curl -s --unix-socket /tmp/wasmos-run/tegmentum.sock http://localhost/
# → {"status":"ok","runtime":{"id":"...","state":"ready"}}
```

**Talk to it (talking-to-the-daemon)**:

Every request other than `GET /` requires a capability grant. The daemon
mints a bootstrap admin grant on boot and writes it to
`$XDG_RUNTIME_DIR/wasmos-daemon.bootstrap-token` inside the container —
i.e. `/var/run/wasmos/wasmos-daemon.bootstrap-token` given the default
env. Bind-mount surfaces it on the host:

```sh
export WASMOS_TOKEN=$(cat /tmp/wasmos-run/wasmos-daemon.bootstrap-token)

curl -s --unix-socket /tmp/wasmos-run/tegmentum.sock \
    -H "Authorization: Bearer $WASMOS_TOKEN" \
    -X POST -H 'Content-Type: application/json' \
    -d '{"args":[]}' \
    http://localhost/procedures/wasmos.components.list
```

The bootstrap token is unlinked on graceful daemon shutdown, so a
`docker stop wasmos` cycle regenerates it on the next boot.

**Stop**:
```sh
docker stop wasmos
```

## uid ownership gotcha

The distroless nonroot user (uid 65532) needs write access to
`/var/run/wasmos` and `/var/lib/wasmos`. Both dirs are pre-created in
the image (via the builder stage) with the correct 65532 ownership,
so **docker-managed named volumes work out-of-box**:

```sh
docker volume create wasmos-run
docker volume create wasmos-state
docker run -d --name wasmos \
    -v wasmos-run:/var/run/wasmos \
    -v wasmos-state:/var/lib/wasmos \
    wasmos-daemon-base:latest
```

**Bind-mounts** from a host directory are trickier — Docker mounts the
host dir on top of the image's pre-created dir, losing the ownership.
Fix: `chown 65532:65532 /path/on/host` before mounting.

## macOS colima / Docker Desktop bind-mount limitation

`chmod 0600` on the socket file **fails on colima/OrbStack bind mounts
that live on macOS APFS** — those shared-file layers don't support
the Linux chmod syscall on files, and the daemon treats chmod failure
as fatal. Symptom in the container log:
```
Error: chmod 0600 /var/run/wasmos/tegmentum.sock: Invalid argument (os error 22)
```
Workarounds (pick one):
- **Use docker named volumes instead of macOS bind mounts** for
  `/var/run/wasmos` (recommended; native Linux ext4 in the VM,
  chmod works).
- Run on a Linux host where the mount actually is Linux ext4.

Followed as a daemon-side robustness follow-up: the daemon should
treat chmod failure as WARN-not-fatal on filesystems that don't
support it. (Task tracked in the session inventory.)

## Talking to the socket

**On Linux hosts**, bind-mount + curl-from-host works:
```sh
mkdir -p /tmp/wasmos-run && sudo chown 65532:65532 /tmp/wasmos-run
docker run -d -v /tmp/wasmos-run:/var/run/wasmos wasmos-daemon-base
curl --unix-socket /tmp/wasmos-run/tegmentum.sock http://localhost/
```

**On macOS colima/OrbStack**, use docker named volumes + a sidecar
curl container that shares the volume:
```sh
docker volume create wasmos-run
docker run -d --name wasmos -v wasmos-run:/var/run/wasmos wasmos-daemon-base
docker run --rm --user 65532 \
    -v wasmos-run:/sock curlimages/curl:latest \
    --unix-socket /sock/tegmentum.sock http://localhost/
```
`--user 65532` on the curl container matters — the socket is 0600 owned
by that uid.

## Bootstrap token path in the container

The daemon writes the bootstrap admin grant token to
`$XDG_RUNTIME_DIR/wasmos-daemon-<uid>.bootstrap-token`. In the container
`XDG_RUNTIME_DIR` isn't set, so the daemon's `paths.rs` fallback lands
the file at `/tmp/wasmos-daemon-65532.bootstrap-token` — NOT under
`/var/run/wasmos/`. Two ways to surface it to the operator:

1. Bind-mount `/tmp` from the host as well:
   `-v /tmp/wasmos-tmp:/tmp` — token appears at
   `/tmp/wasmos-tmp/wasmos-daemon-65532.bootstrap-token` on the host.
2. Set `XDG_RUNTIME_DIR=/var/run/wasmos` in the container env — the
   token then lands in the same dir as the socket.

Option 2 is cleaner; consider making it the image default in a
follow-up.

## Health check advice

Because the base has no `curl`, target-specific images layer their own.
Two common patterns:

**Pattern A — sidecar curl container**: docker-compose / K8s runs a
tiny sidecar with `curl` that pings the socket over a shared mount.
Adds complexity; only worth it in multi-container settings.

**Pattern B — Rust health probe binary**: bake a second static ELF
into the debug variant (`wasmos-daemon-health`) that does one
socket-request-and-exit-with-code. Adds ~500 KB. This is what a
production image should do.

The base image does neither — target-specific adapters pick.

## Cross-references

- `crates/wasmos-daemon/README.md` — daemon docs (env vars, CLI, ADRs).
- `deploy/container/cloudflare/` (F2) — Cloudflare Containers adapter.
- `deploy/container/fly/` (F3) — Fly.io Machines adapter.
- `deploy/container/generic/` (F4) — vanilla Docker/K8s reference.
