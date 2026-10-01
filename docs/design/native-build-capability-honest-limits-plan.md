# Native Build Capability — Honest-Limits Implementation Plan

**Scope:** every TODO / scaffold marker left behind by the Phase 1-9
roadmap commits. Each item here is work that must still land before
the native build capability is production-complete.

**Status:** 2026-10-01 — written after commit `9a16df1da`.

**Related:**
- `docs/design/native-build-capability-roadmap.md` — the overall
  phase plan.
- `docs/adr/ADR-0035-native-build-capability.md` — layer invariant.
- `docs/adr/ADR-0036-native-build-capability-hook-point.md` —
  deferred agent-hook-point decision.

---

## How to read this plan

Each item has four fields:

- **Where** — exact file + line region or crate the TODO lives in.
- **What** — the specific missing behavior.
- **How** — the implementation sketch, concrete enough that a
  follow-up session can execute it without re-deriving the design.
- **Validation** — what proves it works; which platform is
  required.

Items are ordered by dependency: finish the earlier ones first.

Rough size tags: **S** < 1 session, **M** 1-2 sessions, **L** 2-4
sessions, **XL** multi-week.

---

## Group A — Phase 1 LocalProvider gaps

Items the agent-stand-in CLI already exercises, so new work doesn't
affect capability callers. Low-risk starting slices.

### A1. LocalProvider cannot enforce `NetworkPolicy::Offline` (S)

- **Where.** `crates/wasmos-exec-provider-local/src/lib.rs`
  `can_satisfy` + the tracing::warn in that method.
- **What.** Today Offline is logged and ignored. A capability that
  asks for Offline gets host-level network access anyway. This is
  documented but is a real limit.
- **How.** On Linux, use network namespaces: `unshare(CLONE_NEWNET)`
  before `execvp`. On macOS/Windows, refuse the request with a
  clear "local provider cannot enforce Offline on this platform;
  route to a sandboxed provider" diagnostic. Place the Linux-only
  code behind `#[cfg(target_os = "linux")]`; a cross-platform
  helper picks between enforcement and refusal.
- **Validation.** Linux unit test spawns `curl http://1.1.1.1`
  inside the provider with Offline policy; expect connection
  failure. macOS unit test asserts the clear-diagnostic refusal.

### A2. LocalProvider doesn't thread a `Workspace` handle (S)

- **Where.** `crates/wasmos-exec-provider-local/src/lib.rs`
  `execute()` uses `invocation.cwd` directly.
- **What.** Phase 4 shipped the `Workspace` trait, but Phase 1's
  provider doesn't consume it. Capability code can't yet ask for
  workspace semantics (generation tracking, namespace split) when
  running locally.
- **How.** Add an optional `Workspace` to `Invocation` (behind an
  `Option`), threaded through the broker transparently. When
  `Some`, local provider maps `invocation.cwd` to
  `workspace.namespace_path(Namespace::Workspace)` and sets
  `$CARGO_TARGET_DIR` to the `Target` namespace path. On exit,
  invoke `workspace.commit_workspace()` on a side-channel event
  the capability can observe.
- **Validation.** Integration test: capability acquires a
  `LocalWorkspace`, runs `cargo build`, asserts
  `commit_workspace()` returns a child generation and
  `/target/debug` is populated.

### A3. CLI stand-ins for clang/go/node (S)

- **Where.** `crates/wasmos-{clang,go,node}-cli/` — do not exist
  yet.
- **What.** `wasmos-cargo` is the agent stand-in for Cargo. The
  three new Phase-9 capabilities have no equivalent binary.
- **How.** Three thin binary crates following
  `wasmos-cargo-cli/src/main.rs` verbatim — swap `CargoCapability`
  for the appropriate type, adjust the argv prefix insertion
  (`argv[0] = "clang"`, etc.), reuse the §29 metric wiring and
  diagnostic translation.
- **Validation.** Each binary should answer `--version` on a host
  with the respective toolchain installed, through the full
  broker chain, producing §29 metrics in `WASMOS_<X>_LOG=info`.

