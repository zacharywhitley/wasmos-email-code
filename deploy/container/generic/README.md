# wasmos-daemon generic-Docker adapter

F4 of the container arc — reference `docker-compose.yml` and Kubernetes
manifests for self-hosted / dev / CI / AWS ECS / GCP Cloud Run
deployment. This is the **least opinionated** target: no cloud-provider
bindings, no proprietary ingress, no serverless-specific tricks.

Target-specific adapters (F2 Cloudflare Containers, F3 Fly.io Machines)
layer their own configuration on top of the base image; this dir shows
what "vanilla" looks like.

## Files

| File | Runtime | Purpose |
|---|---|---|
| `docker-compose.yml` | Docker Compose | Single-daemon service with named volumes for socket + audit. Reference for local dev, CI, self-hosted. |
| `kubernetes/statefulset.yaml` | Kubernetes | Single-replica StatefulSet + audit PVC + headless Service. Reference for k8s deploy. |

Neither is production-ready without an operator's own overlay for
resource limits, backup, monitoring, ingress. **Read the file
comments** — they call out every knob and every gotcha explicitly.

## Docker Compose quickstart

```sh
# From the repo root:
docker compose -f deploy/container/generic/docker-compose.yml up -d

# Read the bootstrap admin token (uid 65532 required):
docker compose -f deploy/container/generic/docker-compose.yml exec \
    --user 65532 wasmos \
    cat /var/run/wasmos/wasmos-daemon.bootstrap-token
```

Talk to the daemon via a sidecar container that mounts the same
`wasmos-run` volume:

```sh
docker run --rm --user 65532 \
    -v generic_wasmos-run:/sock curlimages/curl:latest \
    --unix-socket /sock/tegmentum.sock http://localhost/
# → {"status":"ok","runtime":{"id":"...","state":"ready"}}
```

The volume name is `generic_wasmos-run` — docker-compose prefixes the
service dir name (`generic`) to volumes it creates. Adjust if you
`docker-compose -p <project>` differently.

**Stop:**
```sh
docker compose -f deploy/container/generic/docker-compose.yml down
# Add --volumes to also delete the audit history.
```

## Kubernetes quickstart

```sh
kubectl apply -f deploy/container/generic/kubernetes/statefulset.yaml
kubectl wait --for=condition=ready pod/wasmos-0 --timeout=60s

# Read the bootstrap token from the pod:
kubectl exec wasmos-0 -- cat /var/run/wasmos/wasmos-daemon.bootstrap-token
# (Requires the pod's runAsUser=65532 to have read access — the
# manifest's securityContext already sets this.)

# Talk to the daemon from a debug pod:
kubectl run wasmos-cli --rm -it --restart=Never \
    --image=curlimages/curl:latest \
    --overrides='{"spec":{"containers":[{"name":"wasmos-cli","image":"curlimages/curl:latest","command":["sh"],"volumeMounts":[{"name":"sock","mountPath":"/sock"}]}],"volumes":[{"name":"sock","emptyDir":{"medium":"Memory"}}]}}' \
    -- --unix-socket /sock/tegmentum.sock http://localhost/
```

For inter-pod communication, share the socket via a `hostPath` volume
(both pods must run on the same node — enforce via nodeAffinity) or
layer a socat sidecar that proxies HTTP→UDS.

## HTTP ingress

If you need cluster-wide RPC (rather than same-node access), add a
`socat` sidecar to the StatefulSet template that translates TCP→UDS:

```yaml
- name: socat
  image: alpine/socat:1.8
  args:
    - TCP-LISTEN:8080,fork,reuseaddr
    - UNIX-CONNECT:/var/run/wasmos/tegmentum.sock
  volumeMounts:
    - name: wasmos-run
      mountPath: /var/run/wasmos
  ports:
    - name: http
      containerPort: 8080
```

Then add a `Service` with `port: 80, targetPort: 8080` that selects
the same pods, and expose that via Ingress / LoadBalancer per your
cluster's convention. **NB**: HTTP-over-TCP loses the Unix-socket
peer-uid identity — every request looks anonymous to the daemon, so
the capability-authority auth layer becomes the sole enforcement
point. That's fine (it always was, per G3) but worth stating.

## Resource sizing

Idle daemon: ~50 MiB RSS. With one loaded component: ~80-150 MiB
depending on the component's linear-memory. Under load: budget per
component's expected `linear_memory_pages` × 64 KiB plus wasmtime's
per-instance overhead (~2 MiB).

CPU: request `100m`, limit `1000m` is a sensible starting envelope for
mixed procedure-call workloads. Compute-heavy components override.

Audit storage: ~500 bytes per audit record (rough — depends on
argument-hash + principal length). 1 GiB in the PVC template covers
~2M records; adjust if your retention window differs.

## Backups

The daemon's persistent state is entirely in `/var/lib/wasmos/audit.db`
(SQLite via secure-log-sqlite). Snapshot this file for backup — the
`SecureLog::checkpoint(stream_id)` procedure is the operator-facing
consistent-snapshot mechanism; see `crates/wasmos-audit` for the
higher-level API.

**Do NOT concurrently write to the DB file from a snapshot tool** —
use `sqlite3 .backup` or an LVM/EBS snapshot instead of a naive
`cp`. Corruption of the audit chain invalidates provenance.

## Cross-references

- `deploy/container/base/README.md` — base image docs (env vars,
  uid gotchas, macOS colima limitations).
- `crates/wasmos-daemon/README.md` — daemon internals, CLI subcommands,
  ADR references.
- `deploy/container/cloudflare/` (F2, TBD) — Cloudflare Containers.
- `deploy/container/fly/` (F3, TBD) — Fly.io Machines.
