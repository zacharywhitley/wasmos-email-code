# MXC integration — reconciliation against the existing wasmos stack

**Status**: Reconciliation (2026-10-10). Precedes Slice 2 implementation.
**Context**: User pasted a 19-section MXC Native Execution Provider
design brief. The brief's §18 directive explicitly instructs:

> First inspect the existing WasmOS repository and identify reusable
> service, identity, authorization, broker, process, and filesystem
> abstractions. Reconcile the proposed module layout and WIT
> interfaces with the actual codebase before implementation.

That inspection reveals that the design brief **substantially
overlaps with ADR-0035 (accepted 2026-10-01, "Native build capability:
Cargo as a wasmos capability, not VM access")**. The brief's Slice 1
and much of its Slice 3–4 work has already shipped. The real new work
is a single provider crate.

## What already exists

| Design-brief name | wasmos reality | Status |
|---|---|---|
| `native-execution-api` crate | `wasmos-exec-broker` (1441 lines) | **Shipped** |
| `ExecutionRequest` struct | `ExecutionRequirement` struct | Shipped |
| `WorkloadSpec` struct | `Invocation` struct | Shipped |
| `ResourceLimits` struct | `Resources` struct | Shipped |
| `ExecutionStatus` enum | `ExecutionEvent` enum (streaming) + `LeaseState` | Shipped |
| `NativeExecutionProvider` trait | `ExecutionProvider` trait | Shipped |
| `ExecutionHandle` trait | `Execution` type + event stream | Shipped |
| `native-execution-broker` crate | `wasmos-exec-broker::Broker` | Shipped |
| `native-execution-worker` crate | execution happens in-provider; see `wasmos-exec-provider-local` | Shipped (different shape) |
| `cargo-service` crate | `wasmos-capability-cargo` (243 lines) | Shipped |
| Agent WIT contract | `wasmos-capability-cargo` wires + `wasmos-cargo-cli` | Shipped |
| TegmentumIAM integration | `identity-wasm/` + `tegmentum-iam` | Shipped (see IAM memory) |
| FortuneCookie authorization | `fortunecookie/` | Shipped |
| `native-execution-mxc` crate | **does not exist** — this is the new work | **To build** |

### Already-landed provider crates

Beyond `wasmos-exec-provider-local`, the broker already has adapter
crates for seven provider targets:

- `wasmos-exec-provider-aws`
- `wasmos-exec-provider-azure`
- `wasmos-exec-provider-digitalocean`
- `wasmos-exec-provider-firecracker`
- `wasmos-exec-provider-flyio`
- `wasmos-exec-provider-gcp`
- `wasmos-exec-provider-local`

A new `wasmos-exec-provider-mxc` fits exactly this slot. The broker
accepts it via `ExecutionProvider` without any trait or capability
changes.

### Already-landed sibling infrastructure

- `wasmos-exec-cache` — build-artifact caching
- `wasmos-exec-metrics` — observability per §14
- `wasmos-exec-pool` — worker pooling
- `wasmos-exec-protocol` — remote worker transport (addresses the
  design's §10 remote-worker deferral)
- `wasmos-exec-snapshot` — snapshot/warm-start
- `wasmos-exec-tunnel` — attached-session plumbing
- `wasmos-exec-workspace` — source staging (addresses §7 of the design)

### Capability crates already live for additional native tools

- `wasmos-capability-cargo`
- `wasmos-capability-clang`
- `wasmos-capability-go`
- `wasmos-capability-node`
- `wasmos-capability-authority`

The brief's Cargo-only MVP maps onto `wasmos-capability-cargo`
unchanged.

## What the design brief got right

- The provider-trait-is-the-boundary separation. ADR-0035 arrived at
  the same design independently.
- Agent sees a capability (`cargo`), never infrastructure. ADR-0035
  §Decision 1 is almost verbatim this.
- Capability attenuates authority at each layer. ADR-0035 §Decision 5.
- The adapter crate is the only one that imports the backend SDK.

## What changes under reconciliation

### Mapping the brief's §15 slicing onto wasmos reality

| Brief slice | wasmos reality | Action |
|---|---|---|
| 1 — Provider-neutral contract | ADR-0035 Phase 1 shipped it | **Skip; use `wasmos-exec-broker`** |
| 2 — MXC Bubblewrap adapter | Does not exist | **Build `wasmos-exec-provider-mxc`** |
| 3 — IAM + FortuneCookie wiring | FortuneCookie integration pattern exists; `wasmos-capability-cargo` already uses capability authority (ADR-0021) | **Verify, don't rebuild** |
| 4 — Cargo capability (WIT, staging, offline deps) | `wasmos-capability-cargo` + `wasmos-exec-workspace` exist | **Point MXC provider at them** |
| 5 — Resource + lifecycle enforcement | `wasmos-exec-provider-local` already does Linux unshare for offline enforcement; cgroup v2 is the natural extension inside the MXC provider | **Implement cgroup v2 inside the MXC provider** |
| 6 — Security + perf qualification | New work — adversarial Cargo corpus is net-new | **Build in Slice 6, after Slice 2 is green** |
| 7 — Production hardening | Rides on existing deploy manifests | **Minimal; mostly config** |

### Revised slicing

Collapsing seven slices into the actual new surface area:

1. **M-Slice 1 (Phase 0 = this doc)** — reconciliation. Zero code.
2. **M-Slice 2 — `wasmos-exec-provider-mxc` crate** — the only MXC-aware code; implements `ExecutionProvider` over `mxc-sdk` v1.0 with the Bubblewrap backend. Includes contract tests against the broker's `ExecutionProvider` test harness.
3. **M-Slice 3 — Integration wiring** — confirm (and if needed add) `wasmos-capability-cargo` dispatches to `wasmos-exec-provider-mxc` on policy match. Verify IAM + FortuneCookie flow applies to the MXC path.
4. **M-Slice 4 — Resource enforcement + cleanup** — cgroup v2 integration inside the MXC provider; cleanup verification; worker health.
5. **M-Slice 5 — Security qualification** — adversarial Cargo corpus against the MXC path.
6. **M-Slice 6 — Perf + production** — benchmarks + observability + feature flag.

Six slices, not seven; and only one (M-Slice 2) involves creating a
new crate. The brief's §15 Slices 3, 4, 6, 7 either map to verification
of existing infra or to small new additions inside the one new crate.

## MXC SDK pin

- Crate: `mxc-sdk`
- Latest version: **1.0.0** (published 2026-10-06; four days old)
- License: MIT
- Upstream: `github.com/microsoft/mxc` (last commit on `main` as of
  the design-brief writing; 493 commits total)
- Rust toolchain: 1.93 per the repo's rust-toolchain file
- Public API: single `v1` module. Keys:
  - types: `ContainerRequest`, `MxcProcess`, `MxcPtyProcess`,
    `ExecutionResult`, `Containment`, `WaitResult`, `Error`, `ErrorCode`
  - fns: `run(request, options)`, `spawn(request)`, `spawn_with_pty(request)`
  - container lifecycle: `container::provision_container`,
    `start_container`, `stop_container`, `deprovision_container`

**Pinned revision for M-Slice 2**: `mxc-sdk = "=1.0.0"` (exact pin so
MVP build is reproducible). Upgrade through the qualification campaign
per the brief's §16 risk mitigation.

## What stays out of M-Slice 2

- Persistent-container lifecycle (`provision_container` /
  `start_container`). The brief recommends one-shot `spawn()` for the
  Bubblewrap MVP; same here. `provision_container` is not uniformly
  implemented across backends.
- Non-Bubblewrap backends (LXC, Hyperlight, MicroVM). The adapter
  reports `Containment::Bubblewrap` only; other variants map to
  `BrokerError::NoProviderMatches` at admission.
- Dependency-fetch stage A per §11. That's an orthogonal
  dependency-preparation concern already partly addressed by
  `wasmos-exec-workspace`; wire-up happens in M-Slice 3.

## Decisions sealed by this doc

1. **No new `native-execution-api` crate.** Use `wasmos-exec-broker`.
2. **No new broker crate.** Use `wasmos-exec-broker::Broker`.
3. **No new cargo-service crate.** Use `wasmos-capability-cargo`.
4. **One new provider crate: `wasmos-exec-provider-mxc`.**
5. **Pin `mxc-sdk = "=1.0.0"` for the MVP.**
6. **Bubblewrap-only, one-shot `spawn()`.** Other backends and
   persistent lifecycle defer to later arcs.
7. **cgroup v2 enforcement lives inside the MXC provider.** Matches
   the pattern `wasmos-exec-provider-local` uses for its Linux
   namespace work.
8. **FortuneCookie + IAM flow unchanged.** The provider sees an
   already-authorized `ExecutionRequirement` from the broker.

## References

- `docs/adr/ADR-0035-native-build-capability.md`
- `crates/wasmos-exec-broker/src/lib.rs` (1441 lines, trait at :500)
- `crates/wasmos-exec-provider-local/` (reference adapter pattern)
- `crates/wasmos-capability-cargo/` (Cargo capability already live)
- MXC SDK docs: https://docs.rs/mxc-sdk/latest/mxc_sdk/
- MXC upstream: https://github.com/microsoft/mxc
