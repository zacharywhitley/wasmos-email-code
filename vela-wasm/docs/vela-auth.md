# Vela Authentication + Authorization — Architectural Outline

**Status:** outline, 2026-08-06
**Frames:** [decisions.md#d-015](./decisions.md#d-015)
**Companion to:** [vela-framework.md](./vela-framework.md), [vela-strategy.md](./vela-strategy.md), [vela-progressive-reactivity.md](./vela-progressive-reactivity.md), [decisions.md#d-013](./decisions.md#d-013) (mount-time capability check)

## Central principle

**Identity is a runtime service, authority is explicit data, policy is declarative, and enforcement occurs at every protected boundary.**

Authentication and authorization are part of the application model, routing model, state model, and deployment environment — not middleware every application assembles independently. Vela makes secure applications easy without turning identity into a mandatory hosted platform dependency.

## Five separate concerns

Vela distinguishes explicitly:

| Concern | Question |
|---|---|
| **Authentication** | Who is making the request? |
| **Authorization** | What is that identity allowed to do? |
| **Delegation** | What authority can one component or user grant to another? |
| **Audit** | Why was access allowed or denied? |
| **Revocation** | How is previously granted authority withdrawn? |

Most frameworks provide login helpers, call that "authentication support," and scatter authorization checks through route handlers and UI conditionals. That is not sufficient.

## Authentication as a host service

Authentication is exposed through a stable Vela/WasmOS WIT interface rather than embedded directly into application code:

```wit
interface identity {
    authenticate: func(request: auth-request) -> result<principal, auth-error>;
    current-principal: func() -> option<principal>;
    refresh: func() -> result<principal, auth-error>;
    logout: func() -> result<_, auth-error>;
}
```

A `principal` is more general than a user:

```
Principal
├── human user
├── service
├── device
├── application
├── workload
└── delegated agent
```

That lets Vela support the full identity landscape uniformly:

- Passwordless login
- Passkeys / WebAuthn
- OAuth 2.0 and OpenID Connect
- Enterprise SSO
- Client certificates
- Device identities
- Service-to-service identities
- Offline / local identities
- Anonymous and guest sessions

The application depends on the identity contract, not on Auth0, Okta, Cognito, Keycloak, or any other provider.

## Authorization is declarative

Not this:

```js
if (user.roles.includes("admin")) { /* ... */ }
```

Instead, close to the protected operation:

```
route "/projects/{project}/settings" {
    require project.manage(project)
}
```

Or on a component operation:

```
component document-editor {
    action save(document-id) {
        require document.write(document-id)
    }
}
```

Or at the data boundary:

```
query project_documents(project_id) {
    require project.read(project_id)
}
```

The runtime enforces the same policy whether the operation originates from a browser event, an HTTP request, a local application, a background task, a VS Code client, another Wasm component, or a migrated WasmOS instance.

**Hiding a button in the browser is not authorization.**

## Capabilities are the native model

Rather than making roles the fundamental primitive, Vela uses **scoped capabilities**:

```
document.read:1234
document.write:1234
project.admin:alpha
table.query:customers
```

A capability carries:

- Subject
- Resource
- Permitted operation
- Scope
- Expiration
- Delegation constraints
- Issuer
- Audience
- Revocation identifier
- Provenance

Roles still exist, but they compile into capabilities or policy decisions. A role is an administrative grouping, not the actual authority presented to a component.

This composes with existing architecture:
- [D-013](./decisions.md#d-013)'s `CapabilityGrant` (audience/expires_at/projection_scope) is already this shape at the mount-time boundary.
- WasmOS + Citadel + FortuneCookie provide the underlying capability infrastructure this outline builds on.

Properties this gives us:

- Components receive only the authority they need.
- Authority can be delegated without sharing credentials.
- Service-to-service calls use the same model as user actions.
- Offline applications can retain explicitly bounded authority.
- Migrating a workload does not implicitly broaden its access.
- Browser code does not receive a universal bearer token.

## Enforcement at every boundary

Authority is enforced at four levels, not just one:

### Route boundary

```
GET /account
require account.read(current-user)
```

### Component boundary

A component invocation carries a principal and capability context.

```
invoke invoice-service.create(...)
with authority invoice.create(customer-123)
```

### State boundary

State subscriptions and mutations must be authorized independently:

```
subscribe orders
where customer_id = current_principal.customer_id
```

A user must not be able to subscribe to unauthorized state merely because they cannot render the corresponding UI.

### Data boundary

Database operations preserve authorization context so policy can be enforced close to the data. This is especially important for the Vela table model: a table view must not download a complete relation and merely hide unauthorized rows. Authorization constrains the relation itself.

## Authentication state is ordinary reactive state

Authentication status participates in Vela's dependency system:

```
when identity.current changes:
    reevaluate authorized views
    refresh scoped subscriptions
    invalidate unauthorized state
```

But authentication does not require the entire application to become reactive. A page can remain primarily server-rendered while only its login indicator and protected actions respond to identity changes — reinforcing [D-014](./decisions.md#d-014)'s progressive-reactivity commitment: applications adopt a little reactivity without buying into an application-wide reactive runtime.

## Server-side and client-side policy share one source

Vela never requires developers to implement policy twice:

```js
// client
user.isAdmin
```

```rust
// server
claims.contains("admin")
```

Instead, policy is defined once and compiled into representations suitable for:

- Server enforcement
- Wasm component enforcement
- Client-side presentation decisions
- Static analysis
- Documentation
- Tests

The browser may use policy results to decide what to display; the authoritative decision remains at the protected boundary.

## Progressive enhancement

A Vela application still works through traditional HTTP mechanics:

- Secure cookies
- Redirect-based login
- CSRF protection
- Form submissions
- Server-rendered unauthorized responses

When WasmOS is available in the browser, Vela enhances that with:

- Local identity state
- Passkeys
- Token refresh
- Capability caching
- Offline authority
- Live revocation
- Cross-device session coordination

The enhanced model does not replace the basic web security model. It builds on it.

## Secure defaults

Vela makes the safe implementation the default. Developers opt OUT of safety, not into it:

- `HttpOnly`, `Secure`, appropriately scoped cookies
- `SameSite` defaults
- CSRF protection for ambient credentials
- PKCE for browser OAuth flows
- Strict redirect validation
- Session rotation
- Short-lived access authority
- Refresh-token isolation
- Token audience validation
- No tokens in browser storage by default
- Constant-time credential comparisons
- Rate-limiting hooks
- Authentication event logging
- Explicit trust-proxy configuration

## Policy model

Vela supports several policy styles behind one interface:

- Capability-based access control (CBAC — the native shape)
- Attribute-based access control (ABAC)
- Relationship-based access control (ReBAC)
- Role-based access control (RBAC — compiles down to CBAC)
- Application-defined policy functions

A policy might look like:

```
allow document.read(document)
when
    principal.id == document.owner
    or principal in document.collaborators
    or principal has capability document.read(document.id)
```

The runtime returns more than true or false:

```
Decision {
    effect: allow | deny
    policy: "document-collaborator"
    reason: "principal is a collaborator"
    obligations: [...]
}
```

That makes authorization **explainable and auditable**.

## Developer experience

`vela init` presents authentication as an explicit choice:

```
Authentication:
  ○ None
  ○ Local development identity
  ○ Passkeys
  ○ OpenID Connect
  ○ Enterprise SSO
  ○ Custom identity provider
```

The generated project includes:

- Login and logout routes
- Session management
- Principal types
- Policy definitions
- Protected-route examples
- Local development identities
- Authorization tests
- Audit hooks

Switching identities in development is trivial:

```
vela dev --as alice
vela dev --as admin
vela dev --anonymous
```

Vastly better than developers hand-crafting JWTs or disabling security locally.

## Testing is first class

Authorization is particularly suitable for systematic testing:

```
assert alice can document.read(doc1)
assert bob cannot document.write(doc1)
assert admin can document.delete(doc1)
assert expired_grant cannot document.read(doc1)
```

Vela generates a policy matrix and detects:

- Unprotected routes
- UI operations without corresponding server authority
- Capabilities that are never checked
- Policies that can never succeed
- Overly broad wildcard grants
- Conflicting rules
- State subscriptions broader than route permissions

This is an area where framework integration provides substantially more value than an authentication library.

## Layering with Citadel and FortuneCookie

Vela exposes a simple application-facing authorization model; Citadel and FortuneCookie provide the underlying authority machinery:

```
Vela application policy
        ↓
Vela authorization runtime
        ↓
Citadel capability and trust service
        ↓
FortuneCookie signed grants
        ↓
WasmOS identity, transport, storage, and audit services
```

Vela developers do not need to understand the complete capability infrastructure to protect a route. The full machinery remains available when applications need delegation, attenuated authority, offline grants, workload identity, or cross-node authorization.

This directly serves the Vela design maxim: **maximize semantic power while minimizing required internal knowledge.**

## Ties to existing decisions

- **[D-002](./decisions.md#d-002) (Vela component shape)** — the WIT wire between UI and capsule sides carries the principal + capability context. Authorization at the component boundary is a natural extension of the existing WIT interface.
- **[D-006](./decisions.md#d-006) (instance identity)** — instance-name scope IS the state-boundary axis. A subscription to `orders` where `customer_id = current_principal.customer_id` maps onto D-006's caller-supplied logical name + capsule-scoped authority.
- **[D-007](./decisions.md#d-007) (adapter fit tiers)** — every peer-framework adapter (React/Vue/Svelte/Angular/HTMX) reads from the same identity + policy sources. Adapters do not implement their own authz.
- **[D-011](./decisions.md#d-011) (Styling IR)** — orthogonal. Authorization decisions may flow into style state (e.g. a `state disabled` variant for buttons the principal can't invoke), but the styling layer is not the enforcement layer.
- **[D-013](./decisions.md#d-013) (mount-time capability check)** — `CapabilityGrant` already ships with `audience/expires_at/projection_scope` + `ParameterSchemaChecker`. That's the runtime substrate for the state boundary. D-015's route and component boundaries build alongside; the data boundary needs Citadel's per-relation machinery.
- **[D-014](./decisions.md#d-014) (progressive reactivity)** — authentication state can be reactive in one small region without turning the whole page reactive. A static page's login indicator uses `vela.derive` on `identity.current`; nothing else needs to change.

## Delivery is a separate concern

This document is architecture, not a shipping schedule. Actually landing the `identity` WIT interface, the declarative `require ...` grammar, the policy compiler, `vela init` auth choices, and Citadel wiring is [D-015](./decisions.md#d-015) work — the decision entry adopts the constraints; concrete deliverables come in subsequent PLAN.md entries.

Confirmed Phase-1 slice (per 2026-08-06 scoping — commits itself will land as separate PRs):
- `identity` WIT interface + `principal` type + `AllowAll`-shaped Phase-1 checker.
- Route boundary `require` decorator (server-side; browser reflection is presentational only).
- Session management defaults (cookies + CSRF).
- **Four first-party identity providers ship together:**
  - `@vela/identity-local` — local development identities + `vela dev --as <name>`.
  - `@vela/identity-passkeys` — WebAuthn passkeys as the modern default. **Server side** consumes [`passkey-server`](../../passkey-server/README.md) (axum-native, `webauthn-rs` 0.5 under the hood): `~300 LOC` route surface, `AuthedPrincipal` extractor, pluggable `SessionBackend`, `install_revocation_hook` composing directly onto D-015's revocation concern. `passkey-server`'s free-form `claims` bag on `Principal` aligns with [D-016](./decisions.md#d-016)'s identity-vs-authority split — identity stays lean, authority rides FortuneCookie. **Browser side** for wasm-component consumers has [`pkcs11-webauthn-adapter`](../../pkcs11-webauthn-adapter/README.md) as an optional stack: exports a subset of `pkcs11:host` backed by `navigator.credentials.{create, get}`, letting wasm components use YubiKey / Touch ID / Windows Hello / Android Biometric as if they were PKCS#11 keys — without a gateway server or HSM. Useful when a Vela component running in-browser needs to sign against a user-controlled authenticator directly.
  - `@vela/identity-oidc` — OpenID Connect for the broadest external-provider reach. Consumes [`jwt-wasm`](../../jwt-wasm/README.md) (`tegmentum:jwt/tokens@0.1.0` WebAssembly component; HS256/HS384/HS512 + RS256 + ES256 + EdDSA; RustCrypto — no `ring`, builds cleanly for `wasm32-wasip2`) for id-token verification. Full OAuth 2 / OIDC flow (authorization code + PKCE + token exchange + refresh) needs a client crate on top; likely candidates are the crates.io [`openidconnect`](https://crates.io/crates/openidconnect) and [`oauth2`](https://crates.io/crates/oauth2) crates — neither is in-tree yet, so this provider's landing PR picks the specific dep chain.
  - `@vela/identity-enterprise-sso` — SAML / enterprise SSO for corporate deployments. Library choice deferred to the landing PR; likely candidates: [`samael`](https://crates.io/crates/samael) or [`samuel`](https://crates.io/crates/samuel) for SAML 2.0, plus `jwt-wasm` for the SAML-assertion-to-session-token bridge.
- One example app per provider, plus a combined `vela init` prompt that surfaces the four as opt-in choices.

Deferred to later phases:
- Declarative policy grammar + compiler — **direction confirmed 2026-08-06: custom DSL that compiles to FortuneCookie grants** (see [D-016](./decisions.md#d-016)). Parser + compiler design lands as its own decision (reserved D-017 slot).
- Citadel / FortuneCookie wiring — Phase 2+ per [vela-fortunecookie-integration.md](./vela-fortunecookie-integration.md).
- Delegation and attenuated authority — capability shape ships from day one, runtime enforcement lands with Citadel.
- Live revocation.
- ReBAC / ABAC style predicates.
- Cross-device session coordination.
