# Native Build Capability — Roadmap

**Scope:** everything from the pasted WasmMachine Native Build
Capability design brief that is NOT shipped in ADR-0035 Phase 1
(commit `fbadbac5`).

**Status:** 2026-10-01 — Phase 1 landed; everything below is open
work.

**Related:**
- `docs/adr/ADR-0035-native-build-capability.md` — layer invariant
  and Phase 1 scope (committed).
- Design brief (pasted into D-106 implementation session) — the
  40-section source of truth for every item below.

---

## What already works (Phase 1)

For orientation. These items are **done** and are only here so the
rest of this doc reads cleanly against the brief:

- Brief §9 vocabulary (`ExecutionRequirement`, `WorkerLease`,
  `Invocation`, `Execution`, `ExecutionEvent`).
- Brief §10 broker API (`acquire`, `execute`, `release`).
- Brief §11 provider trait (`ExecutionProvider`) with one impl:
  `LocalProvider` (process-level, no sandbox).
- Brief §8 Cargo capability — argv → requirement → broker.
- Brief §37 vertical slice — proven e2e against a hello crate
  with correct exit-code propagation (0, 1, 101).
- Brief §39 architectural invariant — captured in ADR-0035.

Everything else below is pending.

---

## Phase 2 — Broker policy & observability

Ship a broker that is still infrastructure-free but gives operators
hooks for the choices Phase 1 hard-coded.

- **Provider scoring, not first-fit.** Current `acquire` picks the
  first provider whose `can_satisfy = true`. Introduce a scoring
  interface so providers return a cost tuple (latency, data
  locality, dollar cost) that a policy ranks.
  Brief §32.
- **Lease renewal + inspection.** `renew`, `cancel`, `inspect`
  on the broker surface. Brief §10, §21.
- **Per-stage timing + cache metrics.** The brief lists a specific
  set (`command_resolution_ms`, `broker_acquire_ms`, …). Emit
  these as `tracing` spans + a prometheus-compatible exporter.
  Brief §29.
- **Pre-execution retry policy.** Automatic retry on failures
  before `execute` begins (e.g. provider boot flake), bounded by
  attempt count + wall clock. Automatic retry after `execute`
  starts is explicitly OUT. Brief §28.
- **Failure taxonomy.** The brief enumerates distinct failure
  modes (`WorkerUnavailable`, `WorkspaceSyncFailed`, …). Current
  `BrokerError` is minimal; grow it to cover the taxonomy and
  keep infrastructure failures distinct from command failures.
  Brief §27.
