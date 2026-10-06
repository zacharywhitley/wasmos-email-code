# Cosmonic deployment: architecture

> **MOTHBALLED 2026-10-06.** The layering invariant below still
> holds — Cosmonic is a deployment target, not a dependency — and
> the `wasmos-cosmonic-adapter` crate stays because the authority
> model consumes its platform-neutral types. See the compatibility
> report header for the pause rationale.

**One-sentence invariant (campaign brief §2.1):**

> Cosmonic is a deployment target for WasmMachine, not an
> architectural dependency.

Everything below exists to preserve that invariant.

## Layer stack

```
Cosmonic Control / Desktop     ← external platform
   │
   ▼
wasmCloud host                 ← external runtime
   │
   ▼
WasmMachine Component          ← our workload artifact
   │
   ▼
WasmOS                         ← our runtime abstraction
   │
   ▼
services + Mobabi + agent      ← our domain
```

Only the `wasmos-cosmonic-adapter` crate names anything in the top
three layers. The rest of WasmMachine sees a platform-neutral
`PlatformConstraints` value and reacts to that.

## The adapter boundary

```
     +----------------------+
     |     Cosmonic         |
     | (platform specifics) |
     +-----------+----------+
                 │
                 ▼
     +----------------------+       emits
     | wasmos-cosmonic-     |────────────→  PlatformConstraints
     | adapter              |                { allowed_hosts,
     | (ONLY crate that     |                  filesystem_roots,
     |  names Cosmonic/     |                  secrets_available,
     |  wasmCloud APIs)     |                  identity_hint, ... }
     +-----------+----------+
                 │
                 ▼
     +----------------------+
     | wasmos core          |  ← reads PlatformConstraints,
     | capabilities         |    computes effective authority,
     | FortuneCookie        |    emits AuthoritySnapshot
     | TegmentumIAM         |    (feeds the Inspector campaign).
     +----------------------+
```

No wasmos-core crate takes a Cosmonic-shaped dep. If a core crate
needs the platform's answer to a question, the adapter translates.

## Capability mapping

The campaign brief §8 and the compatibility-report §5 cite this
mapping. Status column records what C3 the operator ran saw.

| WasmMachine need | Cosmonic / WASI mechanism | Adapter responsibility | Verified-by |
|---|---|---|---|
| configuration | `wasi:config` | Read config values; emit `PlatformConstraints::config` | C3 §5.1 |
| secrets | Cosmonic Control secret store (via `wasi:config/secrets`-shape) | Resolve secret handles; NEVER cache plaintext in-adapter | C7 |
| HTTP outbound | wasmCloud HTTP capability provider + allowed-hosts policy | Enumerate allowed hosts into `PlatformConstraints::allowed_hosts` | C4 |
| filesystem | `wasi:filesystem/preopens` as granted by the Workload manifest | Enumerate preopens into `PlatformConstraints::filesystem_roots` | C5 §5.1 |
| persistent workspace | Volume mount OR ZeroFS over `wasi:filesystem` | Report backing-store kind | C5 |
| clocks | `wasi:clocks/*` | pass-through — no adapter responsibility | C1 |
| randomness | `wasi:random/*` | pass-through | C1 |
| sockets | `wasi:sockets/*` or network capability provider | enumerate reachable sockets, if the Cosmonic version exposes them to the component | C4 |
| GPU | `wasi:webgpu` (if exposed) | report `webgpu` capability presence | optional |
| component execution | wasmCloud → wasmtime inside the host | **critical** — campaign C1 §3.1 verifies nested-component execution works at all | C1 |
| identity | Cosmonic workload identity → `wasmos-cosmonic-adapter` → TegmentumIAM | translate wasmCloud identity material into TegmentumIAM claims; preserve TegmentumIAM semantics | C7 |
| policy | Cosmonic workload policy + FortuneCookie | intersect, never union | C7, C4 |

**Translation rule:** the adapter emits NEUTRAL types; core code
never pattern-matches on `platform == cosmonic`. Diagnostics may
mention the platform; application logic may not.

## Effective authority computation

```
configured authority (wasmos-side grants)
            ∩
platform authority (adapter PlatformConstraints)
            ∩
identity authority (TegmentumIAM)
            ∩
policy authority (FortuneCookie)
            =
Effective AuthoritySnapshot
```

This is where the Cosmonic campaign feeds the Inspector campaign.
`PlatformConstraints` is the Cosmonic → Inspector seam. The
Inspector campaign's `AuthoritySnapshot` (Slice 1) is downstream of
`PlatformConstraints`; the two campaigns compose.

## Non-dependencies (what the adapter must NOT do)

Preserved from campaign brief §24 so later slices don't drift:

- Must NOT depend on Kubernetes client libraries. Cosmonic Control
  may run on Kubernetes; wasmos doesn't link kube-rs.
- Must NOT reach the wasmCloud control plane. The adapter only
  reads what the running component sees via its own imports.
- Must NOT expose Cosmonic APIs to agents. If an agent somehow
  gets a handle that lets it enumerate workloads, that's a bug.
- Must NOT replace FortuneCookie because Cosmonic has policy, or
  TegmentumIAM because Cosmonic has identity. The adapter
  TRANSLATES; the semantic engines stay ours.
- Must NOT fork wasmCloud. Period.

## Decision gates

**C9 is a hard stop.** Even if C10-C12 look technically approachable,
the campaign brief §25 is unambiguous: stop after Claude Code boots
inside Cosmonic Desktop, package the demo, contact Liam Randall.
Don't disappear into C10-C12.

**Any `WORK IN PROGRESS` compatibility finding is campaign output,
not failure.** A BLOCKED result that reveals a fundamental
incompatibility can successfully conclude the campaign.

## Related docs

- `docs/research/cosmonic-compatibility-report.md` — the per-slice
  runbook + results-record.
- `docs/deployment/cosmonic.md` — operator-facing deploy guide.
- `deploy/cosmonic/README.md` — artifact layout.
- `crates/wasmos-cosmonic-adapter/` — the one place Cosmonic/wasmCloud
  APIs are allowed to appear.
