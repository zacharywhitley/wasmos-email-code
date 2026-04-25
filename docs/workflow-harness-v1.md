# Workflow Harness v1

**Status**: Proven  
**Module**: `crates/v86-component/src/agent_edge/workflow_harness.rs`  
**Depends on**: `agent-tool-abi/v1` (E1.1), MCP projection (E1.2), chain composition (T1.4)

## Overview

The workflow harness proves that real agent workflows flow end-to-end
through the frozen projection and ABI layers with proof continuity.
Each workflow step traverses the full stack:

```
McpToolCall
  → project_request()     (E1.2)
  → AgentToolRequest v1   (E1.1)
  → substrate execution   (simulated, produces CanonicalResult)
  → ChainBuilder.step()   (T1.4, proof continuity)
  → AgentToolResponse v1  (E1.1)
  → project_response()    (E1.2)
  → McpToolResult
```

## Workflows

### W1: inspect / edit / read (filesystem round-trip)

| Step | MCP Tool | ABI Tool | Capability |
|------|----------|----------|------------|
| 0 | `list_directory` | `fs.list` | `filesystem.list` |
| 1 | `write_file` | `fs.write` | `filesystem.write` |
| 2 | `read_file` | `fs.read` | `filesystem.read` |

Denial variant: `.env` read blocked at step 1, step 2 never executes.

### W2: edit / diff / add / commit / status (git cycle)

| Step | MCP Tool | ABI Tool | Capability |
|------|----------|----------|------------|
| 0 | `write_file` | `fs.write` | `filesystem.write` |
| 1 | `git_diff` | `git.diff` | `repository.sync` |
| 2 | `git_add` | `git.add` | `repository.sync` |
| 3 | `git_commit` | `git.commit` | `repository.sync` |
| 4 | `git_status` | `git.status` | `repository.sync` |

Denial variant: commit denied at step 3, status never executes.

### W3: fetch / write / read (HTTP to filesystem)

| Step | MCP Tool | ABI Tool | Capability |
|------|----------|----------|------------|
| 0 | `http_fetch` | `http.fetch` | `network.fetch` |
| 1 | `write_file` | `fs.write` | `filesystem.write` |
| 2 | `read_file` | `fs.read` | `filesystem.read` |

Denial variant: fetch to unapproved host blocked at step 0.
Error variant: write to nonexistent directory fails at step 1.

## Invariants Proven

1. **Success paths complete end-to-end** — all steps execute, chain completes
2. **Denial paths stop safely** — no steps execute after denied step
3. **request_id preserved** — MCP id flows through to response at every step
4. **proof_ref on every action** — trace_id and chain_digest present
5. **Workflow-level proof continuity** — ChainBuilder links all steps
6. **Chain digest deterministic** — identical workflows produce identical digests
7. **No adapter identity leaks** — responses and MCP results are adapter-free
8. **ABI version consistent** — every request and response carries `agent-tool-abi/v1`
9. **Pre-substrate rejections handled** — unknown tools fail without reaching substrate

## Test Coverage

16 tests covering:
- 3 success workflows (W1, W2, W3)
- 4 denial/error workflows (W1-denied, W2-denied, W3-denied, W3-error)
- 5 golden fixture tests (shape, digest stability, MCP result)
- 4 cross-workflow invariant tests (determinism, adapter leakage, ABI version, unknown tool)
