# Agent Tool Manifest Compatibility

**Version**: 1.0
**Date**: 2026-04-24

## Core Rule

External manifests are views, not authority.

The internal `AgentManifest` is the source of truth. External tool manifests are derived views for discovery by external consumers (agent frameworks, skill systems, API clients). They cannot grant capabilities, alter policy, or introduce tools that don't exist internally.

## Architecture

```
Internal AgentManifest (authority)
  → export_manifest() (lossy projection)
    → ExternalManifest (view)
      → validate_import() (authority fence)
        → ImportValidation (pass/fail with violations)
```

## External Manifest Format

Format identifier: `wasmmachine-tools/v1`

Each exported tool carries:
- `name` — display name (may differ from internal)
- `internal_name` — authoritative identity (must match internal)
- `description` — human-readable summary
- `capability` — capability kind (e.g., `filesystem.read`)
- `resource_class` — ResourceClass (e.g., `Filesystem`)
- `parameters` — JSON Schema for tool arguments
- `effects` — declared effects (e.g., `["network"]`)
- `requires_approval` — boolean
- `audited` — boolean

The manifest also includes:
- `source_digest` — FNV-1a hash of the internal manifest (binding)
- `capabilities` — list of declared capability kinds with enabled state
- `policy_summary` — non-authoritative summary (trust mode, roots, hosts)

## Authority Preservation

The validation fence (`validate_import()`) enforces:

1. **Source digest** must match the internal manifest
2. **Every external tool** must exist in the internal manifest (by `internal_name`)
3. **Capability kind** must match between external and internal
4. **Resource class** must match
5. **Effects** must be a subset of internal effects
6. **Capabilities** must be a subset of internal capabilities
7. **Extra tools** are rejected
8. **Extra capabilities** are rejected
9. **Unknown formats** produce warnings

## What Cannot Happen

| Attempt | Result |
|---------|--------|
| Add a tool not in internal manifest | Rejected — "not found in internal manifest" |
| Change a tool's capability kind | Rejected — "capability mismatch" |
| Add an effect not declared internally | Rejected — "effect not in internal manifest" |
| Declare a capability not in internal | Rejected — "not declared in internal manifest" |
| Tamper with source digest | Rejected — "source_digest mismatch" |
| Rename tool's display name | Allowed (warning), internal_name unchanged |

## Proof Binding

Proof artifacts (`proof.json`) always reference:
- `tool` — the internal tool name
- `capability` — the internal capability kind
- `adapter` — the internal adapter identity

Never:
- External display names
- External parameter schemas
- External policy summaries

The proof model is decoupled from the compatibility layer.