---

## Group B — Phase 3 Firecracker provider gaps

Everything in Phase 3 Firecracker beyond "trait slot occupied."
Linux + KVM required to validate.

### B1. vsock integration — `open_vsock` (M, Linux-only)

- **Where.** `crates/wasmos-exec-provider-firecracker/src/lib.rs`
  — `fn open_vsock(cid: u32)` currently returns
  `ErrorKind::Unsupported` on all platforms.
- **What.** The Firecracker build-agent protocol runs over vsock
  from host to guest. tokio has no built-in `AF_VSOCK` type.
- **How.** Two options:
  1. **`vsock` crate (preferred).** Pull in `vsock = "0.5"` behind
     a `cfg(target_os = "linux")` dependency. It provides blocking
     `VsockStream`; wrap in `tokio::io::unix::AsyncFd` to make it
     async-aware. One ~80-line adapter in
     `crates/wasmos-exec-provider-firecracker/src/vsock.rs`.
  2. **Raw libc.** `socket(AF_VSOCK, SOCK_STREAM, 0)` + a tokio
     `AsyncFd` wrapper. Smaller dep footprint, more code.
  Return `AsyncRead + AsyncWrite + Unpin` so the existing
  `agent_session` loop works unchanged.
- **Validation.** Linux-only unit test opens a loopback vsock
  pair (`AF_VSOCK` to CID=1), echoes a protocol frame, confirms
  round-trip. No KVM required for this slice.

### B2. Firecracker API-socket PUTs on boot (M, Linux-only)

- **Where.** `crates/wasmos-exec-provider-firecracker/src/lib.rs`
  — `launch_vm` under `#[cfg(target_os = "linux")]` has the
  `TODO: implement API-socket PUT` comment.
- **What.** Firecracker exposes its REST API over a Unix domain
  socket. Must configure the VM before issuing `InstanceStart`.
- **How.** Six sequential PUT calls over a hyper client wired
  through a `hyperlocal`-style UDS connector:
  1. `PUT /boot-source` — `kernel_image_path` + boot args
  2. `PUT /drives/rootfs` — `path_on_host` + read-write
  3. `PUT /machine-config` — vcpu_count + mem_size_mib
  4. `PUT /vsock` — guest CID + udds path if any
  5. (optional) `PUT /network-interfaces/eth0` for policy
     enforcement (tap device managed by caller)
  6. `PUT /actions` body `{"action_type":"InstanceStart"}`
  Each call is JSON; errors surface as `BrokerError::WorkerBootFailed`
  with the response body in `reason`.
  The hyper + hyper-util + http + http-body-util deps are already
  in Cargo.toml.
- **Validation.** Linux + KVM required. Integration test
  launches a VM with a tiny initrd that prints a known string on
  the vsock; assert the host reads it. Image artifacts live under
  `tests/fixtures/firecracker/` (built out-of-tree; not vendored).

### B3. Jailer integration (M, Linux-only)

- **Where.** `FirecrackerConfig.jailer_binary` is held but
  unused.
- **What.** Firecracker's `jailer` is the chroot + cgroup +
  seccomp wrapper that moves the VM into an isolation sandbox.
  Running without it is unsafe for production.
- **How.** When `config.jailer_binary.is_some()`, replace the
  direct `Command::new(firecracker_binary)` with
  `Command::new(jailer_binary)` and the standard jailer argv
  (`--id`, `--exec-file`, `--uid`, `--gid`, `--chroot-base-dir`,
  …). The jailer re-execs firecracker inside the chroot; API
  socket + rootfs paths adjust to the chroot-relative view.
- **Validation.** Same KVM integration test as B2 but with
  `jailer_binary = Some(…)`. Assert the VM comes up successfully
  and that `/proc/<fc-pid>/root` is the chroot.

### B4. Rootfs copy-on-write (S, Linux-only)

- **Where.** `launch_vm` currently symlinks the rootfs template.
- **What.** Multiple concurrent VMs sharing one rootfs with
  read-write mode will corrupt each other. Current code is a
  stub.
