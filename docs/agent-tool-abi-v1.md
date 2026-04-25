# Agent Tool ABI v1

**Status**: Frozen  
**Version**: `agent-tool-abi/v1`  
**Module**: `crates/v86-component/src/agent_tool_abi.rs`

## Overview

The agent tool ABI is the public interface between agents and WasmMachine.
Agents see request/response envelopes with stable schemas. Internal execution
details (adapters, raw traces, canonical results) never cross this boundary.

## Public Tools

| Tool | Capability | Domain |
|------|-----------|--------|
| `cmd.run` | `command.exec` | Command |
| `fs.list` | `filesystem.list` | Filesystem |
| `fs.mkdir` | `filesystem.write` | Filesystem |
| `fs.read` | `filesystem.read` | Filesystem |
| `fs.remove` | `filesystem.write` | Filesystem |
| `fs.write` | `filesystem.write` | Filesystem |
| `git.add` | `repository.sync` | Git |
| `git.commit` | `repository.sync` | Git |
| `git.diff` | `repository.sync` | Git |
| `git.status` | `repository.sync` | Git |
| `http.fetch` | `network.fetch` | HTTP |

Exactly 11 tools. No additions without a version bump.

## Request Envelope

```json
{
  "abi_version": "agent-tool-abi/v1",
  "tool": "fs.read",
  "arguments": { "path": "/workspace/file.txt" },
  "request_id": "req-001"
}
```

Validation rules:
- `abi_version` must equal `agent-tool-abi/v1`
- `tool` must be a known tool name
- `request_id` must be non-empty
- Unknown tools are rejected before reaching the substrate

## Response Envelope

```json
{
  "abi_version": "agent-tool-abi/v1",
  "request_id": "req-001",
  "tool": "fs.read",
  "status": "success",
  "output": { "content": "file contents" },
  "diagnostics": [],
  "proof": {
    "trace_id": "trace-abc",
    "chain_digest": "deadbeef"
  }
}
```

### Status Values

| Status | Meaning |
|--------|---------|
| `success` | Tool executed, output contains result |
| `denied` | Policy blocked execution |
| `failed` | Execution attempted but errored |

### Proof Reference

Responses include an opaque `AgentProofRef` with `trace_id` and `chain_digest`.
The full `ExecutionTrace` is never inlined. Agents can use the proof ref for
verification through a separate channel.

Pre-substrate rejections (unknown tool, bad version) have empty proof refs.

## Error Codes

| Code | Status | Origin |
|------|--------|--------|
| `denied.policy` | denied | DeniedPolicy, DeniedFilesystem, DeniedNetwork |
| `denied.capability` | denied | DeniedRepository |
| `not_found` | failed | NotFoundPath, NotFoundRepo, NotFoundRef, NotFoundRemote |
| `conflict` | failed | ConflictState |
| `invalid_request` | failed | InvalidInput, envelope validation |
| `timeout` | failed | Timeout |
| `transport` | failed | Unreachable |
| `internal` | failed | InternalError |

## Invariants

1. No adapter identity (`wasi-filesystem`, `git-component`, etc.) in response JSON
2. No `ExecutionTrace` steps in response JSON
3. Request ID echoed exactly
4. ABI version echoed exactly
5. Deterministic JSON serialization (BTreeMap field ordering via serde)
6. Unknown tool names rejected at validation, never reach substrate
7. All 11 tools map to exactly one capability

## Stability Guarantee

This ABI is frozen. Changes require a new version identifier.
Adding tools, removing tools, changing capability mappings, or
altering the response schema all require `agent-tool-abi/v2`.
