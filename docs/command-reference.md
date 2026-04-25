# WasmMachine Command Reference

Commands are projections over the verified pipeline, not independent execution paths. No command bypasses admission. No command introduces mutable identity. No command trusts transport without verification.

## Core Command

### wasmmachine run

Executes the full pipeline: resolve, admit, materialize, run, report.

```
wasmmachine run <machine> [options]
```

**Resolution inputs** — `<machine>` may be:

| Form | Example | Resolution |
|------|---------|------------|
| Name | `my-machine` | Named ref in local store |
| Machine ID | `blake3:a1b2c3...` | Direct digest lookup in store |
| Manifest path | `machines/dev.json` | Load MachineSpec from JSON file |
| Bundle path | `snapshot.wmachine` | Load MachineSpec from bundle |

**Options:**

```
--target <target>     Deployment target (default: local)
--dry-run             Emit DeploymentPlan, do not execute
--json                Emit structured JSON result
```

**Target formats:**

| Format | Target Kind | Example |
|--------|-------------|---------|
| `local` | Local wasmtime | `--target local` |
| `ssh://<host>` | Remote via SSH | `--target ssh://host01` |
| `fly://<app>` | Fly.io | `--target fly://my-app` |
| `ec2://<id>` | AWS EC2 | `--target ec2://i-abc123` |
| `k8s://<ns>` | Kubernetes | `--target k8s://prod` |
| `cloudflare://<id>` | Cloudflare Workers | `--target cloudflare://worker-1` |
| `nomad://<job>` | HashiCorp Nomad | `--target nomad://my-job` |
| `<host>` | SSH (bare host) | `--target host01.example.com` |

**Human output** (default):

```
machine: my-machine (blake3:a1b2c3...)
target: local
plan: admitted
status: completed
exit_code: 0
stdout: 12 lines
stderr: 0 lines
```

**JSON output** (`--json`):

```json
{
  "machine_id": "blake3:a1b2c3...",
  "machine_name": "my-machine",
  "target": "local",
  "dry_run": false,
  "plan_status": "admitted",
  "instance": {
    "status": "completed",
    "exit_code": 0,
    "stdout_lines": 12,
    "stderr_lines": 0
  },
  "diagnostics": []
}
```

**Dry run output** (`--dry-run`):

```
machine: my-machine (blake3:a1b2c3...)
target: local
plan: admitted
mode: dry-run (no execution)
diagnostics:
  target_supported: [pass] target 'local' is supported
  spec_verified: [pass] MachineSpec verified
  memory_sufficient: [pass] target memory 268435456 >= spec requires 268435456
  cpu_sufficient: [pass] target CPUs 2 >= spec requires 1
  network_available: [pass] network available
  artifact_size: [pass] total artifact size 532634000 within limit
```

**Denied output:**

```
admission denied:
  network_policy: spec requires network but policy denies it

Check machine requirements against target resources.
```

---

## Tool Commands

### wasmmachine install tool

Install a tool package into the machine.

```
wasmmachine install tool <name>
wasmmachine install tool <name>@<version>
wasmmachine install tool <name> --digest sha256:...
```

Tools are CLI components projected into the machine PATH. Installing a tool changes the machine, not the agent integration. All tool invocations flow through `command.exec`.

### wasmmachine tool list

List installed tools.

```
wasmmachine tool list
```

```
jq          1.7.1    /bin/jq         Command-line JSON processor
coreutils   9.5.0    /bin/coreutils  POSIX core utilities
```

### wasmmachine tool info

Show tool manifest details.

```
wasmmachine tool info <name>
```

```
name: jq
version: 1.7.1
kind: cli-tool
digest: sha256:a1b2c3...
capabilities: filesystem.read, stdout.write, stderr.write
projection: /bin/jq
policy: sandboxed
requires_grant: filesystem.read
```

### wasmmachine tool remove

Remove an installed tool.

```
wasmmachine tool remove <name>
```

### wasmmachine tool lock / hydrate

Pin and reproduce tool installations.

