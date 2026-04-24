# WasmMachine Agent Proof Model

**Version**: 1.0
**Date**: 2026-04-24

## Purpose

The proof model defines what execution evidence is captured, how it is structured, and what invariants the verifier checks. The goal is not to prove that execution was correct, but to prove that execution was governed — that every action passed through the declared capability and policy model.

## Proof Artifact Structure

Every agent run produces `proof.json` with:

```
{
  schema_version: "2.0",
  component_version: string,
  policy_digest: string,          // FNV-1a of serialized policy
  prompt_digest: string,          // FNV-1a of prompt text
  prompt_text: string,            // original prompt (may be omitted)
  started_at: number,             // epoch ms
  completed_at: number,           // epoch ms
  turns: number,                  // conversation turns
  stop_reason: string,            // "end_turn" | "max_turns"
  tool_calls: ToolCallRecord[],
  denials: DenialRecord[],
  files_created: string[],
  files_modified: string[],
  commands_executed: CommandRecord[],
  api_calls: number,
  error: string | null,
}
```

### ToolCallRecord

```
{
  turn: number,
  tool: string,                   // tool name as requested
  capability: string,             // resolved capability kind
  resource_class: string,         // ResourceClass for that capability
  adapter: string,                // adapter that executed (or "policy-gate")
  input_digest: string,           // FNV-1a of JSON-serialized input
  decision: "allowed" | "denied",
  output_digest: string,          // FNV-1a of output string
}
```

### DenialRecord

```
{
  turn: number,
  tool: string,
  capability: string,
  resource_class: string,
  reason: string,                 // specific policy rule that denied
}
```

### CommandRecord

```
{
  argv: string[],                 // structured, not shell string
  cwd: string,
  env_keys: string[],
  exit_code: number,
  timed_out: boolean,
  mode: "structured",             // must be "structured", not "legacy"
}
```

## Proof Binding Properties

The proof artifact binds the following:

| What is bound | How |
|--------------|-----|
| Policy state → proof | `policy_digest` computed from serialized policy |
| Prompt → proof | `prompt_digest` computed from prompt text |
| Tool input → proof | `input_digest` per tool call |
| Tool output → proof | `output_digest` per tool call |
| Capability kind → tool call | `capability` field on every record |
| Adapter identity → tool call | `adapter` field on every record |
| Decision → tool call | `decision` field: allowed or denied |
| Denial reason → policy rule | `reason` field maps to specific policy entry |

## What the Proof Does NOT Bind

| Not bound | Why |
|-----------|-----|
| Cryptographic integrity | FNV-1a is not cryptographic; a deployment would use BLAKE3 |
| External API response content | API responses are not digested in the current model |
| Host-side execution details | The executor's internal behavior is not observable from the component |
| Temporal ordering beyond turns | Events within a turn are not sequenced |
| File content after execution | Filesystem diff tracks names, not content hashes |

## Verifier Checks

The verifier (`verify-run.js`) performs 15 independent checks:

### Schema checks
1. All required fields present
2. Schema version is "2.0"

### Digest checks
3. Policy digest format is valid (8-char hex)
4. Prompt digest matches recomputed digest of prompt text

### Capability typing checks
5. Every tool call has a valid capability kind
6. Every capability maps to the correct ResourceClass
7. Every adapter identity is valid
8. Adapter matches expected adapter for capability kind (or `policy-gate` for denials)

### Denial mapping checks
9. Every denial's capability kind is valid
10. Every denial maps to a declared policy rule

### Correspondence checks
11. Every tool call has a corresponding audit entry (by capability kind and decision)

### Structural checks
12. Filesystem writes produce file creation/modification records
13. Command records use structured argv arrays (not shell strings)
14. Network calls comply with allowed hosts

### Completeness checks
15. Run has a stop_reason or error (no abandoned runs)

### Declaration checks
16. Every used capability is declared in the manifest
17. Every used adapter is declared in the manifest

## Verification Outcome

```
PASS: run is admissible
  All tool calls were declared, policy-checked, correctly dispatched,
  and recorded with verifiable metadata.

FAIL: <specific violation>
  At least one invariant was violated. The violation identifies the
  exact check that failed and the specific record that caused it.
```

## Relationship to Audit Log

The proof artifact (`proof.json`) and audit log (`audit.json`) serve different purposes:

| Artifact | Purpose | Granularity | Verifiable |
|----------|---------|-------------|-----------|
| `proof.json` | Structured execution summary | Per tool call | Yes — schema + digest checks |
| `audit.json` | Chronological event transcript | Per event | Cross-referenced by verifier |
| `capabilities.json` | Declared capability envelope | Per capability | Checked against used capabilities |

The verifier uses all three: proof for structure, audit for correspondence, capabilities for declaration.

## Upgrade Path

The current proof model uses FNV-1a digests (non-cryptographic). A production deployment would:

1. Replace FNV-1a with BLAKE3 (available via WASI)
2. Add content hashes for created/modified files
3. Add API response digests
4. Add component binary digest to proof
5. Sign proof artifacts with the machine's signing key
6. Chain proofs across sessions for continuity

These are additive changes that do not alter the structural model.
