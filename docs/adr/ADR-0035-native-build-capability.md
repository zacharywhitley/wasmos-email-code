# ADR 0035 — Native build capability: Cargo as a wasmos capability, not VM access

- **Status:** Accepted (2026-10-01)
- **Date:** 2026-10-01
- **Related:** [ADR-0021](ADR-0021-wasmos-host-capability-authority.md)
  (capability authority); the WasmMachine Native Build Capability
  design brief (pasted into D-106 implementation session)

## Context

Some workloads a wasmos-hosted agent will reach for cannot
realistically execute as Wasm with acceptable performance.
Rust compilation is the first and clearest example: running
rustc + LLVM inside Wasm introduces substantial complexity and
unacceptable compile time, and the obvious fallback — exposing
the host to the agent as a general-purpose Linux machine —
unnecessarily broadens authority.

The agent needs `cargo`. It does not need:

- a VM;
- SSH;
- cloud credentials;
- infrastructure selection;
- networking configuration;
- worker lifecycle management.

An implementation that gave the agent `vm.acquire()` would
collapse the central wasmos security posture back into
"the agent runs on a general computer that happens to be
behind Wasm," which is the opposite of what wasmos exists to
provide.

## Decision

Native execution is **an implementation mechanism for wasmos
capabilities**, not a capability of its own.

Specifically:

1. **Agent authority is a named capability (`cargo`), never
   compute.** The agent sees a `cargo` command; the broker and
   providers below it are opaque.
2. **The Cargo capability describes what it needs, not how to
   create it.** It constructs an `ExecutionRequirement` and
   hands it to a broker.
3. **The broker owns provider selection and worker lifecycle.**
   It leases a `WorkerLease` with an opaque worker identity;
   infrastructure details (Firecracker, GCP, Fly, …) never
   appear in the lease.
4. **Providers own infrastructure.** They are the only layer
   that knows a VM exists. The same `ExecutionProvider` trait
   admits a local-process provider, a Firecracker-microVM
   provider, and remote providers wrapping the existing
   `~/git/{aws,gcp,flyio,digitalocean,azure}-wasm` crates.
5. **Each boundary attenuates authority.** Claude may invoke
   cargo; Cargo may request native Rust execution; the broker
   may lease approved compute; only the provider may provision
   infrastructure.

### Layer invariants

```text
Agent         ──▶ Capability          (what the agent invokes)
Capability    ──▶ ExecutionRequirement (what the environment needs)
Broker        ──▶ ExecutionProvider    (which provider satisfies)
Provider      ──▶ Infrastructure       (how a worker is produced)
```

A capability MUST NOT reference a specific provider.
A broker MUST NOT reference specific infrastructure.
Only providers may name Firecracker, Fly, GCP, AWS, etc.

### Phase 1 scope (this ADR)

Phase 1 ships the agent-independent foundation:

- `wasmos-exec-broker` — `ExecutionRequirement`, `WorkerLease`,
  `Invocation`, `Execution`, `ExecutionEvent`,
  `ExecutionProvider` trait, `Broker`.
- `wasmos-exec-provider-local` — a single provider that
  dispatches to the host process directly.
- `wasmos-capability-cargo` — the Cargo capability, built
  against the broker alone.
- `wasmos-cargo-cli` — a thin CLI stand-in for the agent that
  exercises the full chain end-to-end.

Later phases (Firecracker microVM provider, workspace
synchronization via ZeroFS, caches, warm pool, snapshots,
remote providers over an authenticated transport, additional
native capabilities) land on top without touching the
agent-facing surface.

### Explicit non-decisions

- No cloud scheduling, cost optimization, warm-pool policy, or
  snapshot management is proposed here. Those are provider or
  broker-policy concerns and land in later ADRs.
- No decision is made about how a wasmos-hosted agent *reaches*
  the Cargo capability. The hook point (Mohabi command resolver,
  wdp-runtime-wasmos exec interception, a WDP wire call, or
  a new WIT interface) is a follow-up decision that depends on
  which guest runtime hosts the agent.

## Consequences

**Good:**

- The authority surface stays "run cargo," not "run a VM."
- Providers can be added, swapped, or retired without any
  change to the Cargo capability.
- The existing `~/git/{aws,gcp,flyio,…}-wasm` libraries can be
  wrapped as providers without altering the broker contract.
- The Phase 1 slice runs on any developer machine with a host
  cargo installed — no Firecracker, no cloud account, no
  virtualization required.

**Tradeoffs:**

- The Cargo capability cannot pass raw host-process semantics
  through unchanged. `Invocation` + `ExecutionEvent` is a
  narrower, intentional surface. Features like PTY attach and
  job-control signals land as explicit extensions rather than
  pass-throughs.
- Workspace handling is explicit: Phase 1 operates on the host
  filesystem; later phases must engineer workspace
  synchronization rather than assuming shared storage.
- Cross-crate motion: `wasmos-capability-cargo` depends on
  `wasmos-exec-broker`, which depends on nothing but tokio /
  async-trait / thiserror. Breaking that direction (e.g. a
  capability reaching for `LocalProvider` directly) is a
  review-blocker.

## Alternatives considered

- **Expose a `compute.acquire()` capability to agents.**
  Rejected — collapses the authority model (§34 of the design
  brief). Preserved as "do not do this" in the ADR so the
  reasoning survives.
- **Shell out to a host binary from the guest directly.**
  Rejected on the same grounds, plus it offers no typed
  resource description and no provider substitutability.
- **Start with Firecracker.** Rejected per Phase 1 of the
  design brief: prove the abstraction first with a local
  provider, then move the implementation behind the trait
  without changing callers.
