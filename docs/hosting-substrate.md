# Hosting Substrate Doctrine

## Claim

WasmMachine instances are admitted and controlled by a portable WebAssembly web service. Non-portable host authority is isolated behind explicit WIT host capabilities.

## Architecture

```
HTTP request
  → host-service.wasm         (portable, auditable, sandboxed)
    → admission policy
    → artifact resolution
    → host capability: spawn   (WIT import)
    → host capability: storage (WIT import)
    → host capability: secrets (WIT import)
    → host capability: observe (WIT import)

wasmmachine-hostd              (non-portable, owns real resources)
  → exports WIT interfaces
  → owns processes, disks, sockets, keys
  → runs on VM, container, or bare metal
```

## What Is Portable

The control plane (`host-service.wasm`):

- Request validation and schema enforcement
- Admission decisions (trust, resources, egress, duration, capacity)
- Machine resolution and artifact verification
- Instance lifecycle state machine
- Event stream sequencing
- Policy evaluation

This can run anywhere WebAssembly runs: local wasmtime, Spin, wasmCloud, Cloudflare Workers, or inside another WasmMachine.

## What Is Not Portable

The host adapter (`wasmmachine-hostd`):

- Process spawning (fork/exec, wasmtime invocation)
- Disk allocation and filesystem mounts
- Network socket creation and policy enforcement
- Secret storage and credential management
- OS-level resource accounting
- Signal handling and process lifecycle

This is specific to the host operating system and deployment mode.

## Why This Split Matters

**Policy travels with the service.** The admission logic, trust checks, resource validation, and egress enforcement are compiled into the WASM component. They execute identically regardless of host. A bug in admission policy is fixed once and deployed everywhere.

**Authority stays at the host.** The control plane cannot access the filesystem, spawn processes, or read secrets without going through the WIT boundary. There is no ambient host access. Every host operation is an explicit import call that the host runtime can audit, rate-limit, or deny.

**The boundary is typed.** WIT interfaces define exactly what the control plane can ask for. `host-spawn` takes a `LaunchPlan` and returns a `ProcessHandle`. `secret-broker` takes a `SecretPolicy` and returns a `DelegatedSecret`. The control plane never sees raw credentials, raw file descriptors, or raw process IDs beyond what the interface exposes.

## WIT Interfaces

| Interface | Purpose | Control Plane Calls | Host Provides |
|-----------|---------|-------------------|---------------|
| `machine-control` | Lifecycle | admit, start, stop, status, snapshot | Instance management |
| `artifact-store` | Content | resolve, verify, has | Blob storage + verification |
| `host-spawn` | Execution | spawn, wait, kill | Process management |
| `host-storage` | Disks | create_disk, attach_disk, detach_disk | Block device allocation |
| `secret-broker` | Credentials | issue_delegation, revoke | Key management |

## Deployment Modes

| Mode | Trust Boundary | Use Case |
|------|---------------|----------|
| Bare VM | VM isolation | Production, strongest security |
| Container | Container isolation | Distribution, dev/cloud deployment |
| Local process | OS process | Development, testing |

The recommendation for production: **one hostd per VM, many WasmMachine instances per hostd.** Containers are packaging convenience. VMs are the trust boundary.

## Credential Model

The host agent owns secrets. The machine gets delegated access.

```
Machine → host capability call → policy check → delegated token
                                                  ↓
                                        scoped, time-limited, revocable
                                        raw credential never exposed
```

For LLM providers specifically:

```json
{
  "scope": "llm:anthropic",
  "expires_in_secs": 7200,
  "allowed_operations": ["chat", "complete"],
  "token": "opaque-delegation-xxx"
}
```

The machine can make model calls. The API key stays host-side.

## Recursive Property

WasmMachine is hosted by a WebAssembly web service that starts WasmMachines that can themselves host WebAssembly services.

```
WASM service controls WASM machines
WASM machines run WASM tools
WASM tools expose WASM capabilities
```

This is not incidental. It is the architecture.

## What This Is Not

**Not Kubernetes.** Kubernetes solves scheduling but not identity, artifacts, secrets, snapshots, policy, or machine semantics. WasmMachine may run on Kubernetes but does not depend on it.

**Not a cloud provider.** The host service is infrastructure you run, not a managed service. Managed hosting is a future layer, not this layer.

**Not a container runtime.** The host service may be packaged as a container, but the isolation boundary is the WebAssembly sandbox inside wasmtime, not the container.