- **How.** Three options in preference order:
  1. **`reflink`** via `std::os::linux::fs::copy_file_range` or
     the `reflink` crate — instant copy-on-write on ext4/btrfs/xfs.
     Preferred when the filesystem supports it.
  2. **`overlayfs`** per-VM overlay: `mount -t overlay …` with
     lowerdir = template, upperdir = per-VM scratch. Requires
     root (jailer provides it).
  3. **Plain `cp`** fallback for filesystems that do neither.
     Slow but correct.
- **Validation.** Linux integration test spawns two VMs
  concurrently, writes different content to `/etc/hostname` in
  each, asserts no cross-contamination.

### B5. Capability token hardening (S)

- **Where.** `acquire` in Firecracker provider — token is derived
  from a nanosecond timestamp.
- **What.** The brief §22 lease-authenticated handshake relies on
  a token the build-agent can verify. Nanoseconds are predictable
  and short.
- **How.** `rand::rngs::OsRng` → 32 bytes. Bake the hex-encoded
  token into the VM's cmdline (or a tiny config file injected via
  initrd); build-agent reads it on boot and compares against
  `AuthHello.capability_hex`. `rand` is already a transitive dep;
  make it direct in the provider's Cargo.toml.
- **Validation.** Unit test: generated tokens have ≥256 bits of
  entropy (statistical sampling, not just "not equal"). Pair with
  the B2 integration test to verify handshake end to end.

### B6. Snapshot bridging to Phase 7 trait (M, Linux-only)

- **Where.** `wasmos-exec-provider-firecracker` doesn't implement
  `wasmos_exec_snapshot::SnapshotCapable`.
