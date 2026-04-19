# WasmMachine Product Doctrine

**Status**: Authoritative. All product claims must reference this document.

## What WasmMachine Is

WasmMachine is a **resumable, portable execution capsule**.

It runs an x86 guest (Linux kernel + userland) inside a WebAssembly
component, with deterministic snapshot/restore, content-addressed
distribution, and named machine resolution.

A machine is:
- **Named**: `dev-shell` → registry → digest → artifacts
- **Portable**: same snapshot restores identically on any host
- **Resumable**: restore to interactive shell in ~265ms
- **Verifiable**: content-addressed with BLAKE3 integrity

## What WasmMachine Is Not

- **Not a general-purpose VM**: single CPU, no GPU, no display, serial console only
- **Not arbitrary Linux checkpointing**: supported guest profiles only
- **Not a container runtime**: runs a full kernel, not just a process
- **Not optimized for compute**: ~22 MIPS interpreter throughput
- **Not a database host**: no persistent storage beyond initramfs/tmpfs

## Operating Modes

### Mode: `local-fast`

**Purpose**: Fastest possible activation for local developer workflows.

| Property | Value |
|----------|-------|
| Trust | Trusted-local (activation-only verification) |
| Verification | CPU + device segments only |
| Cold activation | ~175ms (75ms runtime + 23ms restore + 77ms TTY) |
| Command latency | ~90ms (kernel TTY processing) |
| Use case | Personal dev environments, cached sessions |
| Requirements | Signed snapshot or `V86_SKIP_COLD_VERIFY=1` |

**When to use**: Local development, rapid iteration, offline work
after first resolve.

### Mode: `portable-verified`

**Purpose**: Full integrity verification for transported artifacts.

| Property | Value |
|----------|-------|
| Trust | Strict (all segments verified with BLAKE3) |
| Verification | All memory chunks + CPU + devices |
| Cold activation | ~265ms (75ms runtime + 100ms restore + 90ms TTY) |
| Command latency | ~90ms (kernel TTY processing) |
| Use case | Shared environments, CI, reproductions |
| Requirements | None beyond valid snapshot |

**When to use**: Any time the snapshot source is not fully trusted,
or when integrity must be provable.

### Mode: `batch`

**Purpose**: Run-to-completion jobs without interactive console.

| Property | Value |
|----------|-------|
| Trust | Either strict or trusted-local |
| Verification | Per trust policy |
| Cold activation | ~175-265ms (no TTY wait needed) |
| Command latency | N/A (scripted input) |
| Use case | Build steps, test runners, automation |
| Requirements | Piped stdin, stdout capture |

**When to use**: When the machine executes a script and exits,
rather than serving an interactive session.

## Performance Contracts

### Cold Activation (process launch to first interactive output)

| Component | Time | Notes |
|-----------|------|-------|
| Wasmtime startup + JIT | ~75ms | Fixed, not reducible via AOT |
| RAM allocation + restore | ~100ms (strict) / ~23ms (trusted) | Hash verification dominates strict |
| Guest command response | ~90ms | Kernel TTY processing pipeline |
| **Total (strict)** | **~265ms** | |
| **Total (trusted-local)** | **~175ms** | |

### Steady-State Interaction

| Metric | Value |
|--------|-------|
| Command latency | ~90ms |
| Emulator throughput | ~22 MIPS |
| Timer resolution | HZ=250 (4ms tick) |
| Input wake | Immediate (IRQ on stdin) |
| Idle overhead | ~10µs per HLT cycle |

### Distribution

| Scenario | Time |
|----------|------|
| Local restore (strict) | ~130ms |
| Local restore (trusted) | ~23ms |
| Remote first run | ~500ms (network dependent) |
| Remote cached | ~150ms |
| Offline cached | ~130ms |
| Name resolution (local hit) | <1ms |
| Name resolution (remote) | network dependent + cached |

## Supported Guest Profile

### Required Kernel Parameters

```
console=ttyS0 maxcpus=1 nohz=off rcupdate.rcu_normal=1 rcupdate.rcu_cpu_stall_suppress=1 panic=-1
```

### Required Snapshot Conditions

- Captured at quiescent point (guest in HLT)
- `SNAPSHOT_READY` marker observed before capture
- PIC state serialized (IRQ routing preserved)
- Activation manifest present
- Content-addressed with BLAKE3 (default) or SHA-256

### Known Kernel Limitations

- RCU subsystem requires `rcu_normal=1` for snapshot stability
- Some `/proc` entries crash after restore (`/proc/timer_list`)
- Single CPU only (`maxcpus=1`)
- Periodic ticks required (`nohz=off`)

### Supported Operations After Restore

| Operation | Status |
|-----------|--------|
| echo, pwd, uname | ✓ Works |
| ls, cat, grep | ✓ Works |
| Shell loops | ✓ Works |
| Pipelines | ✓ Works |
| File write/read (tmpfs) | ✓ Works |
| cat /proc/uptime | ✓ Works |
| cat /proc/timer_list | ✗ Kernel crash |
| vi/editor | Untested (expected to work) |
| Networking | Not configured in current profile |

## Architecture Invariants

These hold across all modes:

1. **Content addressing is absolute**: artifacts keyed by digest, source is advisory
2. **Naming is pure indirection**: aliases → digests, mutable pointers to immutable data
3. **Transport is decoupled from execution**: fetch/cache/materialize independent of restore
4. **Restore is deterministic**: same snapshot → same behavior, regardless of source locality
5. **Trust model is explicit**: strict or trusted-local, never implicit

## Distribution Pipeline

```
name → resolve (registry) → locator (URL/path) → transport (fetch/cache)
     → artifacts (content-addressed) → verify (BLAKE3) → hydrate → resume
```

Each stage is independent. No stage leaks responsibility into another.

## What Comes Next (Not Part of Current Doctrine)

| Area | Status | Notes |
|------|--------|-------|
| Real crypto signatures | Designed, not implemented | Placeholder signatures only |
| Multi-registry federation | Not started | Single registry sufficient |
| Virtio console | Not implemented | Would reduce TTY latency |
| SMP support | Explicitly excluded | Snapshot safety requires single CPU |
| Persistent storage | Not implemented | initramfs/tmpfs only |
| Networking in snapshot | Not configured | NE2000 driver present but unused |

## Decision Framework

When someone asks "should WasmMachine do X?", answer with:

1. **Does it fit a defined mode?** If not, it's out of scope.
2. **Does it violate an invariant?** If yes, reject.
3. **Does it require changing the guest profile?** If yes, it's guest engineering, not WasmMachine engineering.
4. **Does it improve a measured bottleneck?** If not measured, measure first.
5. **Does it serve the core claim?** The core claim is: *resumable, portable, verifiable machine execution*.
