# R2 — Boundary Definition

**Status: CLOSED. No feature additions. Bug fixes only.**

R2 is a minimal, correct, composable execution + distribution substrate.

## Definition of Done

R2 is complete because all of the following hold:

### 1. Deterministic Execution Pipeline

```
name → resolve → transport → cache → verify → hydrate → resume
```

- No stage depends on external mutable state (except alias resolution)
- Restore behavior is identical regardless of local vs remote, cached vs uncached

### 2. Content Addressing is Absolute

- All artifacts are addressed by digest
- Digest verification is always enforced (strict mode) or explicitly opted out (trusted-local)
- Source (URL) is advisory, never authoritative

### 3. Naming is a Pure Indirection Layer

- Aliases map name → (digest + source)
- Aliases are mutable pointers to immutable artifacts
- Resolution collapses to the same restore path regardless of source

### 4. Distribution Works Across Hosts

- Remote registry resolve works
- Local read-through cache works
- Offline restore works after first resolve

### 5. No Cross-Layer Leakage

- Registry does not affect restore semantics
- Transport does not affect verification semantics
- Execution does not know about naming

### 6. Operational Proof

Demonstrated end-to-end:
- Publish on host A
- Resolve on host B (via remote registry)
- Restore on host B
- Restore again offline on host B (cached)

## R2 Commits

| Arc | Description | Commit |
|-----|-------------|--------|
| R0.1 | Lazy restore architecture | `0546d12` |
| R0.2b | Activation-first verification | `3ca36d8` |
| R0.2d | Fine-grained activation extents | `6b3a95f` |
| R0.4 | Shell-ready validation | `acb710a` |
| R0.5 | Capture contract | `f1b9557` |
| R0.6 | Paging-aware hydration | `198cd55` |
| R1.2 | Skip-cold-verify + single-pass | `393d976` |
| R1.2a | BLAKE3 default | `f19dc3b` |
| R1.1 | Structured restore UX | `d546110` |
| R2.0 | Snapshot artifact surface | `36e7804` |
| R2.1 | Trusted provenance | `808ea3c` |
| R2.2 | Transport + cache | `5c4540b` |
| R2.2b | Remote restore execution | `9f74759` |
| R2.3 | Registry / naming | `04359d7` |
| R2.4 | Remote registry | `1813bb4` |
| R2.5 | Signed alias records | `4b83038` |

## Explicit Non-Goals (Frozen Out of R2)

### Trust / Security
- ❌ Real cryptographic signature verification (Ed25519/ECDSA)
- ❌ Registry authentication
- ❌ Key management / PKI

### Distribution Complexity
- ❌ Multi-registry resolution
- ❌ Federation / replication
- ❌ Conflict resolution

### Lifecycle / Productization
- ❌ Version history
- ❌ Alias promotion (dev → prod)
- ❌ Retention / garbage collection
- ❌ Background sync

### Performance
- ❌ Zero-copy materialization
- ❌ Memory-mapped snapshots
- ❌ Emulator-core demand paging

### UX
- ❌ Rich CLI commands
- ❌ UI / dashboards
- ❌ Search / discovery

## What R2 Answers

> Can a machine be named, moved, and restored deterministically across hosts?

**Yes. Done.**

## What Comes Next (Separate Arcs)

| Arc | Scope |
|-----|-------|
| R3 | Performance: eliminate materialization cost, streaming restore |
| R4 | Trust: real crypto signatures, key management |
| R5 | Federation: multi-registry, namespace ownership |
| R6 | Lifecycle: versioning, promotion, retention |
