# Agent Skill Projection

**Version**: 1.0
**Date**: 2026-04-24

## Purpose

Generate agent-framework-facing skill descriptors from WasmMachine manifests. Descriptors are for discoverability and prompt construction. They cannot grant execution authority.

## Architecture

```
Internal AgentManifest (authority)
  → skill_projection::project()
    → SkillManifest (discovery-only)
      → SkillDescriptor + SkillBinding per tool
        → validate_binding() (authority fence)
          → pass: execution proceeds through internal capability model
          → fail: execution rejected (fail closed)
```

## Skill Descriptor

Each skill carries:
- `name` — framework-facing display name
- `description` — human-readable summary
- `input_schema` — JSON Schema for tool parameters
- `capability_hint` — capability kind (for categorization, not authority)
- `effects` — declared effect types
- `requires_approval` — boolean
- `binding` — internal binding metadata (opaque to framework)

## Binding Metadata

The `SkillBinding` connects a descriptor back to the internal capability model:

```json
{
  "internal_tool": "grep",
  "internal_capability": "filesystem.read",
  "internal_resource_class": "Filesystem",
  "manifest_digest": "a1b2c3d4"
}
```

Execution resolves through this binding, not through the skill name.

## Authority Fence

`validate_binding()` checks:

1. **Internal tool exists** in the manifest
2. **Capability kind matches** between binding and internal tool
3. **Resource class matches** between binding and internal tool
4. **Manifest digest is current** (not stale)

If any check fails, execution is rejected. There is no fallback.

## What Cannot Happen

| Attempt | Result |
|---------|--------|
| Forge a binding to a nonexistent tool | Rejected — "not found" |
| Change capability kind in binding | Rejected — "capability mismatch" |
| Use a stale manifest digest | Rejected — "stale" |
| Rename skill display name | Allowed — binding.internal_tool unchanged |
| Edit binding.internal_tool | Rejected — original tool not found |

## Integration Boundary

The skill projection is the outermost layer. The execution path is always:

```
Skill descriptor (discovery)
  → binding validation (authority fence)
    → internal capability lookup
      → policy check
        → adapter dispatch
          → structured result
            → audit + proof
```

No layer in this chain can be skipped. The skill descriptor only enters at the top.
