# Agent Execution Substrate — Freeze Declaration

**Version**: 1.0
**Date**: 2026-04-24
**Status**: FROZEN

## Freeze Statement

The WasmMachine agent execution substrate is declared stable. All agent tools must enter through the capability model, pass policy enforcement, execute through typed adapters, emit structured envelopes, produce audit/proof artifacts, and pass verifier checks.

New tools may be added. The execution substrate may not be reopened.

## What Is Frozen

1. **Capability taxonomy**: `filesystem.read`, `filesystem.write`, `filesystem.list`, `command.exec`, `network.fetch` — each maps to a ResourceClass.

2. **Policy enforcement model**: capability-level policy gate before adapter dispatch, cross-capability guards, denied_patterns for filesystem and command.

3. **Adapter model**: typed adapters (`wasi-filesystem`, `command-service`, `wasi-http`) behind CapabilityResult envelopes.

4. **Proof artifact schema**: v2.0 with tool/capability/resource_class/adapter/input_digest/output_digest/decision per tool call.

5. **Audit log format**: chronological events with category/action/detail/metadata.

6. **Verification checks**: 15+ checks covering schema, digests, typing, correspondence, mapping, consistency, compliance, completeness.

7. **Manifest compatibility**: external manifests are views, not authority.

8. **Skill projection**: descriptors are discoverability-only, binding validation is fail-closed.

## Freeze Checks

These invariants must hold for any tool added after the freeze:

### Check 1: No shell-string command execution path exists

All command execution uses structured argv arrays via the CommandServiceAdapter. No `bash -c` or `sh -c` path exists in the agent component. The legacy fallback in the executor is for backward compatibility only and is not reachable from the agent.

**Evidence**: A4 command service, B2.1 injection tests (5/5)

### Check 2: No adapter bypass path exists

Every tool call dispatches through `executeTool()` → `checkCapability()` → adapter. There is no code path that reaches an adapter without passing through the policy gate.

**Evidence**: A3 adapter architecture, B2.3 policy boundary tests

### Check 3: No external manifest is authoritative

External manifests (B3) and skill descriptors (B4) are validated against the internal AgentManifest. Extra tools, capabilities, and effects are rejected. Source digest binding prevents tampering.

**Evidence**: B3 import validation (19 tests), B4 binding validation (15 tests)

### Check 4: No proof binds to display names only

Proof artifacts reference `tool` (internal name), `capability` (internal kind), `adapter` (internal identity). External display names, skill names, and compatibility aliases do not appear in proof records.

**Evidence**: B3.5 authority preservation test, B4.5 binding identity test

### Check 5: Denied requests produce no execution result

When policy denies a tool call, the adapter is never invoked. The proof records the denial with `decision: "denied"`, `adapter: "policy-gate"`, and the specific policy reason. No stdout, stderr, or side effects are produced.

**Evidence**: A1.1 denial tests, B2.3 cross-capability guard

### Check 6: Allowed requests produce exactly one structured result

Every allowed tool call produces exactly one CapabilityResult from exactly one adapter. The result carries `ok`, `output`, `adapter`, `metadata`, and `timestamp`.

**Evidence**: A3 adapter envelopes, verifier filesystem/command consistency checks

### Check 7: Tool authoring requires capability declaration

A new tool cannot be added without:
- Adding it to the TOOLS array
- Mapping it in TOOL_CAPABILITY_MAP
- Having its capability kind in CAPABILITY_KINDS
- Having policy checks in checkCapability()
- Having an adapter dispatch case in executeTool()

Omitting any of these results in either a compile-time gap or a runtime "unknown capability" error.

## Tool Authoring Guide

To add a new tool after the freeze:

1. **Choose a capability kind** from the existing taxonomy, or propose a new one.
2. **Add the tool to TOOLS** with name, description, and input_schema.
3. **Map it in TOOL_CAPABILITY_MAP** to its capability kind.
4. **Add policy checks** for the new capability in checkCapability().
5. **Add adapter dispatch** in executeTool() — either use an existing adapter or add a new one.
6. **Rebuild the component** (`node componentize.js`).
7. **Run the verifier** to confirm all checks pass.
8. **Run the adversarial suite** (`bash b2-adversarial.sh`) to confirm no regression.

Do NOT:
- Bypass the policy gate
- Call adapters directly from the agent loop
- Use shell strings for command execution
- Add tools that aren't in the capability manifest
- Reference external display names in proof records

## What May Change After Freeze

- New capability kinds may be added to the taxonomy
- New adapters may be added
- New policy check types may be added
- The digest algorithm may be upgraded (FNV-1a → BLAKE3)
- The verifier may add new checks
- The adversarial suite may add new tests

## What May Not Change After Freeze

- The execution pipeline: tool → capability → policy → adapter → result → proof
- The proof artifact schema (additive changes only)
- The principle that external manifests are views
- The principle that bindings are fail-closed
- The principle that denied requests produce no execution
