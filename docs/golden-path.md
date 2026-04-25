# WasmMachine Golden Path

Run a machine from definition to execution with full verification and no implicit steps.

---

## 1. Define a Machine

Create `machine.json`:

```json
{
  "schema_version": "1.0",
  "name": "hello-machine",
  "capability_profile": {
    "trust_mode": "strict",
    "filesystem": true,
    "network": false,
    "compute": false,
    "repository": false,
    "memory_bytes": 134217728,
    "cpus": 1
  },
  "kernel_ref": {
    "digest": "blake3:a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2",
    "size": 4000000,
    "media_type": "application/x-bzimage",
    "sources": [
      { "uri": "local:/kernels/bzImage", "kind": "local" },
      { "uri": "https://artifacts.example.com/kernels/bzImage", "kind": "https" }
    ]
  },
  "rootfs_ref": {
    "digest": "blake3:b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3",
    "size": 16000000,
    "media_type": "application/x-cpio",
    "sources": [
      { "uri": "local:/rootfs/initrd", "kind": "local" }
    ]
  },
  "tool_refs": [
    {
      "name": "jq",
      "version": "1.7.1",
      "artifact": {
        "digest": "blake3:c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4",
        "size": 134000,
        "media_type": "application/x-wasmmachine-tool+wasm"
      }
    }
  ]
}
```

Seal to derive identity:

```
$ wasmmachine seal machine.json
machine_id: blake3:9f3a7c12e8b4d6a0f1c2e3d4b5a6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a3b4
```

The `machine_id` is `digest(spec)`. Changing any field — name, kernel digest, capability profile — produces a different `machine_id`. This is the machine's identity. It does not change regardless of where the machine is stored or run.

---

## 2. Dry Run: Validate Before Execution

Check that the machine can be admitted and all artifacts are resolvable:

```
$ wasmmachine run machine.json --dry-run
machine: hello-machine (blake3:9f3a7c12...)
target: local
plan: admitted
mode: dry-run (no execution)
diagnostics:
  target_supported: [pass] target 'local' is supported
  spec_verified: [pass] MachineSpec verified
  memory_sufficient: [pass] target memory 268435456 >= spec requires 134217728
  cpu_sufficient: [pass] target CPUs 2 >= spec requires 1
  artifact_size: [pass] total artifact size 20134000 within limit
```

This performs:

- **Resolution** (S2): checks that artifact sources are reachable
- **Admission** (D1): checks that the target satisfies the machine's requirements
- **Reports missing artifacts**: if any digest cannot be resolved

No execution occurs. The plan is emitted and the process exits.

If admission fails:

```
$ wasmmachine run machine.json --target ssh://tiny-host --dry-run
machine: hello-machine (blake3:9f3a7c12...)
target: ssh
plan: denied
mode: dry-run (no execution)
diagnostics:
  memory_sufficient: [deny] target memory 33554432 < spec requires 134217728
```

The diagnostic identifies the exact check that failed, the values compared, and the decision. The operator can act on this without guessing.

---

## 3. Bundle for Transport

Create a self-contained bundle:

```
$ wasmmachine bundle create machine.json --mode hydrated --out hello.wmachine
```

The bundle contains:

```
hello.wmachine
  manifest.json        → MachineSpec (sealed)
  index.json           → digest → size, media_type, present
  blobs/
    blake3/a1b2c3...   → kernel
    blake3/b2c3d4...   → rootfs
    blake3/c3d4e5...   → jq tool
```

Inspect without ingesting:

```
$ wasmmachine bundle inspect hello.wmachine
machine: hello-machine
machine_id: blake3:9f3a7c12...
mode: Hydrated
refs: 3 total, 3 present, 0 missing
bundle_size: 20134000 bytes
  blake3:a1b2c3d4e5... [present] 4000000 bytes application/x-bzimage
  blake3:b2c3d4e5f6... [present] 16000000 bytes application/x-cpio
  blake3:c3d4e5f6a1... [present] 134000 bytes application/x-wasmmachine-tool+wasm
```

Dehydrate for lightweight transfer:

```
$ wasmmachine bundle dehydrate hello.wmachine --out hello-thin.wmachine
```

The thin bundle contains only the MachineSpec and artifact refs. Blobs are resolved on the receiving side via the resolver (S2).

Ingest on a different machine:

```
$ wasmmachine bundle ingest hello.wmachine
ingested: hello-machine (blake3:9f3a7c12...)
blobs admitted: 3
blobs skipped: 0
blobs rejected: 0
```

Every blob is digest-verified before store admission. A tampered blob is rejected:

```
blobs admitted: 2
blobs rejected: 1
  blake3:a1b2c3... DigestMismatch { expected: "blake3:a1b2c3...", computed: "blake3:ff0011..." }
```

---

## 4. Execute Locally

```
$ wasmmachine run machine.json
machine: hello-machine (blake3:9f3a7c12...)
target: local
plan: admitted
status: completed
exit_code: 0
stdout: 1 lines
stderr: 0 lines
```

Pipeline executed:

1. **Resolve**: `parse_machine_source("machine.json")` → load MachineSpec from file
2. **Admit**: `plan_deployment(spec, local_target, policy)` → `PlanStatus::Admitted`
3. **Materialize**: walk `all_artifact_refs()`, verify each in local store
4. **Attach**: derive filesystem/stdio attachments from capability profile, realize admitted bindings
5. **Run**: `build_launch_config()` → wasmtime with `--dir` flags and env vars
6. **Report**: capture exit code, stdout lines, stderr lines, machine_id

The machine's stdout is the machine's output. WasmMachine diagnostics go to stderr. They do not mix.

---

## 5. Execute Remotely

Same machine, different target:

```
$ wasmmachine run machine.json --target ssh://host01
machine: hello-machine (blake3:9f3a7c12...)
target: ssh
plan: admitted
status: completed
exit_code: 0
stdout: 1 lines
stderr: 0 lines
```

Properties preserved:

- **Same MachineSpec**: the manifest is identical
- **Same machine_id**: `blake3:9f3a7c12...` — target does not affect identity
- **Same artifact digests**: the remote side materializes the same blobs
- **Remote verification enforced**: `verify_before_launch: true` in execution constraints
- **Identity verified at boundary**: response `machine_id` must match request `machine_id`

What changes:

- **Materialization strategy**: `ResolveRemote` instead of `LocalOnly`
- **Execution strategy**: `RemoteSsh` instead of `WasmtimeDirect`
- **Trust boundary**: serialized `ExecutionRequest`/`ExecutionResponse` protocol

What does not change:

- Admission decisions
- Artifact digests
- Machine identity
- Attachment semantics

---

## 6. JSON Output

```
$ wasmmachine run machine.json --json
```

```json
{
  "machine_id": "blake3:9f3a7c12e8b4d6a0f1c2e3d4b5a6c7d8e9f0a1b2c3d4e5f6a7b8c9d0e1f2a3b4",
  "machine_name": "hello-machine",
  "target": "local",
  "dry_run": false,
  "plan_status": "admitted",
  "instance": {
    "status": "completed",
    "exit_code": 0,
    "stdout_lines": 1,
    "stderr_lines": 0
  },
  "diagnostics": []
}
```

The JSON schema is stable. Machine-readable consumers can parse `machine_id`, `plan_status`, `instance.status`, and `instance.exit_code` without fragile text parsing. The schema does not change between local and remote execution.

---

## Invariants Demonstrated

| Invariant | Where Proven |
|-----------|-------------|
| Identity derived from content | Step 1: `seal` computes `machine_id = digest(spec)` |
| Artifacts verified before execution | Step 4: materialize verifies each blob by digest |
| Deployment admitted before run | Step 2: dry-run shows admission decisions; Step 4: runner refuses non-admitted plans |
| Attachments realized from plan | Step 4: filesystem/stdio derived from capability profile, checked against admission |
| Execution independent of target | Step 4 vs Step 5: same machine_id, same artifacts, different target |
| Output bound to machine_id | Step 6: JSON result carries machine_id |
| Transport does not change identity | Step 3: bundle ingest verifies; machine_id unchanged |
| Tampered content rejected | Step 3: tampered blob rejected on ingest |
| Failed admission is actionable | Step 2: diagnostics identify exact check and values |

---

## Summary

The same machine:

- can be defined as a MachineSpec and sealed to derive identity
- can be validated with `--dry-run` before any execution
- can be bundled, transported, and ingested with full verification
- can be executed locally or remotely with the same identity
- produces structured, identity-bound results

No step bypasses verification. No step mutates identity. No step invents host access. The machine is the spec. The spec is the digest. The digest is the identity.