- **What.** Phase 7 shipped the trait; no provider implements it.
- **How.** Add an impl using Firecracker's snapshot API (`PUT
  /snapshot/create` + `/snapshot/load`). `snapshot()` pauses the
  VM, dumps memory + state to disk under
  `config.api_socket_dir/snapshots/<id>/`, destroys the live VM.
  `restore_from_snapshot()` boots a new VM from a resumed
  `vm.conf` + memory file, respecting the brief §20 constraint
  that CPU-model mismatches are rejected (compare host
  `/proc/cpuinfo` fields against the snapshot's `host_class`).
- **Validation.** Linux + KVM integration: snapshot a running VM
  with a known agent state, destroy it, restore, confirm the
  agent is reachable and reports the same state.

---

## Group C — Build-agent daemon (does not exist yet)

The Phase-3 protocol crate defines the wire format. There is no
build-agent binary that speaks it inside a worker. This is as big
as any Firecracker-side piece.

### C1. `wasmos-build-agent` daemon crate (L)

- **Where.** New crate — `crates/wasmos-build-agent/`.
- **What.** PID-1-ish daemon running inside the worker rootfs.
  Listens on vsock (or TLS for cloud workers), authenticates a
  single lease, serves one or more `ExecuteRequest` frames, dies.
- **How.**
  - `main.rs` — read `WASMOS_LEASE_TOKEN` from the kernel cmdline
    or `/proc/1/environ`; open the listener; accept one
    connection; run the protocol loop.
  - Protocol loop:
    1. Read `AuthHello`, compare `capability_hex` against the
       baked-in token; mismatch → close + exit non-zero.
    2. Send `AuthAck { version: 1, features: ["v1"] }`.
    3. Read `ExecuteRequest`; validate `cwd` is a path we're
       willing to run in.
    4. `tokio::process::Command::new(argv[0])` with the request's
       argv/env/stdin.
    5. Pump child stdout → `Frame::Stdout`, stderr →
       `Frame::Stderr`.
    6. On child exit, send `Frame::Exited { code }`; close.
  - Signal handling: SIGTERM from the host → cancel the child +
    exit cleanly.
  - Cross-compiles for x86_64-unknown-linux-musl (static binary,
    goes in the rootfs).
- **Validation.** Unit tests on macOS with a loopback
  TCP listener in place of vsock; Linux integration test uses
  real vsock. Integration test for the full "host sends
  ExecuteRequest, daemon runs `/bin/true`, exit event arrives" path.

### C2. Build-agent rootfs image build (L, Linux-only)

- **Where.** New directory — `images/rust-builder/`.
- **What.** The minimal Linux rootfs the Firecracker provider
  boots. Must include the C1 build-agent plus a Rust toolchain.
- **How.**
  - `Dockerfile`-free build using `debootstrap` or Alpine's
    `apk --root`. Target: 400 MiB ext4 after rust toolchain.
  - Install: rustup + Rust stable, cargo, clang, lld,
    pkg-config, cmake, git, CA certificates. The C1 binary is
    `COPY`'d into `/usr/sbin/wasmos-build-agent`.
  - PID-1 is the build-agent (no systemd). On start it reads
    the lease token and waits for a connection.
  - `scripts/build-image.sh` produces `rust-builder.ext4` under
    `/var/lib/wasmos-fc/`. Separate `scripts/build-kernel.sh` for
    the matching vmlinux (upstream LTS, nothing exotic).
- **Validation.** Boot the image under Firecracker on a Linux
  dev workstation; `host-side-test` opens vsock, authenticates,
  asks for `cargo --version`, asserts a reasonable version
  string.

---

## Group D — Phase 8 remote providers

Each cloud provider has three sub-pieces: API calls, worker image
distribution, and tunnel transport. Scaffolded code lives in
`wasmos-exec-provider-{flyio,gcp,aws,digitalocean,azure}` with
clear "Phase-8 scaffold" diagnostics.

### D1. Fly.io provider — real implementation (M)

- **Where.** `wasmos-exec-provider-flyio/src/lib.rs`.
- **What.** Scaffold's `acquire` currently returns the Phase-8
  diagnostic. Needs to call Fly's Machines API, wait for the
  machine to be `started`, open a tunnel to the build-agent
  listening inside.
- **How.**
  1. `acquire`: `POST https://api.machines.dev/v1/apps/{app}/machines`
     with `{image, cpu_count, memory_mb, region, env: {LEASE_TOKEN}}`.
     Poll `GET …/machines/{id}` until `state == "started"`,
     bounded by `req.ttl`.
  2. Open a WireGuard-style tunnel or a Fly-side exec tunnel
     (`POST /machines/{id}/exec` with the build-agent handshake
     bytes).
  3. Return a `WorkerLease` whose `worker_id` is the machine id,
     `execution_capability` is the lease token.
  4. `release`: `DELETE /machines/{id}`.
  5. Depend on `flyio-core` for the API client? Decision deferred
     to the implementation session — the brief lets each provider
     pick (ADR-0035 "providers own infrastructure").
- **Validation.** Integration test gated on
  `FLY_API_TOKEN` env var. Create an ephemeral machine running a
  known build-agent image, run `/bin/true`, assert zero exit.

### D2. GCP provider — real implementation (M)

- **Where.** `wasmos-exec-provider-gcp/src/lib.rs`.
- **How.** Two options; pick one:
  1. **Cloud Run Jobs.** `jobs.run` executes a one-shot container;
     tunnel via Cloud Run's built-in HTTPS endpoint. Downside:
     cold starts can be slow, no vsock, needs HTTPS tunnel for
     the protocol.
  2. **Compute Engine Instances.** `compute.instances.insert`
     with a startup script that runs the build-agent. SSH-less
     tunnel via IAP TCP forwarding (`gcloud iap tcp-forward`).
     Downside: more plumbing; upside: full control.
  Recommend Cloud Run Jobs for first slice (simpler), move to
  CE if latency is unacceptable.
- **Validation.** Gated on `GOOGLE_APPLICATION_CREDENTIALS` +
  `GCP_PROJECT` env vars.

### D3. AWS provider — real implementation (M)