- **Agent-facing diagnostics.** Rephrase provider errors so an
  agent-visible message ("cargo: native execution worker
  unavailable; retrying") is produced by the broker, not the
  provider. Brief §27.

**Depends on:** nothing new. Pure additive work on Phase 1 crates.

---

## Phase 3 — Firecracker microVM provider

Replace the local provider's position of "the only one" by shipping
a real sandboxed provider. The brief recommends Firecracker; the
crate name below reflects that but the trait does not.

- **`wasmos-exec-provider-firecracker` crate.** Implements
  `ExecutionProvider`. Owns the Firecracker API socket + jailer +
  per-VM lifecycle. Brief §13.
- **Minimal Linux image.** Kernel + the smallest userspace that
  runs the build agent. No SSH, no systemd by default, no package
  manager at runtime, no cloud credentials. Brief §12.
- **Build-agent daemon.** PID 1 (or close to it). Listens on
  vsock; accepts an `ExecuteRequest`, streams `Started`, `Stdout`,
  `Stderr`, `Exited`, `Failed`, `FilesystemChanged`, `Artifact`
  events back. Versioned protocol framed with a short header +
  length-prefixed payloads. Brief §14.
- **Lease-authenticated handshake.** The build agent accepts a
  `WorkerLease`-derived capability token on connect and rejects
  anything else. Brief §22.
- **Automatic teardown.** On `release`, destroy the VM. Warm-pool
  work is a later phase. Brief §25.

**Depends on:** Phase 1 trait; the Phase 2 observability surface
is useful but not blocking.

**Carries no infrastructure change above:** the Cargo capability
compiles unchanged; swapping `LocalProvider` for
`FirecrackerProvider` in `wasmos-cargo-cli` is a one-line change.

---

## Phase 4 — Workspace integration

Phase 1 operates on the host cwd. The brief argues against making
tar/upload/tar/download the production design.

- **`wasmos-exec-workspace` crate.** Shared vocabulary: workspace
  id, workspace generation (content-addressed), namespace split
  (`/workspace`, `/target`, `/cache/cargo`, `/cache/rustc`,
  `/tmp`). Brief §15, §16, §17.
- **ZeroFS-backed data plane.** The brief names ZeroFS specifically
  as the natural candidate. Build a worker-side mount that lazily
  fetches on read + writes mutations back. Brief §15.
- **Workspace generations.** Capability publishes a `source` and a
  `generation`; worker operates against that generation. On exit,
  the worker commits any source mutations back as generation
  N+1 (so `cargo fmt`, `cargo fix`, `build.rs`-generated files
  propagate). Brief §16.
- **Artifact namespace.** `/target` is explicit output; capability
  decides whether to publish it back to the workspace or discard.
  Brief §17.
- **Change classification.** Distinguish source mutations, build
  artifacts, cache mutations, temporary files on the way back.
  Brief §16.

**Depends on:** Phase 3 (worker protocol must know how to mount a
ZeroFS workspace).

---

## Phase 5 — Persistent caches

Builds without caches are correct but slow and feel too remote.

- **Cargo registry + Git cache.** Content-addressed, cross-tenant
  only for immutable public content. Brief §18.
- **`sccache` or equivalent.** Compiler cache keyed by
  architecture, Rust version, target triple, Cargo.lock, flags,
  features, and inputs. Brief §18.
- **`target/` cache.** Per workspace × profile × features × target.
  Persistent between builds. Brief §17.
- **Cross-tenant safety.** Caches MUST NOT become an authority
  channel. Any shared cache row must be content-addressed and
  from immutable/public sources until a design doc establishes a
  secure private sharing model. Brief §18.
- **Cache-hit telemetry.** The metrics named in §29
  (`cargo_registry_hit`, `compiler_cache_hit`, `target_cache_hit`)
  surface via the Phase 2 exporter.

**Depends on:** Phase 4 (so caches have a durable store adjacent
to the workspace); Phase 2 metrics.

---

## Phase 6 — Warm pool

- **Lifecycle states.** `COLD`, `BOOTING`, `READY`, `LEASED`,
  `RESETTING`, `DEAD` on each worker. Brief §19.
- **Scheduler.** Keep N `READY` workers per architecture × env.
  Lease the oldest `READY`; replace from the pool. Brief §19.
- **Reset semantics.** On release, choose destroy vs reset. A
  `RESETTING` worker that can be proven clean rejoins `READY`;
  else goes to `DEAD`. Brief §25.
- **Idle timeout + hard job timeout** on every lease. Brief §21.

**Depends on:** Phase 3 provider; Phase 2 metrics for sizing
decisions.

---

## Phase 7 — Snapshot workers

- **Baseline snapshot pipeline.** Boot kernel + userspace, start
  the build agent, warm the filesystem/cache metadata, snapshot.
  Brief §20.
- **Restore + reconnect.** Agent listener resumes after restore;
  broker opens a fresh vsock connection — do NOT assume existing
  connections survive restore. Brief §20.
- **CPU-model-aware pool.** Scope snapshot pools to compatible
  host classes rather than treating snapshots as universally
  portable. Brief §20.
- **Snapshot ownership.** Snapshot creation + restore are
  provider-local. The broker does not know snapshots exist.
  Brief §20.

**Depends on:** Phase 3 + Phase 6.

---

## Phase 8 — Remote providers

The current repository already contains API libraries for every
major cloud: `~/git/{aws,gcp,flyio,digitalocean,azure}-wasm`.
Phase 8 wraps each as an `ExecutionProvider`.

- **`wasmos-exec-provider-flyio` crate.** Wraps `flyio-core`'s
  Machines API: `POST /v1/apps/{app}/machines` on `acquire`,
  stream exec results, DELETE on release. The flyio-wasm layout
  (`-core` rlib + `-guest` wasm + `-cli`) is already the right
  shape — the provider is a native rlib that imports `flyio-core`.
- **`wasmos-exec-provider-gcp` crate.** Wraps `gcp-core`'s
  Cloud Run Jobs API, or Compute Engine Instances if an
  interactive build-agent lease is required.
- **`wasmos-exec-provider-aws` crate.** Wraps `aws-wasm`'s API
  surface (sigv4-signed). ECS/Fargate task per lease is the
  initial pattern.
- **`wasmos-exec-provider-digitalocean` crate.** Droplet per
  lease; TTL + firewall per lease.
- **Authenticated transport to the build agent.** Each provider
  needs a vsock-equivalent for cloud workers — initially an
  mTLS'd HTTP/2 tunnel to the build-agent daemon. The transport
  is provider-local; the broker still sees only a lease.
- **Credential scoping.** Build-agent requests MUST pass only
  the credentials this specific operation needs, scoped by
  lease TTL. Brief §24.

**Depends on:** Phase 3 build-agent protocol (the daemon's wire
format is reused across providers).

---

## Phase 9 — Additional native capabilities

Only after Cargo is stable per the brief.

- **`wasmos-capability-clang`** — C/C++ compilation. Different
  `EnvironmentReq.family`, same broker.
- **`wasmos-capability-go`** — Go toolchain.
- **`wasmos-capability-node`** — node + native modules build.
- **`wasmos-capability-xcode`** — macOS worker required; needs
  a macOS provider.
- **`wasmos-capability-cuda`** — GPU workloads; needs a
  GPU-attached provider.
- **`wasmos-capability-android`** — Android SDK builds.

All of them land as **capability crates**, never as new broker
APIs. The broker learns a new provider class only when a
capability needs an architecture or environment no existing
provider offers.

---

## Agent hook point — unresolved

The design brief assumes an "exec interception" point inside
Mohabi / WasmMachine. Our current reality:

- Claude Code runs on **StarlingMonkey** today, not Mohabi (per
  D-105 session notes). StarlingMonkey components have no spawn
  primitive.
- Mohabi engine-core is a plain SpiderMonkey realm with no
  web-platform / WASI surfaces (D-105 verification).

Three plausible options, none decided:

1. **WDP wire call.** Teach `wdp-server` to expose
   `native-exec.cargo` as a WDP method. Agents reach it through
   the wire; the capability sits on the server side. Simplest
   integration today — Claude Code's Bash tool is already a wire
   call to the server.
2. **StarlingMonkey host import.** Add a `wasmos:exec/cargo`
   WIT world and have `wdp-runtime-wasmos`'s linker satisfy it
   with the capability. Only works for agents that run as
   StarlingMonkey components.
3. **Mohabi `host-callbacks`.** When (if) Claude Code moves to
   Mohabi, surface `cargo` via `host-callbacks`. The current
   `host-callbacks` interface is primitive-only, so this needs
   either a new interface or a JSON-RPC-over-callback pattern.

**Open decision — not implemented here.** This belongs in an
ADR-0036 that follows ADR-0035 by picking the hook or declaring
all three equally valid and specifying the surface for whichever
is implemented first.

---

## Non-goals (preserved verbatim from brief §4)

The first implementation SHOULD NOT attempt to provide:

- arbitrary VM management to Claude
- SSH access to workers
- general-purpose persistent Linux machines
- complete remote shell semantics
- arbitrary OCI workload scheduling
- Kubernetes integration
- multi-cloud scheduling (beyond provider selection)
- GPU workloads (Phase 9 covers one specific CUDA capability)
- macOS compilation (Phase 9)
- Windows compilation
- automatic cost optimization (Phase 2 lays groundwork, no policy)
- transparent migration of running jobs

These can be added later without changing the agent-facing
Cargo interface — that is the point of the layering.

---

## Dependency summary

```text
Phase 1 (DONE) ──┬──▶ Phase 2 (policy + obs)
                 │
                 ├──▶ Phase 3 (Firecracker provider)
                 │         │
                 │         ├──▶ Phase 4 (workspace sync)
                 │         │         │
                 │         │         └──▶ Phase 5 (caches)
                 │         │
                 │         ├──▶ Phase 6 (warm pool)
                 │         │         │
                 │         │         └──▶ Phase 7 (snapshots)
                 │         │
                 │         └──▶ Phase 8 (remote providers)
                 │
                 └──▶ Phase 9 (additional capabilities, any time
                                after Phase 1 — Cargo must be
                                stable first)

Agent-hook ADR-0036: unordered; any time after Phase 1.
```
