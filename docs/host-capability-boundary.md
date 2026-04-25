# Host Capability Boundary

## Principle

The control plane is portable WebAssembly. Host authority is explicit WIT imports.

The control plane cannot access the filesystem, spawn processes, read secrets, or allocate disks without calling through a typed WIT interface that the host runtime controls.

## Boundary Definition

```
┌──────────────────────────────────────────────┐
│  host-service.wasm  (portable)               │
│                                              │
│  Owns: admission policy, lifecycle state,    │
│        event sequencing, request validation   │
│                                              │
│  Imports:                                    │
│    machine-control  →  lifecycle operations  │
│    artifact-store   →  content resolution    │
│    host-spawn       →  process management    │
│    host-storage     →  disk allocation       │
│    secret-broker    →  credential delegation │
├──────────────────────────────────────────────┤
│  WIT boundary (typed, auditable)             │
├──────────────────────────────────────────────┤
│  wasmmachine-hostd  (non-portable)           │
│                                              │
│  Owns: real processes, real disks,           │
│        real sockets, real keys, real money   │
│                                              │
│  Exports: all five WIT interfaces            │
└──────────────────────────────────────────────┘
```

## Interface Contracts

### machine-control

```
admit(request) → result<admission-outcome, control-error>
start(plan)    → result<instance-id, control-error>
stop(id)       → result<_, control-error>
status(id)     → result<instance-info, control-error>
snapshot(id)   → result<snapshot-result, control-error>
```

The control plane calls `admit` with a validated request. The host adapter resolves the machine, checks host-level constraints, and returns an admission outcome. The control plane never directly touches host resources.

### artifact-store

```
resolve(digest) → result<resolved-blob, store-error>
verify(digest, data) → result<_, store-error>
has(digest) → bool
```

Artifact resolution and verification. The control plane asks "do you have this digest?" and "give me a verified path to it." The host adapter manages the actual blob storage.

### host-spawn

```
spawn(plan) → result<process-handle, spawn-error>
wait(handle) → result<exit-result, spawn-error>
kill(handle) → result<_, spawn-error>
```

Process lifecycle. The control plane provides a `LaunchPlan` (runtime, args, env, cwd, dir mounts). The host adapter spawns the actual process. The control plane receives a handle and an exit result — never a raw PID or file descriptor beyond what the interface defines.

### host-storage

```
create_disk(spec) → result<disk-handle, storage-error>
attach_disk(instance, disk) → result<_, storage-error>
detach_disk(instance, disk) → result<_, storage-error>
```

Block storage. The control plane requests a disk of a given size and mode. The host adapter allocates it and returns a handle. Attachment is per-instance.

### secret-broker

```
issue_delegation(policy) → result<delegated-secret, secret-error>
revoke(delegation_id) → result<_, secret-error>
```

Credential delegation. The control plane requests a scoped, time-limited delegation. The host adapter issues an opaque token. The raw credential (API key, signing key, cloud credential) never crosses the WIT boundary into the WASM component.

## Error Classification

Each interface has its own error type:

| Interface | Error Type | Variants |
|-----------|-----------|----------|
| machine-control | `ControlError` | NotFound, Denied, InternalError |
| artifact-store | `StoreError` | NotFound, VerifyFailed, IoError |
| host-spawn | `SpawnError` | LaunchFailed, Timeout, ProcessNotFound |
| host-storage | `StorageError` | AllocationFailed, DiskNotFound, AttachFailed |
| secret-broker | `SecretError` | ScopeNotPermitted, BrokerUnavailable, DelegationExpired |

Errors are typed per interface. A spawn failure cannot be confused with a storage failure. A secret scope denial cannot be confused with an admission denial.

## Security Properties

**No ambient authority.** The WASM component starts with zero host capabilities. Every capability is an explicit WIT import that the host runtime binds at instantiation.

**Auditable boundary.** Every call across the WIT boundary can be logged by the host runtime. The call, its arguments, and its result are structured and typed.

**Revocable delegation.** Secret delegations are time-limited and revocable. The host can revoke a delegation at any time. The machine holds an opaque token, not the raw credential.

**Defense in depth.** Even if the WASM sandbox is compromised, the attacker can only call the five WIT interfaces with their typed signatures. There is no escape to raw syscalls, raw memory, or raw file descriptors.

## What This Boundary Does Not Solve

**Host adapter correctness.** The WIT boundary constrains what the control plane can ask for. It does not constrain what the host adapter does internally. A buggy or malicious host adapter can grant more than requested.

**Runtime sandbox escapes.** The WIT boundary relies on the WebAssembly runtime (wasmtime) for sandbox enforcement. A wasmtime vulnerability could break the boundary.

**Side channels.** The boundary does not prevent timing side channels, resource exhaustion, or covert channels through shared host resources.
