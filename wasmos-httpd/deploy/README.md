# deploy/

Two deployment shapes for `wasmos-httpd`, both real, both minimal:

| Flavor | Path | When to pick |
|---|---|---|
| **Docker** | [`docker/`](docker/) | Anything containerised: local dev, CI end-to-end, Docker/Compose/Podman hosts, cloud VMs that already run containers, immutable per-version image tags. |
| **systemd** | [`systemd/`](systemd/) | Long-lived Linux VMs / bare metal you administer directly. No container runtime dependency, tight cgroup/namespace hardening, `journalctl` for logs, `systemctl` for lifecycle. |

Both flavors run the exact same `wasmos` binary; both default to
`wasmos http serve` on `0.0.0.0:8080` against a `.wasm` component
supplied by the operator (bind-mounted in Docker, sitting at
`/var/lib/wasmos/app.wasm` under systemd). Swap the subcommand
(`gateway`, `serve-duplex`, `registry serve`) via a downstream image
CMD or a `systemctl edit` drop-in — the deployment scaffolding
doesn't change.

## Not here (yet)

- **Kubernetes** — a `Deployment` + `Service` (and eventually a
  small operator for the `registry` control plane) is a separate
  direction; the Docker image published from `docker/` is the input.
- **cloud-init** — a `cloud-config` that installs the binary, drops
  the unit, and boots a component from a URL is the natural next
  step for the systemd flavor.
- **Nomad** — a `job` spec would reuse the Docker image and mostly
  restate what's in `docker/README.md` with Nomad-specific
  `resources`, `service`, and `template` stanzas.

None of the above are blockers for the two flavors present here —
they compose on top.
