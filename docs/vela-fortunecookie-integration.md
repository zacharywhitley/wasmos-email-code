# Vela + FortuneCookie Integration — Architectural Outline

**Status:** outline, 2026-08-06
**Frames:** [decisions.md#d-016](./decisions.md#d-016)
**Companion to:** [vela-auth.md](./vela-auth.md), [decisions.md#d-015](./decisions.md#d-015)
**External:** [~/git/fortunecookie/](../../fortunecookie/README.md) — portable executable capabilities for distributed authorization

## Central position

**Vela speaks in principals, resources, actions, and policy. FortuneCookie is how that authority becomes portable, delegable, and cryptographically verifiable.**

FortuneCookie is Vela's **underlying authorization mechanism**, not Vela's public authentication API. Vela developers write declarative `require document.read(id)`; the runtime translates that into FortuneCookie authorization checks. The full FortuneCookie machinery — signature verification, caveat inspection, issuer-key resolution — remains directly accessible for advanced cases, but ordinary Vela applications never touch it.

## Why FortuneCookie fits Vela

FortuneCookie is a strong fit for what Vela actually needs:

- Explicit, scoped authority
- Delegation between users, components, services, and agents
- Attenuation of permissions
- Expiration and revocation
- Offline-verifiable grants
- Authority that survives transport changes
- A common model across browser, server, WasmOS, and native hosts

That is much better aligned with Vela than building authorization around JWT claims, sessions, or framework-specific role checks.

FortuneCookie's own [README](../../fortunecookie/README.md) frames its shape as "portable executable capabilities" — the authorization policy is transported as WebAssembly components a verifier executes, rather than serialized data some interpreter re-interprets per system. That maps directly onto Vela + WasmOS's substrate: components, WIT interfaces, cross-host portability.

## Recommended layering

```
Vela authentication API
        ↓
Vela principal and authorization context
        ↓
Vela policy engine
        ↓
FortuneCookie grants
        ↓
Citadel trust, issuance, revocation, and audit
```

Authentication establishes a `principal` (per [D-015](./decisions.md#d-015)'s `identity` WIT interface). FortuneCookie expresses what that principal — or the component acting on its behalf — is authorized to do.

For example, after an OpenID Connect login the identity provider returns:

```
principal: user:alice
```

Vela or Citadel then derives narrowly scoped FortuneCookie grants:

```
project.read:alpha
document.write:doc-123
profile.update:user-alice
```

The application does not continue passing the original identity-provider token around internally.

## Do not expose raw FortuneCookie machinery everywhere

A Vela developer normally writes:

```
route "/documents/{id}" {
    require document.read(id)
}
```

Not:

```
verify_fc_signature(...)
inspect_caveat(...)
resolve_issuer_key(...)
```

The runtime translates the declarative requirement into a FortuneCookie authorization check. Ordinary Vela applications interact with the higher-level model:

```
authorize(principal, action, resource, context)
```

The result includes:

```
decision:    allow
grant:       fc:...
reason:      delegated by project owner
expires_at:  ...
```

## Authority is separate from identity profile data

A FortuneCookie is not a replacement for the user directory.

A grant contains or references only what is necessary to authorize an operation:

- Subject / holder
- Issuer
- Audience
- Resource
- Operation
- Scope
- Expiration
- Delegation constraints
- Revocation handle
- Contextual caveats

It does NOT carry arbitrary profile fields (display name, preferences, organization metadata, email) unless policy specifically requires them.

**Identity and authority remain separate.** The identity provider owns display name + email + org metadata; FortuneCookie owns authority; policy decides which fields cross the boundary.

## Attenuated grants across component boundaries

This is where the integration is especially valuable.

Suppose a browser session has authority to manage a project. When it invokes a document component, the runtime does NOT pass the entire session authority. It mints or derives a narrower grant:

```
session authority:
    project.admin:alpha

document component receives:
    document.write:doc-123
```

The component can then call another service with an even narrower grant:

```
storage.write:documents/doc-123
```

That gives Vela **object-capability-like behavior across component boundaries** without forcing developers to manually construct the whole chain. Composes with [D-002](./decisions.md#d-002)'s split-directory component shape: the WIT wire between UI and capsule sides carries the attenuated grant as part of the mount request's capability context (see [D-013](./decisions.md#d-013)'s `CapabilityGrant`).

## Bind grants to their intended environment

FortuneCookie grants support caveats such as:

- Valid only for a particular application
- Valid only for a particular component
- Valid only for a specific WasmOS instance
- Valid only for one browser session
- Valid only for one request or action
- Valid only while offline within a bounded interval
- Valid only over an authenticated channel
- Non-delegable
- Delegable only with reduced scope

Example:

```
allow document.write:doc-123
audience    = component:editor
expires     < 2026-08-06T12:00:00Z
delegation  = attenuate-only
```

That materially limits the damage from accidental leakage.

## Sessions still exist

Integrating FortuneCookie does not mean every browser interaction carries a large serialized grant.

A traditional secure session cookie identifies a server-side authorization context. That context holds or derives FortuneCookie grants. The browser-facing choices:

### Server-backed session

```
browser cookie → session → FortuneCookie authority set
```

Best for conventional web applications.

### Holder-carried capability

```
browser or component carries an attenuated FortuneCookie
```

Best for offline operation, cross-service invocation, delegated actions, portable workloads.

### Local WasmOS authority context

```
WasmOS identity service → locally cached grants → runtime checks
```

Best for Vela applications running with WasmOS in the browser or natively.

Vela chooses the representation based on deployment and threat model rather than forcing one universal transport.

## Policy issues; FortuneCookie represents

The policy engine and FortuneCookie do NOT compete.

| Layer | Answers |
|---|---|
| Policy | Under current application rules, may this authority be issued or exercised? |
| FortuneCookie | What authority was granted, by whom, under what restrictions, and can it be verified? |
| Citadel | Trust, issuance, and revocation lifecycle. |
| Vela runtime | Enforces authority at every protected boundary. |

**Candidate enforcement runtime.** [`unified-capability-authority-framework`](../../unified-capability-authority-framework/README.md) (UCAF) is a dispatch-control layer over host-provided operations for WebAssembly components — signed manifests grant components capabilities by name; a broker enforces them; adapters expose semantic operations (`sign`, `read`, `invoke`) and backends (PKCS#11, software, …) implement them out of sight of authors. Its enforcement shape (broker + capability broker → adapter → backend) is exactly what the "Vela runtime enforces at every protected boundary" row needs. Composition sketch: FortuneCookie is the grant representation the broker consults; UCAF is the runtime that dispatches component invocations through the broker. Whether UCAF ships as the reference enforcement runtime OR as one of several supported host-provided authorization backends behind the `authorization-provider` interface is a Phase-2 design decision — noting the candidate here so the discussion has a concrete artifact to reference.

## The main architectural risk

The danger is making FortuneCookie so central that Vela becomes impossible to use without the entire WasmOS/Citadel stack.

**Avoid that.**

Vela defines a generic **authorization-provider interface**:

```wit
interface authorization-provider {
    authorize: func(request: authorization-request)
        -> result<authorization-decision, authorization-error>;
    derive: func(authority: authority, restriction: restriction)
        -> result<authority, authorization-error>;
}
```

FortuneCookie is the **canonical implementation**, but Vela also permits:

- An in-process development provider
- A conventional session / RBAC provider
- Enterprise policy engines
- Host-provided authorization
- Custom implementations

That preserves Vela's incremental adoption story (per [D-014](./decisions.md#d-014)). A React application loading WasmOS or a small standalone Vela site does not need to deploy the entire trust infrastructure on day one. The `@vela/authz-dev` provider is enough for a form-workspace-scale app; `@vela/authz-fortunecookie` upgrades in place when the application graduates.

## Integration in three phases

1. **Phase 1 — Provider-neutral interfaces.** Define Vela's `identity` (per D-015) + `authorization-provider` WIT interfaces. Ship the in-process dev provider. Ship one route example demonstrating the contract. FortuneCookie is not yet wired.
2. **Phase 2 — FortuneCookie as reference implementation.** `@vela/authz-fortunecookie` ships as the canonical provider. Consumers pick between it and the dev provider via `vela init`. Basic verification + grant issuance work; delegation is present in the capability shape but not yet enforced.
3. **Phase 3 — Deep runtime integration.** Attenuation across component calls (D-002's WIT wire carries attenuated grants; D-006's instance-name authority composes with delegation constraints); delegation between users / services / agents; offline authority with bounded intervals; live revocation via Citadel; migration-aware caveats (a workload that migrates across WasmOS instances re-checks its grants at the destination).

Each phase ships as its own PR + spec, not as one landing. FortuneCookie itself is currently draft (per its README) so Phase 2+ dependencies land as the upstream reaches production readiness.

## Ties to existing decisions

- **[D-002](./decisions.md#d-002) (Vela component shape)** — the WIT wire carries the attenuated FortuneCookie grant as part of the mount request's capability context. No change to the split-directory shape.
- **[D-006](./decisions.md#d-006) (instance identity)** — instance-name scope IS a natural caveat axis. A grant scoped to `instanceName = "session-abc"` is enforceable directly by the runtime against D-006's caller-supplied logical name + capsule-scoped authority machinery.
- **[D-013](./decisions.md#d-013) (mount-time capability check)** — the existing `CapabilityGrant` (audience / expires_at / projection_scope) is a proper subset of the FortuneCookie grant shape. Migration path: the same fields carry through; new fields (delegation-constraints, revocation-handle, issuer signature) layer on additively. No API break.
- **[D-014](./decisions.md#d-014) (progressive reactivity)** — grants are ordinary reactive state. A `vela.derive` on `identity.current` recomputes the visible-authority set when the principal changes; the enforcement decisions still happen server-side.
- **[D-015](./decisions.md#d-015) (auth as first-class Vela architecture)** — this doc is the "which provider ships as canonical" companion to D-015's "auth is architecture" commitment. D-015 defines what Vela says; D-016 defines what carries it.

## Delivery is a separate concern

This document is architecture, not a shipping schedule. Actually landing the `authorization-provider` WIT interface, the FortuneCookie provider package, the dev provider, and the runtime enforcement is [D-016](./decisions.md#d-016) work — the decision entry adopts the constraints; concrete deliverables come in subsequent PLAN.md entries.