```
wasmmachine tool lock > wasmmachine-tools.lock
wasmmachine tool hydrate wasmmachine-tools.lock
```

---

## Bundle Commands

### wasmmachine bundle create

Create a portable machine bundle.

```
wasmmachine bundle create <machine> --mode <mode> --out <path>
```

**Modes:**

| Mode | Contents | Use Case |
|------|----------|----------|
| `hydrated` | MachineSpec + all blobs | Offline transfer, air-gapped deployment |
| `dehydrated` | MachineSpec + refs only | Lightweight sharing, refs resolved later |
| `partial` | MachineSpec + cached blobs | Transfer what's available |

### wasmmachine bundle inspect

Show bundle contents without ingesting.

```
wasmmachine bundle inspect <path>
```

```
machine: dev-machine
machine_id: blake3:a1b2c3...
mode: Hydrated
refs: 5 total, 5 present, 0 missing
bundle_size: 532634000 bytes
  blake3:0000111122... [present] 4000000 bytes application/x-bzimage
  blake3:aaaa0000bb... [present] 16000000 bytes application/x-cpio
  blake3:1111aaaa22... [present] 512000000 bytes application/x-raw-disk-image
  blake3:aa110000bb... [present] 134000 bytes application/x-wasmmachine-tool+wasm
  blake3:cc000000dd... [present] 500000 bytes application/x-wasmmachine-tool+wasm
```

### wasmmachine bundle ingest

Ingest a bundle into the local store. Verifies every blob before admission.

```
wasmmachine bundle ingest <path>
```

```
ingested: dev-machine (blake3:a1b2c3...)
blobs admitted: 5
blobs skipped: 0
blobs rejected: 0
```

### wasmmachine bundle dehydrate / hydrate

Strip or resolve blobs in a bundle.

```
wasmmachine bundle dehydrate <path> --out <thin-path>
wasmmachine bundle hydrate <path> --out <full-path>
```

---

## Store Commands

### wasmmachine store has

Check if a digest exists in the local store.

```
wasmmachine store has <digest>
```

Exit code 0 if present, 1 if absent.

### wasmmachine store get

Retrieve blob bytes by digest.

```
wasmmachine store get <digest> > output.bin
```

Local-only. No source resolution.

### wasmmachine store gc

Garbage collect unreachable blobs.

```
wasmmachine store gc
```

```
before: 12 blobs
after: 8 blobs
removed: 4 blobs
```

Marks from machine specs and named refs. Sweeps unreferenced blobs.

---

## Machine Commands

### wasmmachine machine list

List machines in the local store.

```
wasmmachine machine list
```

### wasmmachine machine inspect

Show MachineSpec details.

```
wasmmachine machine inspect <machine>
```

### wasmmachine machine publish / pull

Transfer machine specs between stores.

```
wasmmachine machine publish <machine>
wasmmachine machine pull <machine>
```

---

## Constraints

Every command obeys the substrate invariants:

1. **No command bypasses admission.** `run` always goes through `plan_deployment`. There is no `--force` flag that skips capability checks.

2. **No command introduces mutable identity.** Machine identity is `digest(sealed_spec)`. Named refs are convenience pointers, not authoritative identity. There is no `:latest` tag.

3. **No command trusts transport without verification.** Bundle ingest verifies every blob. Resolver verifies fetched bytes. Remote runner verifies protocol version and machine_id at the boundary.

4. **Commands are projections.** `run` projects resolve + admit + materialize + execute + report. `bundle create` projects store + spec into portable packaging. `store gc` projects reachability analysis. No command has a separate execution model.

---

## Pipeline

Every `wasmmachine run` invocation traverses:

```
user input
  → parse_machine_source()     resolve machine
  → parse_target()             select target
  → plan_deployment()          admission contract
  → materialize()              fetch + verify artifacts
  → build_launch_config()      deterministic launch
  → executor()                 run on target
  → RunResult                  structured report
```

The pipeline is identical for local and remote targets. The trust boundary is explicit. The identity is preserved.
