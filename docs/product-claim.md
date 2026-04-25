# WasmMachine Product Claim

## Claim

A WasmMachine is a content-addressed, capability-declared machine artifact whose execution is gated by a portable WebAssembly admission service, with all host authority explicitly imported through typed interfaces.

## Three-Layer Model

```
Layer 1 — Machine (data + identity)
  content-addressed
  capability-declared
  portable across environments

Layer 2 — Control Plane (host-service.wasm)
  admission
  policy
  orchestration
  portable, deterministic, auditable

Layer 3 — Authority (host adapter)
  processes
  disks
  network
  secrets
  explicitly granted via WIT
```

Policy is portable. Authority is explicit. Identity never changes across storage, transport, or deployment.

## What Is Novel

Not "WebAssembly machines." Not "sandboxed execution."

**Admission as a first-class, portable, programmable boundary.**

Most systems collapse admission into infrastructure:

- `docker run` — implicit admission
- Kubernetes admission controllers — cluster-bound, not portable
- VM provisioning — admission is infrastructure, not part of the artifact lifecycle

WasmMachine separates them:

```
artifact → admission (portable wasm) → execution (host authority)
```

The admission logic is a WebAssembly component. It travels with the service. It executes identically regardless of host. The host provides authority through typed WIT interfaces but does not control policy.

## Identity Invariant

```
machine_id = blake3(canonical(machine_spec))
```

Included in the digest:
- Machine name and schema version
- Capability profile (trust mode, filesystem, network, compute, memory, CPUs)
- Kernel, rootfs, disk, snapshot, tool artifact digests
- Policy reference digest

Not included:
- Host
- Runtime
- Network configuration
- Secrets
- Deployment target
- Named refs

This invariant must hold across all transitions: storage, bundling, transport, admission, local execution, remote execution. If it drifts, the system loses its sharpest edge.

## What This Means

**Machines are defined by MachineSpec.**
A MachineSpec is a content-addressed artifact graph. It names every component of a machine — kernel, rootfs, disks, snapshots, tools, policy — by digest. The spec itself has a digest. Moving a MachineSpec to a different store or deployment target does not change its identity.

**Identity is derived from sealed content.**
`machine_id = digest(spec)`. Seal computes it. Verify detects tampering. There is no mutable tag, no external registry authority, no "latest" pointer. Identity follows from content.

**Artifacts are retrieved by hint, admitted by digest.**
An ArtifactRef carries a digest (identity) and sources (retrieval hints). Sources may be local paths, S3 buckets, HTTPS URLs, IPFS CIDs, or OCI registries. The resolver tries sources in order. Bytes are admitted only after digest verification. The resolver never trusts transport metadata.

**Storage is a verified cache.**
The local store is not trusted storage. It is a verified cache of content-addressed artifacts. Every blob admitted was verified at admission time. `put` computes digest and stores atomically. `admit` verifies before storing. `get` returns by digest, no resolution. `gc` marks from machine specs and sweeps unreachable blobs.

**Bundles are transport packaging, not identity.**
A `.wmachine` bundle contains a MachineSpec and optionally its blobs. Hydrated bundles are self-contained. Dehydrated bundles carry only refs. Ingesting a bundle verifies every blob before store admission. The bundle does not change the machine's identity — the MachineSpec digest is the identity regardless of how it was transported.

**Deployment is realization, not identity.**
A DeploymentPlan binds a MachineSpec to a DeploymentTarget under a DeploymentPolicy. The plan records admission decisions, artifact digests, materialization strategy, and execution strategy. The same MachineSpec can produce different plans for different targets. The machine_id is identical in every plan.

**Runners execute admitted plans; they do not decide admission.**
The local runner materializes artifacts, builds a launch configuration, and executes. The remote runner serializes an ExecutionRequest across the trust boundary, with protocol versioning and identity verification. Both refuse non-admitted plans. Both preserve machine_id across the instance lifecycle.

**Attachments realize admitted bindings; they do not invent host access.**
Filesystem, network, and stdio attachments are derived from the MachineSpec capability profile. Each is checked against the deployment plan's admission decisions. Network access denied unless explicitly admitted. Environment variables and runtime flags reflect only admitted bindings.

**Tools are installed packages, not per-tool integrations.**
`command.exec("jq", args)` is the interface. Installing a tool changes the machine, not the agent integration. Install-time policy and runtime policy are separate gates. The tool manifest declares what the tool needs. WasmMachine enforces the boundary.

## What It Can Do

