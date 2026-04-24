# WasmMachine Agent Security Claim

**Version**: 1.0
**Date**: 2026-04-24
**Status**: Admitted (backed by A1–A4 implementation + B2 adversarial validation)

## Primary Claim

Given:
- a generated capability manifest (`capabilities.json`)
- a policy derived from that manifest
- typed execution adapters with uniform result envelopes
- structured audit logging (`audit.json`)
- proof artifact generation (`proof.json`)
- independent proof verification (`verify-run.js`)

WasmMachine guarantees that every admitted agent tool call is:

1. **Declared before use** — the capability kind exists in the manifest before any tool call references it
2. **Policy-checked before execution** — every tool call passes through a capability-level policy gate before reaching any adapter
3. **Dispatched only to the adapter for its declared capability kind** — no capability confusion or adapter override is possible through tool input
4. **Recorded with input digest, output digest, adapter identity, and decision metadata** — every tool call produces a proof entry regardless of outcome
5. **Replay-verifiable after execution** — the proof artifact can be independently checked against the capability manifest, audit log, and policy without re-executing the run

## Evidence

| Claim | Established by | Adversarial validation |
|-------|---------------|----------------------|
| Declared before use | A1.0 manifest generation, A2 typed capabilities | B2.3 capability typing checks |
| Policy-checked before execution | A1.1 policy enforcement | B2.3 cross-capability guard, B2.1 command injection |
| Correct adapter dispatch | A3 capability adapters | B2.1 argv integrity (no shell reinterpretation) |
| Recorded with provenance | A1.2 proof artifact | B2.4 proof integrity, tamper detection |
| Replay-verifiable | A1.3 verification gate | B2.4 tampered digest detected |

## What Is Not Claimed

1. **No claim that the invoked program is safe.** A permitted `rm -rf /workspace/data` will execute. Policy controls whether the command is admitted, not whether it is wise.

2. **No claim that command output is truthful.** A command may produce misleading stdout. The proof records what was returned, not whether it was correct.

3. **No claim that a permitted command cannot misuse its own authority.** A command admitted to run in `/workspace` has full access to that directory tree. Policy controls scope, not behavior within scope.

4. **No claim that policy is correct, only that policy is enforced.** If the policy allows `rm`, then `rm` will execute. The system guarantees enforcement of declared policy, not the wisdom of the declaration.

5. **No claim that external services are trustworthy.** The Anthropic API is called via WASI HTTP. The system does not verify the integrity of API responses beyond JSON parsing.

6. **No claim that host-side bugs are impossible.** The WASI sandbox, wasmtime runtime, and host OS are part of the trust base. Bugs below this layer are outside the claim boundary.

## Capability Taxonomy

| Capability Kind | ResourceClass | Adapter | Effect |
|----------------|---------------|---------|--------|
| `filesystem.read` | Filesystem | `wasi-filesystem` | read |
| `filesystem.write` | Filesystem | `wasi-filesystem` | write |
| `filesystem.list` | Filesystem | `wasi-filesystem` | read |
| `command.exec` | Compute | `command-service` | execute |
| `network.fetch` | Network | `wasi-http` | network |

## Policy Enforcement Points

1. **Capability-level gate** — `checkCapability(kind, params)` dispatches to kind-specific checks before any adapter is invoked
2. **Path policy** — `allowed_read`, `allowed_write`, `denied_patterns` applied to filesystem capabilities
3. **Command policy** — `denied_commands`, `denied_patterns` applied to command.exec
4. **Cross-capability guard** — command.exec also checks against `filesystem.denied_patterns` to prevent exfiltration (added after B2.3 finding)
5. **Network policy** — `allowed_hosts` applied to network.fetch

## Proof Binding

Every tool call in `proof.json` carries:
- `tool` — the tool name as requested
- `capability` — the resolved capability kind
- `resource_class` — the ResourceClass for that capability
- `adapter` — which adapter executed (or `policy-gate` for denials)
- `input_digest` — FNV-1a hash of the serialized input
- `output_digest` — FNV-1a hash of the output
- `decision` — `allowed` or `denied`

Every denial carries:
- `capability` — which capability was denied
- `resource_class` — which ResourceClass
- `reason` — the specific policy rule that triggered denial

## Verifier Obligations

The independent verifier (`verify-run.js`) checks:
1. Schema completeness (all required fields present)
2. Schema version (v2.0 typed capabilities)
3. Policy digest format validity
4. Prompt digest matches prompt text
5. Every tool call has a valid capability kind
6. Every capability maps to the correct ResourceClass
7. Every adapter identity is valid and matches the expected adapter for its capability
8. Every denial maps to a declared policy rule
9. Every tool call has a corresponding audit entry
10. Filesystem consistency (writes produce file records)
11. Command records are structured (argv arrays, not shell strings)
12. Network calls comply with allowed hosts
13. Run completeness (stop_reason or error)
14. Every used capability is declared in the manifest
15. Every used adapter is declared in the manifest