- **Where.** `wasmos-exec-provider-aws/src/lib.rs`.
- **How.** ECS Fargate task per lease:
  - `RunTask` with the build-agent task definition.
  - `DescribeTasks` poll until `lastStatus == "RUNNING"`.
  - ECS Exec (`StartSession` via SSM) opens the tunnel.
  - `StopTask` on release.
  `aws-wasm` already contains sigv4 — use it directly or
  re-implement inline (same decision as D1).
- **Validation.** Gated on `AWS_PROFILE` + VPC+subnet config.

### D4. DigitalOcean provider — real implementation (M)

- **Where.** `wasmos-exec-provider-digitalocean/src/lib.rs`.
- **How.** Droplet per lease. `POST /v2/droplets` with
  `user_data` running the build-agent; poll `GET /v2/droplets/{id}`
  for status. Tunnel over a user-data-provisioned WireGuard
  endpoint (DO doesn't have a built-in exec API). `DELETE
  /v2/droplets/{id}` on release.
- **Validation.** Gated on `DIGITALOCEAN_API_TOKEN`.

### D5. Azure provider — real implementation (M)

- **Where.** `wasmos-exec-provider-azure/src/lib.rs`.
- **How.** Azure Container Instances (ACI). `az container create`
  equivalent via the ARM REST API; `az container exec` for the
  tunnel. ACI starts faster than VMs and has HTTPS exec.
- **Validation.** Gated on Azure service-principal env vars.

### D6. Shared tunnel transport (M)

- **Where.** New crate — `crates/wasmos-exec-tunnel/`.
- **What.** The Firecracker provider uses vsock; cloud providers
  need a tunnel that behaves like vsock from the protocol's point
  of view (just `AsyncRead + AsyncWrite`). Each cloud has a
  different native primitive; the shape above the primitive
  should be shared.
- **How.** `pub trait Tunnel: AsyncRead + AsyncWrite + Unpin`;
  one impl per transport (`WireguardTunnel`, `GcpIapTunnel`,
  `EcsExecTunnel`, `AciExecTunnel`, …). Providers construct
  the right tunnel on `execute()`.
- **Validation.** Each tunnel ships with a tunnel-only round-trip
  test that doesn't need the full build-agent — just echoes
  bytes.

### D7. Build-agent image distribution per cloud (L)

- **Where.** New per-cloud image build directories under
  `images/`. Not vendored.
- **What.** Each cloud needs the C2 rootfs in a format it
  accepts (Fly: machine image via `flyctl deploy`, GCP: Cloud
  Run container, AWS: ECR image + task def, DO: droplet image,
  Azure: ACI image).
- **How.** `scripts/publish-image-<cloud>.sh` builds the C2
  rootfs → cloud-specific format → pushes to the cloud's
  registry. Idempotent; signed; versioned.
- **Validation.** Smoke-test script per cloud that creates a
  worker, runs `wasmos-build-agent --version`, destroys the
  worker.

---

## Group E — Agent hook point (deferred by ADR-0036)

The agent (StarlingMonkey Claude Code today) does not yet reach
the capability. ADR-0036 recorded three options without picking.

### E1. Pick one of ADR-0036's options (S, design)

- **Where.** New ADR — `docs/adr/ADR-003x-<pick>.md`.
- **What.** Decide between: (A) WDP wire call, (B) StarlingMonkey
  host import, (C) Mohabi host-callbacks.
- **How.** Write the ADR picking one, grounded in the current
  agent runtime (StarlingMonkey today) and the authority-model
  preference (per-world-declaration vs per-wire-method). Author
  of this ADR must be a user or project maintainer, not Claude.
- **Validation.** Doc-only. Follow-up work implements the pick.

### E2. Implement the picked hook (M)

- **Where.** Depends on the pick:
  - (A) `crates/wdp-server/src/main.rs` + new WDP method
    `native-exec.cargo`.
  - (B) New `wasmos:exec/cargo` WIT world +
    `wdp-runtime-wasmos` linker satisfier.
  - (C) New Mohabi `host-callback` id with JSON convention.
- **How.** Thread the agent's invocation into a `CargoCapability`
  bound to a `Broker` the server configures. The Broker holds
  whichever provider the deployment picked (local for dev; a
  cloud provider for production).
- **Validation.** The agent runtime running inside the live
  wdp-server actually invokes `cargo build` through the chosen
  surface; stdio surfaces through the agent's normal output
  path.

---

## Group F — Broker policy follow-ups

Phase-2 shipped observability + retry + taxonomy. Policy (scoring)
was explicitly deferred.

### F1. Provider scoring + ordered selection (M)

- **Where.** `crates/wasmos-exec-broker/src/lib.rs`
  `Broker::acquire_inner` — currently first-fit.
- **What.** Multiple providers may `can_satisfy` a request;
  first-fit doesn't let a deployment prefer the local provider
  for dev and only fall through to a remote provider when local
  is at capacity.
- **How.** Extend the provider trait with
  `async fn score(&self, req) -> Option<ProviderScore>` (default
  `None`). `ProviderScore { base: u32, latency_ms: u32,
  cost_cents_per_hour: u32 }`. Broker sorts providers by score
  before `acquire`. Phase 1 behavior preserved when all
  providers return `None` — order falls back to registration
  order.
- **Validation.** Unit test with two mock providers at different
  scores; broker picks the lower cost.

### F2. Lease renew / cancel / inspect (S)

- **Where.** `Broker` has `acquire`, `execute`, `release`.
  Brief §10 lists these as potential additions.
- **What.** A long-running agent may want to extend a lease, a
  policy layer may want to force-cancel one, and dashboards want
  to inspect them.
- **How.** Three new broker methods delegating to the provider.
  Default provider impls return `Unsupported`.
- **Validation.** Unit tests via mock provider.

### F3. Metrics exporter beyond `tracing` (S)

- **Where.** Phase 2 emits info spans; no OpenMetrics endpoint.
- **What.** Operators want prometheus-shape pulls.
- **How.** Thin wrapper that counts span field hits (per stage
  `elapsed_ms`, per provider acquire count, …) into a
  `metrics-exporter-prometheus` registry. Behind a feature flag
  on `wasmos-exec-broker`.
- **Validation.** `curl /metrics` returns the §29 metric names.

---

## Suggested landing order

If one person tackles this list in isolation (no parallelism):

```text
A3 → A1 → A2            Group A (3 small slices, 1-2 days)
C1 → C2                 Build-agent + rootfs (groups-of-two)
B5 → B1 → B2 → B3 → B4  Firecracker (lease auth, vsock, API, jailer, cow)
B6                      Snapshot bridge to Phase 7
D6 → D1 → D2 → D3 → D4 → D5  Tunnel trait, then providers one by one
D7                      Image distribution
E1 → E2                 Agent hook decision + implementation
F1 → F2 → F3            Broker policy follow-ups
```

If parallelized (multiple contributors), B / C / D run
independently once the first slice of each lands.

## Explicit non-items

Things that are mentioned in the design brief but are intentionally
NOT part of this plan:

- GPU workloads (brief §4 non-goal; Phase 9's `wasmos-capability-cuda`
  belongs to a different arc).
- Multi-cloud scheduling policy beyond §32 selection (brief §4).
- Automatic job migration between providers (brief §4).
- macOS build workers (brief §4; cover via a future
  `wasmos-exec-provider-macos` only if a project explicitly needs
  it).
- Windows build workers (brief §4).

These remain parked.

## Risks

- **B2 + C2 require real KVM.** CI needs a Linux runner with
  `/dev/kvm`; GitHub Actions free runners don't have this. Plan
  for self-hosted runners or Firecracker-via-nested-virt (slow).
- **D7 is operationally heavy.** Image builds per cloud mean a
  real release process (versioning, signing, rollouts) before any
  cloud provider can be shipped as "ready for production use."
  Treat as its own sub-arc.
- **E1 depends on a product decision.** The agent-runtime pick is
  a user call; blocking on it prevents the whole native build
  capability from being agent-reachable. Can be sidestepped for
  CI usage via the Phase-1 CLI stand-ins.
