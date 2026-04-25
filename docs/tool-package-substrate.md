# Tool Package Substrate

**Status**: Proven  
**Module**: `crates/v86-component/src/tool_package/`  
**Depends on**: Agent tool ABI v1 (E1.1)

## Overview

Tools are installed packages that project capabilities into a governed machine.
Every tool is: CLI component + manifest + policy + projection.

Claude Code sees `command.exec("jq", args)`. WasmMachine sees governed
capability execution with policy admission and proof.

## Architecture

```
wasmmachine install tool jq
  → resolve manifest
  → validate schema
  → verify digest
  → admit capabilities against install policy
  → store artifact (content-addressed)
  → project into PATH
  → emit install proof

jq '.name' package.json
  → command.exec request
  → PATH resolution: /bin/jq → tool manifest
  → runtime capability admission
  → wasm component execution
  → stdout/stderr/exit-code envelope
  → invoke proof
```

## Tool Manifest

```toml
name = "jq"
version = "1.7.1"
kind = "cli-tool"
digest = "sha256:..."

[entrypoint]
component = "sha256:..."
command = "jq"

[capabilities]
filesystem.read = true
stdout.write = true
stderr.write = true

[projection]
path = "/bin/jq"
agent_visible = true

[policy]
default = "sandboxed"
requires_grant = ["filesystem.read"]
```

The manifest declares what the tool needs. WasmMachine enforces the boundary.

## Content-Addressed Store

```
~/.wasmmachine/
  store/
    blobs/sha256/<digest>     # component artifacts
  tools/
    installed.json            # name → digest index
```

- Tools stored by digest, not name
- Manifests indexed by package digest
- Removal does not garbage-collect shared blobs
- Export index is deterministic JSON

## Policy Model

**Install-time policy** (separate from runtime):
- May this machine install this artifact?
- Are declared capabilities acceptable?
- Is component size within limits?

**Runtime policy** (per invocation):
- May this invocation read this path?
- May this invocation access network?
- May this invocation spawn sub-commands?

Installing curl does not imply unlimited network access.

## Package Kinds

| Kind | Example | Behavior |
|------|---------|----------|
| `cli-tool` | jq | Single command projected at `projection.path` |
| `cli-bundle` | coreutils | Main command + `additional_commands` all projected |
| `library` | (future) | Not directly invocable |

## Proof Model

**Install proof**: operation, tool name/version, package + component digests,
capabilities requested/granted/denied, projected paths, install digest.

**Invoke proof**: operation, command, tool name/version/digest, args,
exit code, capabilities used, invoke digest.

Both are deterministic and serializable.

## Gate Criteria (T2.0)

| Gate | Criterion | Evidence |
|------|-----------|----------|
| G1 | Tool manifest schema exists | `manifest.rs` — ToolManifest with validation |
| G2 | Content-addressed tool store exists | `store.rs` — ToolStore with blob/manifest/index |
| G3 | Install from local manifest works | `install_jq_succeeds`, `install_coreutils_projects_all_commands` |
| G4 | Installed tool appears in PATH | `installed_tool_resolvable`, bundle commands resolve |
| G5 | command.exec can invoke installed tool | `invoke_jq_succeeds`, `bundle_command_resolves_to_parent` |
| G6 | Declared capabilities enforced | `filesystem_read_outside_workspace_denied`, `network_denied_for_sandboxed_tool` |
| G7 | Install emits proof | `install_emits_proof`, `proof_json_roundtrip` |
| G8 | Runtime invocation emits proof | `invocation_emits_proof`, `proof_captures_args`, `invoke_proof_json_roundtrip` |
