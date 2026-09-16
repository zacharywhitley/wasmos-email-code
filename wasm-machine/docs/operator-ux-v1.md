# Operator UX v1

**Status**: Frozen  
**Module**: `crates/v86-component/src/agent_edge/operator_report.rs`  
**Depends on**: Workflow harness (E1.3), agent tool ABI v1 (E1.1)

## Overview

Makes governed agent execution inspectable by operators without
changing ABI, projection, or substrate semantics. Two output modes:

- **Human-readable summary** (stderr) — for operators and terminals
- **Structured JSON report** (stdout) — for machines and log aggregators

## Human Summary Format

### Success

```
workflow: w2-git-cycle [completed] (5 steps)
  [0] fs.write success (request_id=w2-0, trace_id=w2-git-cycle-step-0)
  [1] git.diff success (request_id=w2-1, trace_id=w2-git-cycle-step-1)
  [2] git.add success (request_id=w2-2, trace_id=w2-git-cycle-step-2)
  [3] git.commit success (request_id=w2-3, trace_id=w2-git-cycle-step-3)
  [4] git.status success (request_id=w2-4, trace_id=w2-git-cycle-step-4)
chain_digest: 9f3ac12e
```

### Denial

```
workflow: ux-denied [failed] (2 steps)
  [0] fs.read success (request_id=deny-0, trace_id=ux-denied-step-0)
  [1] fs.read denied (request_id=deny-1, trace_id=ux-denied-step-1)
chain_digest: a1b2c3d4
denied: step=1 tool=fs.read capability=filesystem.read request_id=deny-1 code=denied.policy reason=.env denied by policy
```

### Failure

```
workflow: ux-failed [failed] (2 steps)
  [0] http.fetch success (request_id=fail-0, trace_id=ux-failed-step-0)
  [1] fs.write failed (request_id=fail-1, trace_id=ux-failed-step-1)
chain_digest: deadbeef
failed: step=1 tool=fs.write request_id=fail-1 error=not_found detail=path not found: /workspace/missing/dir/f.json
```

## Verbosity Levels

| Level | Content |
|-------|---------|
| Quiet | Workflow header + chain_digest only |
| Normal | Header + per-step summary + chain_digest + failure detail |
| Debug | Normal + adapter identity, capability, duration per step |

Adapter identity (`wasi-filesystem`, `git-component`, etc.) only appears in Debug mode.

## JSON Report Format

```json
{
  "workflow_id": "ux-success",
  "completed": true,
  "step_count": 2,
  "chain_digest": "9f3ac12e",
  "total_duration_ms": 8,
  "steps": [
    {
      "index": 0,
      "tool": "fs.read",
      "status": "success",
      "request_id": "op-0",
      "trace_id": "ux-success-step-0",
      "chain_digest": "..."
    }
  ]
}
```

Denied/failed steps include `diagnostics` array with `level`, `code`, `message`.

## Invariants

1. stdout (JSON) is byte-for-byte identical to E1.1/E1.2/E1.3 output
2. stderr (summary) is deterministic across runs
3. No adapter identity in Normal or Quiet mode
4. Debug mode explicitly labeled — operator must opt in
5. Denied summaries include: policy, capability, tool, request_id
6. Failed summaries include: error class, tool, request_id
7. chain_digest and trace_id printed in every mode
8. No new fields added to AgentToolResponse ABI
