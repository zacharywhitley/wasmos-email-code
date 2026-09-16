# MCP / Skill Agent Projection v1

**Status**: Frozen  
**Module**: `crates/v86-component/src/agent_edge/`  
**Depends on**: `agent-tool-abi/v1` (E1.1)

## Overview

The agent edge projection layer bridges MCP JSON-RPC and skill framework
calls to the frozen agent tool ABI v1. Neither MCP nor skill clients depend
on internal capability kinds, adapter identities, or proof representations.

```
MCP client / Skill framework
  → project_request()
  → AgentToolRequest v1  (frozen envelope)
  → substrate execution  (internal, opaque)
  → AgentToolResponse v1 (frozen envelope)
  → project_response()
  → McpToolResult / SkillCallResult
```

## MCP Projection

### Tool Name Mapping

| MCP Name | ABI v1 Name | Capability |
|----------|-------------|------------|
| `create_directory` | `fs.mkdir` | `filesystem.write` |
| `git_add` | `git.add` | `repository.sync` |
| `git_commit` | `git.commit` | `repository.sync` |
| `git_diff` | `git.diff` | `repository.sync` |
| `git_status` | `git.status` | `repository.sync` |
| `http_fetch` | `http.fetch` | `network.fetch` |
| `list_directory` | `fs.list` | `filesystem.list` |
| `read_file` | `fs.read` | `filesystem.read` |
| `remove_file` | `fs.remove` | `filesystem.write` |
| `run_command` | `cmd.run` | `command.exec` |
| `write_file` | `fs.write` | `filesystem.write` |

Exactly 11 MCP tools, 1:1 with ABI v1 tools.

### Request Projection

`project_request(McpToolCall) -> Result<AgentToolRequest, AgentToolError>`

- Maps MCP tool name to ABI v1 tool name
- Sets `request_id` from MCP JSON-RPC id
- Validates the projected request against ABI v1 rules
- Unknown MCP tools fail before reaching the substrate

### Response Projection

`project_response(AgentToolResponse) -> McpToolResult`

- Success: output serialized as text content
- Denied/Failed: diagnostic message as error content, `isError: true`
- Proof reference carried in `_proof` metadata field
- No adapter identity in output

### tools/list

`mcp_tools_list() -> Vec<McpToolSchema>`

Generates MCP-compatible tool schemas from the ABI v1 surface.
Each tool gets a description and JSON Schema for input parameters.

## Skill Projection

### Request Projection

`project_skill_request(SkillCall) -> Result<AgentToolRequest, AgentToolError>`

- Skill frameworks use ABI v1 tool names directly
- Optional binding validation: checks binding capability matches tool capability
- Mismatched bindings are denied before substrate execution

### Response Projection

`project_skill_response(AgentToolResponse) -> SkillCallResult`

- `success: bool` — true only for Success status
- `output` — response data (null on failure/denial)
- `message` — "ok" or diagnostic summary
- `proof` — trace_id + chain_digest (if substrate execution occurred)

### Internal Tool Mapping

| Internal Name | ABI v1 Name |
|--------------|-------------|
| `grep` | `fs.read` |
| `python` | `cmd.run` |
| `wm-http` | `http.fetch` |
| `wm-git` | `git.status` |
| `wm-publish` | (no mapping — brokered, not agent-facing) |

## Invariants

1. Every MCP tool projects to a valid AgentToolRequest v1
2. Every ABI v1 tool has exactly one MCP projection
3. MCP tool count equals ABI v1 tool count (11)
4. request_id preserved through both projection directions
5. proof_ref survives projection (MCP: `_proof`, Skill: `proof`)
6. Pre-substrate rejections have no proof reference
7. No adapter identity (`wasi-filesystem`, `git-component`, etc.) in output
8. Binding capability mismatches fail closed (skill projection)
9. Golden JSON fixtures verify byte-level serialization stability

## Stability

This projection layer is frozen alongside the ABI v1 surface.
Adding MCP tools, changing tool name mappings, or altering response
schemas requires a new version.