| Capability | Module | Tests |
|-----------|--------|-------|
| Install tools | T2.0 — tool_package | 43 |
| Define machines | S1 — machine_spec | 33 |
| Resolve artifacts | S2 — resolver | 20 |
| Verify identity | S1 — seal/verify | (included above) |
| Cache locally | S3 — local_store | 22 |
| Bundle portably | S4 — bundle | 16 |
| Admit deployment | D1 — deploy_plan | 19 |
| Realize attachments | D3 — attachments | 16 |
| Run locally | D2 — local_runner | 16 |
| Run remotely | D4 — remote_runner | 17 |
| Report instances | R1 — run_ux | 21 |

Additionally, the agent execution substrate:

| Capability | Module | Tests |
|-----------|--------|-------|
| Canonical semantics | T1.5 — capability_semantics | 12 |
| Capability composition | T1.4 — capability_compose | 11 |
| Execution traces | T1.6 — execution_trace | 19 |
| Agent tool ABI (frozen) | E1.1 — agent_tool_abi | 23 |
| MCP/skill projection | E1.2 — agent_edge | 39 |
| Workflow harness | E1.3 — workflow_harness | 16 |
| Operator UX | E1.4 — operator_report | 21 |

And the host service:

| Capability | Module | Tests |
|-----------|--------|-------|
| Start request/response | H1.2 — request | 10 |
| Admission pipeline | H1.1 — admission | 14 |
| WIT boundary contracts | H1.3 — wit_boundary | 7 |
| Local host adapter | H1.4 — host_adapter | 11 |
| Event stream | H1.5 — events | 9 |

**Total: 418 session tests, 0 failures.**

## What It Is Not

**Not Docker-for-Wasm.**
Docker packages an operational image — a layered filesystem with an entrypoint. WasmMachine derives, verifies, admits, and realizes a capability machine. The MachineSpec is not an image. It is a sealed artifact graph where every component is content-addressed and every capability is declared.

**Not a mutable image registry.**
There is no `:latest` tag. There is no push-to-overwrite. Identity is `digest(content)`. Named refs are pointers into the local store, not authoritative identity. The store is a cache, not a registry.

**Not ambient host access.**
Attachments realize admitted bindings. Network access requires explicit admission in the deployment plan. Filesystem mounts are derived from the capability profile and checked against admission decisions. The runner does not invent host access.

**Not tag-based trust.**
Trust is digest-based. The resolver never trusts transport metadata. Bundles are verified on ingest. MachineSpec identity is sealed and verifiable. Remote runners verify identity at the protocol boundary. Tampered manifests fail `verify_id`.

**Not a second operating system hidden behind the CLI.**
The CLI is a projection over the substrate. `wasmmachine run` resolves a machine, admits deployment, materializes artifacts, selects a runner, and reports an instance. Every step flows through the same typed pipeline. There is no separate execution model for the CLI vs the API.

## Architecture

```
Layer 1 — Machine Identity
  MachineSpec (sealed artifact graph)
    ├── ArtifactRef[] (content-addressed, source-independent)
    ├── CapabilityProfile (what the machine can do)
    ├── ToolRef[] (installed packages)
    └── DeploymentHint[] (non-binding suggestions)

Layer 1 — Storage Plane
  ├── Resolver (source → verified bytes)
  ├── LocalStore (verified cache)
  └── Bundle (transport packaging)

Layer 2 — Control Plane (host-service.wasm)
  ├── Admission (validate → resolve → check → allocate)
  ├── DeploymentPlan (admission contract)
  ├── Attachments (realized from admitted bindings)
  ├── Event stream (typed, sequenced per instance)
  └── Instance lifecycle (admit → materialize → start → run → stop)

Layer 3 — Authority (host adapter via WIT)
  ├── host-spawn (process management)
  ├── host-storage (disk allocation)
  ├── artifact-store (blob resolution)
  ├── secret-broker (credential delegation)
  └── machine-control (lifecycle operations)

Agent Substrate
  ├── AgentToolABI v1 (frozen public interface)
  ├── MCP/Skill Projection (edge translation)
  ├── Workflow Harness (end-to-end proof)
  └── Operator Report (human-readable output)
```

## Evidence

- 22 commits in session
- 418 tests, 0 failures
- Clean wasm32-wasip2 cross-compilation
- All digest verification uses blake3 and sha256 (real cryptographic hashes)
- All schemas are JSON-serializable with deterministic output
- All identity operations have seal/verify cycles
- All deployment plans are deterministic for same inputs
- All runners refuse non-admitted plans
- Host authority is isolated behind five typed WIT interfaces
- Control plane is portable WebAssembly

## Core Distinction

Docker packages an operational image.
WasmMachine derives, verifies, admits, and realizes a capability machine.

The image is the artifact. The capability profile is the contract. The digest is the identity. The admission service is portable. The host authority is explicit. The runner is the realization. Nothing is mutable. Nothing is ambient. Nothing is implied.
