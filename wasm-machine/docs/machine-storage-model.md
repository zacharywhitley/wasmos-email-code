# Machine Storage Model (S1)

**Status**: Proven  
**Module**: `crates/v86-component/src/machine_model/`

## Overview

A WebMachine is a portable, content-addressed machine artifact.
Deployment targets are merely places where that artifact is realized.

```
WebMachine
├── Machine identity   (MachineSpec — content-addressed artifact graph)
├── Storage plane      (where artifacts resolve — S2-S5)
└── Deployment plane   (where instances run — D1-D5)
```

Storage is not deployment. Artifact identity is independent of execution target.

## Three Schemas

### ArtifactRef

The fundamental unit. Names content by digest, lists where it can be fetched.

```json
{
  "digest": "blake3:a1b2c3d4...",
  "size": 4000000,
  "media_type": "application/x-bzimage",
  "sources": [
    { "uri": "local:/home/user/.webmachine/store/blobs/blake3/a1b2", "kind": "local" },
    { "uri": "s3://webmachine/blobs/a1b2", "kind": "s3" }
  ]
}
```

Supported transports: `local`, `s3`, `https`, `iroh`, `ipfs`, `oci`.

### MachineSpec

The root artifact. Everything a machine needs to exist, referenced by content address.

```json
{
  "schema_version": "1.0",
  "name": "dev-machine",
  "machine_id": "blake3:...",
  "capability_profile": { "trust_mode": "strict", "filesystem": true, ... },
  "kernel_ref": { "digest": "blake3:...", "size": 4000000, "media_type": "application/x-bzimage" },
  "rootfs_ref": { ... },
  "disk_refs": [{ "name": "workspace", "artifact": { ... }, "mode": "read-write" }],
  "tool_refs": [{ "name": "jq", "version": "1.7.1", "artifact": { ... } }],
  "deployment_hints": [{ "key": "preferred_target", "value": "local" }]
}
```

The `machine_id` is computed from the spec content (seal/verify cycle).

### DeploymentTarget

Where a machine instance runs. Completely orthogonal to identity.

```json
{
  "kind": "fly",
  "resources": { "cpu": 2, "memory_bytes": 268435456, "storage_bytes": 2147483648, "network": true },
  "trust_policy": { "verify_before_run": true, "allow_cached": true, "require_signed_manifest": false },
  "placement": { "region": "us-east-1", "latency": "low", "cost": "balanced" }
}
```

9 target kinds: `local`, `ssh`, `docker`, `kubernetes`, `fly`, `cloudflare`, `ec2`, `nomad`, `smol`.

The `smol` target realizes a sealed MachineSpec on a smol-machines microVM
via smolfleet. See `docs/design/smol-target.md` for the publish flow
(`.smolmachine` artifact via `smolvm pack push` → OCI-conventions
registry → `MachineSource { type: "smolmachine", reference }` on
`POST /v1/machines`). Operator URL shorthand: `smol://namespace/name:tag`.

## Key Invariants

1. **Digest is identity** — ArtifactRef digest never changes regardless of source
2. **Sources are hints** — adding/removing sources does not change the artifact
3. **Seal/verify cycle** — MachineSpec.machine_id is computed from spec content
4. **Tamper detection** — modifying any field after seal breaks verify
5. **Same spec, different targets** — deployment binding preserves machine_id
6. **All digests collectible** — spec.all_digests() returns complete artifact set
7. **JSON deterministic** — identical specs produce identical JSON

## Media Types

| Type | Media Type |
|------|-----------|
| WASM component | `application/wasm` |
| bzImage kernel | `application/x-bzimage` |
| initrd | `application/x-cpio` |
| Raw disk | `application/x-raw-disk-image` |
| QCOW2 disk | `application/x-qcow2` |
| Snapshot | `application/x-webmachine-snapshot` |
| Manifest | `application/x-webmachine-manifest+json` |
| Policy | `application/x-webmachine-policy+json` |
| Tool package | `application/x-webmachine-tool+wasm` |

## Trust Policies

| Policy | Verify | Cache | Signed |
|--------|--------|-------|--------|
| Strict | yes | no | yes |
| Standard | yes | yes | no |
| Development | no | yes | no |

## CLI Shape (Future)

```
webmachine run my-machine --target local
webmachine run my-machine --target ssh://host01
webmachine run my-machine --target fly://app-name
webmachine run my-machine --target smol://library/go:latest
webmachine machine publish my-machine
webmachine machine pull my-machine
```
