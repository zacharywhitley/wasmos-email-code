# WasmOS Identity & Authorization Substrate — Boundary Inventory (Slice A)

**Status:** Slices A + B + C + D + E + F + follow-ons D.a + D.b + E.a all landed 2026-09-28. IAM consolidation arc is now feature-complete against the design's §36 definition of done, save for the four remaining follow-ons that need consumers or design work (C.a, C.b, D.c, D.d, E.b).

- Slice A: boundary doc + 7 questions resolved.
- Slice B (B.1/B.2/B.3 + follow-on cleanups): identity-wasm umbrella + 13-interface `wasmos:identity` WIT package.
- Slice C: `wasmos-credentials` crate — CredentialProvider trait + SoftwareProvider + FileProvider + cross-provider acceptance test.
- Slice D: `wasmos-oidc` + `wasmos-tokens` crates — OIDC discovery + JWKS + Ed25519 JWT verify + AccessToken + SecretString + TokenCache + ClientCredentialsProvider + end-to-end acquire→verify→cache-hit acceptance test.
- **Slice E: `wasmos:authorization@0.1.0` WIT + `wasmos-authorization` crate** — Q5 rename of `tegmentum:iam/fortunecookie` to `wasmos:authorization/provider` (in-place, semantics preserved). AuthorizationProvider trait (design §18 shape) + AllowAll/DenyAll reference providers + AuthorizationRegistry (first-match, unmatched → Indeterminate) + S6 invariant test (provider error never becomes Allow).

19 identity-wasm tests total (20 with `--features wasmos-oidc/reqwest`):
4 credentials cross_provider + 3 tokens end_to_end + 5 authorization basic + 4 authorization derive_adapter (E.a) + 3 credentials cross_algorithm (D.b) + 1 oidc reqwest_smoke (D.a, feature-gated).

Remaining explicit follow-ons: Slice C.a (PKCS#11 hardware adapter — pkcs11-wasm-host is wasm32-wasip2 only), Slice C.b (TPM hardware adapter — TPM2_Sign is real protocol work), Slice D.c (authorization-code + PKCE + refresh_token flows), Slice D.d (token-exchange / DPoP / mTLS-bound tokens), Slice E.b (WIT-level `check(request) → decision` if a WIT consumer needs it). **Slice F (workload identity — §24)** is next — the first slice that's genuinely new work rather than a lift, per design §36 "Workload identity: not present in either tree."
**Owner:** wasmos consolidation campaign — closing slice.
**Scope:** classify `~/git/tegmentum-iam/` and `~/git/kanidm-wasm/`
against the WasmOS Identity & Authorization Substrate design so that
Slice B onwards can move only what belongs.  The two trees are
alternative implementations of the same architectural role and must
remain swappable behind a wasmos-owned interface (see §6 Q1).

## 1. Purpose

The design's §4 phrases the boundary this way:

> **WasmOS owns mechanisms for acquiring, representing, transporting,
> protecting, and consuming identity and authorization information.
> TegmentumIAM owns authoritative identity state, policy, federation,
> administration, and server behavior.**

The corollary, from §4 verbatim: the decision test for any given
module is **"Does this code consume identity, or is it authoritative
for identity?"** Consumption belongs naturally in WasmOS.  Authority
normally does not.

This document is the artefact called for by design §32 Slice A: an
inventory of every relevant crate/module across the two source
trees, each row classified against the six-way taxonomy the design
freezes.  Nothing moves in this slice.  The output is the table plus
a candidate list plus a set of open questions the next slice will
have to answer.

## 2. Method

I read the workspace `Cargo.toml`s, the top-level READMEs, each
crate/provider/host `Cargo.toml` description field, every WIT
interface in `tegmentum-iam/wit/`, and enough `src/` file names to
disambiguate crates whose descriptions were ambiguous. No behavioural
testing was performed.

The taxonomy is the one the design defines in §32 Slice A:

- **MECHANISM** — reusable substrate WasmOS should own: crypto
  primitives, keystore glue, PKCS#11/TPM adapters, WIT interfaces
  for protocol-neutral types, token cache, discovery client, JWKS
  parser, session-id generator, credential handle abstraction.
- **CLIENT** — consumer-side code that talks to an IAM server:
  OIDC/OAuth client, token acquisition, JWT signature verification,
  authorization client stub.
- **SERVER** — authoritative IAM server behaviour: OIDC provider
  endpoints, OAuth authorization server, session storage layer,
  federation ingest, protocol shims (LDAP-facing, RADIUS-facing).
- **AUTHORITY** — data ownership / state of record: user directory
  writes, group DB, policy DB, relationship graph, storage traits
  and backends.
- **ADMINISTRATION** — provisioning, admin UI, admin CLI, lifecycle
  management, self-service password/email flows, SCIM writes.
- **UNKNOWN** — cannot classify without more information; each row
  carries the reason.

Only **MECHANISM** and **CLIENT** rows are candidates for downward
migration into wasmos.  Everything else stays where it lives today.

## 3. Inventory

### 3.1 `~/git/tegmentum-iam/`

Native library crates (`crates/`):

| path | role (one-liner) | classification | notes |
| --- | --- | --- | --- |
| `crates/iam-types` | host-side Rust mirror of `tegmentum:iam/types` — `principal`, `authenticated-principal`, `evidence`, `claim`, `authority` | MECHANISM | Exact match for design §6–§7.  Types are protocol-neutral; no OIDC assumptions in the Rust surface. |
| `crates/iam-store` | trait tree `PrincipalStore`/`CredentialStore`/`SessionStore`/`KeyStore` + in-memory reference backend, argon2 password hashing | AUTHORITY | The traits describe storing authoritative identity state; the backend *is* state of record.  The trait definitions themselves flirt with MECHANISM shape but only make sense on the server side. |
| `crates/iam-store-sqlite` | SQL backend for iam-store, composed with sqlink's `sqlite:extension/spi` | AUTHORITY | Persistence layer for IAM state.  Server-only. |
| `crates/iam-host-sqlite` | rusqlite-based host adapter for `iam-store-sqlite` | AUTHORITY | Server-only glue. |
| `crates/iam-host-wasi-compat` | wasmtime linker instances that bridge wasi 0.2.9 ↔ 0.2.12 for sqlink-composed guests | MECHANISM (wasmos-shaped) | Not identity substrate — a generic wasmtime linker shim for a WASI-version skew.  Almost certainly duplicates something already in `wasmos-runtime-*`; flag as candidate for merge, not import. |
| `crates/iam-provider-core` | shared JWT mint/verify (Ed25519 + RS256 + ES256), session-id generator, no wit-bindgen | MECHANISM | Direct fit for §14 (token model) and §17 (token caching foundations).  The verify path is exactly the JWT-substrate the design expects wasmos to own. |

Provider components (`providers/`, each is a wasm32-wasip2 cdylib):

| path | role (one-liner) | classification | notes |
| --- | --- | --- | --- |
| `providers/memory` | in-memory reference provider for `minimal-provider` world | SERVER (reference) | Test provider; only useful alongside the server host. |
| `providers/native` | full local identity core (auth, sessions, EdDSA tokens) via iam-store | SERVER | This is the built-in IAM server behaviour, packaged as a provider component. |
| `providers/native-sqlite` | SQL-persistent variant of `providers/native` | SERVER | Same as above, sqlink-composed for persistence. |
| `providers/oidc-verifier` | verification-only wasm — validates EdDSA JWTs against an embedded issuer + JWKS | CLIENT | Direct fit for §16 (OIDC/OAuth client — JWT validation + JWKS).  Prime consolidation candidate. |
| `providers/keycloak` | validates EdDSA JWTs issued by a Keycloak realm, maps `realm_access.roles` + `preferred_username` into `authenticated-principal` | CLIENT | Federation client; §16 territory. |
| `providers/kanidm` | validates EdDSA JWTs issued by a Kanidm instance, maps `groups` + `spn` claims | CLIENT | Federation client.  Note the overlap with `~/git/kanidm-wasm` in §6 open questions. |
| `providers/entra` | validates EdDSA JWTs from Microsoft Entra ID, maps `oid`/`upn`/`groups`/`roles` | CLIENT | Federation client. |
| `providers/saml-stub` | SP-side SAML AuthnResponse parser + shared XMLDSig verify surface | CLIENT (partial) / SERVER (partial) | Consumes an upstream IdP's assertion (client-shaped) but the containing WIT is a protocol adapter with SP semantics.  Full XMLDSig verify lives host-side in `hosts/server`. |
| `providers/ldap-stub` | reference LDAP compatibility adapter — accepts LDAP simple-bind / SASL bind against an in-component seed | SERVER | LDAP-facing protocol surface for tegmentum-iam; not a client of an external LDAP directory. |
| `providers/radius-stub` | RADIUS Access-Request → Accept/Reject/Challenge adapter | SERVER | RADIUS-facing protocol surface; not a client. |
| `providers/fortunecookie-stub` | reference stub of the tegmentum-iam ↔ FortuneCookie capability boundary | MECHANISM (contract) / CLIENT (stub) | The contract itself is exactly the design's §18 authorization-provider abstraction.  The stub implementation is throwaway. |

Deployment hosts (`hosts/`):

| path | role (one-liner) | classification | notes |
| --- | --- | --- | --- |
| `hosts/server` | full IAM server binary — OIDC discovery/JWKS, OAuth 2.1 (authz_code/PKCE/refresh/CC), SCIM 2.0, admin UI, WebAuthn, TOTP, federation ingest, TLS termination, per-IP rate limiting | SERVER + ADMINISTRATION | 54 source files, ~everything on the design's non-goals list (§3). |
| `hosts/wasmos` | thin re-package of `iam-server` for wasmos deployment | SERVER | Deployment shell only. |
| `hosts/browser` | small cdylib for JavaScript: PKCE code_verifier/code_challenge generation, OIDC discovery URL construction, EdDSA/RSA/P-256 verify | CLIENT | Clean fit for §16 OIDC/OAuth client.  Prime consolidation candidate for wasmos guest-side. |
| `hosts/radius-shim` | UDP listener hosting a wasm radius-provider — decodes wire, invokes provider, serialises reply | SERVER | Network shim wrapping a provider. |
| `hosts/ldap-shim` | TCP+TLS listener hosting a wasm ldap-provider — decodes BindRequest/SearchRequest, invokes provider | SERVER | Network shim wrapping a provider. |

CLI:

| path | role (one-liner) | classification | notes |
| --- | --- | --- | --- |
| `cli/` (`iam-cli`) | reqwest-based CLI: `discovery`, `login`, admin CRUD, credential rotation | ADMINISTRATION (mostly) / CLIENT (partial) | The admin verbs are ADMINISTRATION; `discovery` + `login` + PKCE handling are CLIENT-shape.  Partial-extract candidate: reusable OIDC helpers, not the CLI itself. |

WIT interfaces (`wit/*.wit`, package `tegmentum:iam@0.1.0`):

| path | role (one-liner) | classification | notes |
| --- | --- | --- | --- |
| `wit/types.wit` | `principal`, `authenticated-principal`, `authentication-context`, `evidence`, `claim`, `authority` | MECHANISM | Exact match for design §6–§9.  Frozen surface. |
| `wit/provider.wit` | provider capability discovery (feature enum) | MECHANISM | Provider-registry shape — analogue of the design's `CredentialProvider`/`AuthorizationProvider` bootstrap. |
| `wit/authentication.wit` | direct-credential authentication — password / bearer / opaque | MECHANISM (WIT contract) / SERVER (implementations) | The WIT is protocol-neutral; the guest impls that answer it are server behaviour.  Consolidate the *interface* only. |
| `wit/interaction.wit` | begin/challenge/submit multi-step auth flow — WebAuthn/MFA/redirect/SAML/device grant | MECHANISM (WIT contract) / SERVER (implementations) | Interface stays engine-agnostic; implementations are server-shaped. |
| `wit/directory.wit` | read-only identity resolution by id/username/email/external-id | MECHANISM (WIT contract) | Read side is a resolution primitive.  Note: admin *writes* live in `wit/admin.wit` — deliberately split. |
| `wit/credentials.wit` | credential metadata enumeration only; no raw-secret access | MECHANISM | Direct fit for design §11 credential handles.  Interface is already handle-shaped rather than material-shaped. |
| `wit/tokens.wit` | token issuance / verification / revocation surface — access/identity/refresh/service/backchannel-logout | MECHANISM (verify half) / SERVER (issue half) | Verification/introspection is CLIENT-shaped; issuance is SERVER.  Split. |
| `wit/keys.wit` | published verifying-key metadata (JWKS shape) | MECHANISM | JWKS discovery — pure client-side substrate. |
| `wit/sessions.wit` | server-side session record, `last-seen-at`, immediate revocation | SERVER | Session storage is authoritative continuity state. |
| `wit/webauthn.wit` | wire-shape passkey ceremony (options bytes in / response bytes out) | MECHANISM (WIT contract) | Interface is deliberately wire-shape; implementation server-side.  Interface is fine to hold in wasmos as an identity-adjacent primitive. |
| `wit/audit.wit` | audit event ingestion vocabulary | MECHANISM (partial) | Design §28 wants observability primitives; the event vocabulary is a natural client + server contract. |
| `wit/admin.wit` | administrative directory writes | ADMINISTRATION | On the wrong side of the mechanism/authority line. |
| `wit/configure.wit` | one-shot runtime configuration for a provider (set-issuer) | MECHANISM | Provider bootstrap; generic. |
| `wit/fortunecookie.wit` | IAM ↔ capability-engine boundary — derive capabilities from `authenticated-principal` | MECHANISM | Direct fit for design §18 authorization-provider interface.  Prime consolidation candidate. |
| `wit/saml.wit` | SAML `SAMLResponse` parse + normalise | CLIENT (SP ingress) | SP-side federation client; suitable for wasmos. |
| `wit/ldap.wit` | LDAP BindRequest/SearchRequest surface | SERVER | Protocol-shim server surface. |
| `wit/radius.wit` | RADIUS Access-Request adapter | SERVER | Protocol-shim server surface. |
| `wit/worlds.wit` | world compositions (`minimal-provider`, `token-provider`, verifier) | MECHANISM (WIT contract) | Composition shape; migrates with whichever interfaces it composes. |

Tests / conformance (`tests/`):

| path | role (one-liner) | classification | notes |
| --- | --- | --- | --- |
| `tests/conformance` | wasm provider conformance suite (Rust) | UNKNOWN | Migrates with whichever interfaces the suite covers — likely split across MECHANISM and SERVER. |
| `tests/conformance-oidf` | OpenID Federation conformance harness (dockerised) | SERVER | Federation is server behaviour. |
| `tests/interoperability` | live-fire integration against Auth0/Entra/Keycloak/Kanidm/Okta/Ping | CLIENT | The tests themselves exercise client-side federation; test *targets* are external servers. |
| `tests/interop` | multi-IdP docker-compose harness | CLIENT | As above. |
| `tests/protocol` | protocol adherence suite | UNKNOWN | README only; empty of code at inventory time. |
| `tests/security` | security invariants suite | UNKNOWN | README only. |
| `tests/load` | k6 load harness for token endpoint + refresh rotation | SERVER | Load tests target the server. |

Deploy artefacts (`deploy/`):

| path | role (one-liner) | classification | notes |
| --- | --- | --- | --- |
| `deploy/prometheus` | scrape config for the server's `/metrics` | SERVER | |
| `deploy/grafana` | dashboards for the server's Prometheus metrics | SERVER | |

### 3.2 `~/git/kanidm-wasm/`

Layout: an entire IAM server (kanidm v1.11.1) packaged as a wasm
component.  Upstream lives at `kanidm/upstream/` as a git subtree.
Every crate in `crates/` exists to make that upstream tree run on
wasm32-wasip2.

| path | role (one-liner) | classification | notes |
| --- | --- | --- | --- |
| `crates/kanidm-core-component` | wasm32-wasip2 component wrapping `kanidmd_lib`, exports `tegmentum:iam` + `tegmentum:kanidm-core` | SERVER + AUTHORITY | The entire authoritative kanidm server, on wasm. |
| `crates/kanidm-core-runtime` | native harness / HTTP gateway loading `kanidm-core-standalone.wasm`, serves 40+ HTTP routes incl. OIDC, OAuth2, SCIM, admin CRUD, WebAuthn | SERVER + ADMINISTRATION | Full HTTP server + admin UI. |
| `crates/kanidm-core-composer` | build-time driver invoking `wasmos-compose` to link the component + plugins | UNKNOWN (build tooling) | Not a runtime consolidation candidate. |
| `crates/kanidm-crypto-tegmentum` | wasm-safe crypto shim fronting `crypto_glue`/`kanidm_lib_crypto`, uses the `tegmentum` crypto multiplexers + `keys:keystore/signer` | MECHANISM (partial) | Currently coupled to kanidm's crypto API surface, but the "keys:keystore/signer" backing is exactly the design's §13 credential/keystore layer.  Partial extract candidate — but only after the coupling to `kanidm_lib_crypto` is severed. |
| `crates/kanidm-plugin-sdk` | serde surface over `entry-blob`/`identity-blob`/`filter-blob`/`modify-list-blob` for plugin authoring | UNKNOWN (kanidm-shaped) | This SDK exists to serve kanidm's plugin bridge; it isn't a generic wasmos primitive. |
| `crates/kanidm-plugin-noop` | reference no-op plugin | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-base` | kanidm's `plugins::base` — class=object, uuid assignment | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-refint` | referential integrity plugin — walks reference-typed attrs | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-memberof` | reverse-relationship propagation groups → members | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-dyngroup` | dynamic groups by filter | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-hmac-name-unique` | HMAC-hashed name history uniqueness | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-attrunique` | (attr, value) uniqueness extract | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-domain-info` | populates DomainUuid/DomainName/Version | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-keyobject` | KeyObject classifier — pure classification, execution stays in the aggregator | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-default-values` | AccountPolicy defaults on `UUID_IDM_ALL_ACCOUNTS` | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-spn` | `spn = name@domain_name` regeneration | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-plugin-namehistory` | seeds `NameHistory(Cid, name)` on create | AUTHORITY (kanidm-internal) | |
| `crates/kanidm-store-sqlite-wasm` | `IdlArcSqliteTransaction` bound to `sqlite:wasm/high-level` WIT — kanidm's storage backend | AUTHORITY (kanidm-internal storage) | Kanidm-shaped storage; not portable substrate. |
| `wit/kanidm-store.wit` | kanidm-specific storage WIT | AUTHORITY (kanidm-internal) | |
| `kanidm/upstream/` | git subtree at kanidm v1.11.1 | SERVER + AUTHORITY (upstream) | Not authored code. |

**Summary for kanidm-wasm:** essentially no MECHANISM or CLIENT rows.
The whole tree implements the *server + authority* side of an IAM
system.  Consolidation candidates from kanidm-wasm are limited to
the crypto shim (partial, after de-coupling) and the kanidm-specific
sqlite WIT deps (which are already wasmos concerns in a different
tree — `~/git/sqlite-wasm`).

## 4. Candidates for WasmOS

Distilling the MECHANISM and CLIENT rows into consolidation slices:

### 4.1 Whole-crate migrations (safe to lift)

- **`tegmentum-iam/crates/iam-types`** — the protocol-neutral identity
  Rust types.  Design §6–§9 asks wasmos to own exactly this shape.
  Migrates alongside the WIT interfaces below.
- **`tegmentum-iam/crates/iam-provider-core`** — JWT verify/mint +
  session-id generator (Ed25519, RS256, ES256).  Direct fit for
  design §14 token model and §17 token-cache foundations.  No
  wit-bindgen dependency; nothing kanidm-specific.
- **`tegmentum-iam/providers/oidc-verifier`** — pure JWT + JWKS
  verification wasm.  §16 OIDC/OAuth client substrate.
- **`tegmentum-iam/providers/keycloak`**,
  **`tegmentum-iam/providers/kanidm`**,
  **`tegmentum-iam/providers/entra`** — three concrete federation
  clients over `iam-provider-core`.  All three follow the same
  shape: verify EdDSA JWT + map external claims → shared
  `authenticated-principal`.  Migrate together as reference clients
  (design §16, §21 external-provider adapters).
- **`tegmentum-iam/hosts/browser`** — cdylib exposing PKCE +
  discovery-URL + JWT verify to JavaScript.  §16 guest-side client.

### 4.2 WIT contracts (whole-file, package `tegmentum:iam@0.1.0`)

Move these interface files as a coherent set into a wasmos-owned
identity WIT package (naming TBD, see §6):

- `wit/types.wit` (§6–§7 verbatim)
- `wit/provider.wit` (§12 capability discovery)
- `wit/authentication.wit` (§7 methods, but implementations stay behind)
- `wit/interaction.wit` (§7 multi-step flows)
- `wit/directory.wit` (read side — §6 principal resolution)
- `wit/credentials.wit` (§11 handle metadata)
- `wit/tokens.wit` (§14 token model; keep whole so a wasmos verifier
  and a downstream server-side issuer share the same surface)
- `wit/keys.wit` (§16 JWKS discovery)
- `wit/webauthn.wit` (interface only; §7 method)
- `wit/audit.wit` (§28 observability vocabulary)
- `wit/configure.wit` (provider bootstrap)
- `wit/fortunecookie.wit` (**this is exactly the design §18
  authorization boundary** — the interface that lets wasmos ask an
  external capability engine for a decision without knowing which
  engine)
- `wit/worlds.wit` (composition manifest; carries whichever worlds
  survive the split)
- `wit/saml.wit` (SP-ingress side — client-shape federation)

Deliberately left behind (SERVER-shaped WIT):
- `wit/admin.wit`, `wit/sessions.wit`, `wit/ldap.wit`, `wit/radius.wit`.

### 4.3 Partial-extract candidates (mixed crates)

- **`tegmentum-iam/cli/`** — the discovery + login + PKCE helpers are
  CLIENT-shape and worth extracting into wasmos; the admin verbs
  (`admin/*`, SCIM, backup) stay in tegmentum-iam.  Extract into a
  wasmos-side oidc-client crate, then let `iam-cli` depend back on
  it.
- **`kanidm-wasm/crates/kanidm-crypto-tegmentum`** — half of this
  crate is a wasmos-shaped keystore adapter (via
  `keys:keystore/signer`).  The other half is a kanidm-facing crypto
  facade.  Not moveable in Slice A shape; flag as a downstream
  cleanup once the wasmos keystore WIT stabilises.

### 4.4 Not a candidate but worth flagging

- **`tegmentum-iam/crates/iam-host-wasi-compat`** — this is a WASI
  0.2.9 ↔ 0.2.12 linker bridge for wasmtime 48.  Almost certainly
  duplicates or overlaps a wasmos-runtime concern (see the
  ADR-0029 arc memory).  Consolidation for this crate is
  "delete-and-replace with the wasmos equivalent", not "import".

## 5. Scope firewall

The following are **out of scope for the entire consolidation arc**,
per design §3 (non-goals) and §35 (things not to build yet).  They
stay in their current homes and are not touched by any subsequent
slice unless a specific carve-out is documented later.

From `~/git/tegmentum-iam/`:

- `crates/iam-store`, `iam-store-sqlite`, `iam-host-sqlite` — user /
  credential / session / key storage traits and backends.  These are
  authoritative directory persistence (design §3 "user directory",
  "group database").
- `providers/native`, `providers/native-sqlite`, `providers/memory` —
  the built-in IAM server implementations (design §3 "IAM server
  implementation").
- `providers/ldap-stub`, `providers/radius-stub` — LDAP and RADIUS
  server surfaces (design §3 "LDAP server", "RADIUS server-like").
- `hosts/server`, `hosts/wasmos`, `hosts/radius-shim`,
  `hosts/ldap-shim` — deployment hosts and protocol shims.
- `hosts/server`'s HTTP handlers: OIDC provider endpoints, OAuth
  authorization server, SCIM, `/admin/*`, `/oauth/register` (RFC 7591
  dynamic client registration), federation ingest, RFC 7009 revocation,
  RP-initiated logout, `/webauthn/register`, `/totp/*`, `/account/*`,
  admin UI (design §3 "OIDC provider endpoints", "OAuth authorization
  server", "SCIM server", "administrative UI", "account provisioning",
  "identity lifecycle management", "MFA enrolment service").
- `cli/` admin verbs (§3 "IAM administration API").
- All conformance / interop / load / security test suites *targeted at
  the server*.
- `wit/admin.wit`, `wit/sessions.wit`, `wit/ldap.wit`, `wit/radius.wit`.

From `~/git/kanidm-wasm/`:

- The entire `kanidm/upstream/` subtree — this is authoritative
  upstream kanidm, licensed MPL-2.0, and belongs to its own
  repository.
- `crates/kanidm-core-component`, `kanidm-core-runtime`,
  `kanidm-core-composer` — full IAM server + HTTP gateway + build
  tooling.  (§3 "IAM server implementation", "OIDC provider
  endpoints", "administrative UI", "user directory".)
- Every `crates/kanidm-plugin-*` — kanidm-internal plugin chain
  (§3 "user directory", "group database", "policy storage").
- `crates/kanidm-store-sqlite-wasm` — kanidm-specific storage
  backend (§3 "user directory").
- `wit/kanidm-store.wit` — kanidm-internal WIT.

The point of listing these explicitly, rather than only listing what
moves, is that design §35 warns of a set of predictable rabbit holes
("do not add: generalized policy language; user database; group
management; …").  Every item in this firewall corresponds to a §35
prohibition or a §3 non-goal.  If a later slice tries to relax the
firewall, it must cite the specific design section it is overriding.

## 6. Open questions

Questions that must be resolved before Slice B lands.  Marked
**(user)** are decisions for the maintainer; **(work)** are
questions the next slice's implementation surface must answer.

1. **(resolved 2026-09-28) tegmentum-iam and kanidm-wasm are
   alternative implementations of a shared interface.** Confirmed by
   the maintainer.  Both trees implement the same architectural role
   — an authoritative IAM server — and must be **swappable** behind
   the wasmos identity + authorization WIT surface.  wasmos owns the
   neutral contract; tegmentum-iam and kanidm-wasm are two
   conforming implementations.  This matches the design's §30
   stance.

   Two implications for subsequent slices:
   - **Kanidm is the more capable implementation and is treated as
     the reference for what a conformant implementation may need to
     export.**  `kanidm-wasm/crates/kanidm-core-component` already
     exports `tegmentum:iam` alongside its own `tegmentum:kanidm-core`,
     so the shared WIT surface is already exercised by both trees.
     When Slice B (and later) shapes the wasmos-owned interfaces,
     verify against kanidm's export surface — not against the
     minimum tegmentum-iam happens to use.  Do not amputate the WIT
     to fit the less-capable implementation.
   - **The §5 firewall stands as written.**  Both servers stay in
     their respective repositories; wasmos absorbs only the neutral
     substrate.  Note that `tegmentum-iam/providers/kanidm` (a
     federation client into an external kanidm server) is orthogonal
     to `kanidm-wasm` (a kanidm server packaged as a wasm component)
     — both are legitimate and both remain.
2. **(resolved 2026-09-28) packaging convention: umbrella-of-many.**
   New `wasmos/identity-wasm/` umbrella (same pattern as tpm-wasm
   and pkcs11-wasm).  Member crates: `iam-types`, `iam-provider-core`
   (or its Q7-merged successor), `oidc-verifier`, `keycloak-client`,
   `kanidm-client`, `entra-client`, `browser-client`, plus the WIT
   package.  Firewall lets us pull named substrate out of
   tegmentum-iam without importing its SERVER crates.
3. **(resolved 2026-09-28) WIT namespace: rename to
   `wasmos:identity` + `wasmos:authorization`.**  Design §9's
   proposal.  Cost: kanidm-wasm's `kanidm-core-component` exports
   `tegmentum:iam` today, so Slice B must rebase kanidm-wasm's WIT
   imports to `wasmos:identity` as part of the compatibility check
   (§7).  tegmentum-iam's server crates and providers rebase in the
   same slice.  Slice B is therefore not a pure "move files" slice —
   it includes a one-shot rebind of both trees' WIT surfaces.
4. **(resolved 2026-09-28) `iam-host-wasi-compat`: investigate
   during Slice B.**  Grep `wasmos-runtime-wasmtime-v48` and its
   siblings for wasi-version bridging.  If wasmos already handles
   this, delete-and-replace; if not, import as a `wasmos-runtime-*`
   member (not under `identity-wasm/`) since it is engine glue, not
   identity substrate.
5. **(resolved 2026-09-28) FortuneCookie authorization boundary
   renames in-place.**  `wit/fortunecookie.wit` → interface
   `wasmos:authorization/provider` in Slice E.  FortuneCookie
   consumer crates (see memory "ADR-0029 fc-*-wasmtime arc" — all
   four fc-*-wasmtime crates already migrated to wasmos-runtime-api)
   update in the same commit.  Atomic rename, no legacy name lingers.
6. **(resolved 2026-09-28) test split: per-slice.**  Slice D pulls
   its own OIDC/OAuth conformance subset; Slice E pulls authz tests.
   Live-fire interop harnesses (against Auth0/Entra/Keycloak/Kanidm/
   Okta/Ping) stay in tegmentum-iam because they need server-side
   test setup.  Design §33 end-to-end discriminator lands as Slice F's
   own harness, not a lifted suite.
7. **(resolved 2026-09-28) crypto dedup: merge both into one wasmos
   crypto crate now — scope expansion.**  The arc absorbs the
   kanidm-crypto-tegmentum de-coupling from `kanidm_lib_crypto` that
   the doc's initial draft had deferred to a separate kanidm-internal
   cleanup.  Implications for subsequent slices:
   - `identity-wasm/iam-provider-core` (final crate name TBD; may
     become `identity-wasm/crypto-core` or similar) becomes the sole
     JWT/crypto path in wasmos and satisfies design §36 line 12.
   - A new sub-slice — call it **Slice C.5**, or fold into whichever
     of Slice C (credentials) / Slice D (tokens) first needs the
     merged crypto crate — handles the de-coupling: identify
     kanidm's uses of `kanidm_lib_crypto` via `kanidm-crypto-tegmentum`,
     rewrite them against the wasmos crypto crate, retire the shim.
   - Blocks Slice D on the kanidm-internal cleanup, but the
     maintainer accepted the larger scope 2026-09-28.
   - kanidm-wasm as a whole still stays in its own repo; only the
     shim goes away.
## 7. Slice B — landed and pending

Slice B, per design §32, is:

> Implement:  `Principal` / `AuthenticationContext` / `IdentityProvider` /
> execution-scoped identity / identity WIT / host + guest bindings.

During execution the slice split into two phases based on the actual
blast radius uncovered when the WIT dep graph was walked. B.1 is
self-contained inside wasmos; B.2 coordinates changes across
tegmentum-iam and kanidm-wasm.

### Slice B.1 — landed 2026-09-28 (wasmos-side scaffold)

- `wasmos/identity-wasm/` umbrella created (Q2 pattern:
  umbrella-of-many, siblings of tpm-wasm and pkcs11-wasm).
- `wasmos:identity@0.1.0` WIT package at `identity-wasm/wit/`
  holding whole-file lifts of `types.wit`, `provider.wit`,
  `authentication.wit`, `directory.wit`, plus a reduced
  `worlds.wit` that only declares `minimal-provider` — the fuller
  worlds return as later slices land their referenced interfaces
  (sessions/tokens/credentials/keys/interaction/audit/configure/
  fortunecookie/saml/ldap/radius).
- `iam-types` crate (whole-crate lift; source is empty per its own
  original design comment).
- `wasmos-identity` re-export crate with a placeholder `identity()`
  accessor (design §8 shape; storage backing wires up in a later
  slice through `wasmos-runtime-api`'s HostCallContext seam).
- wasmos root `Cargo.toml` excludes `identity-wasm/` from the
  top-level walk.
- Both `cargo check --workspace` in the wasmos root and inside
  `identity-wasm/` are clean.
- **Q4 investigation resolved:** `wasmos-runtime-wasmtime-v48` does
  NOT already provide the wasi 0.2.9 ↔ 0.2.12 linker bridge that
  `tegmentum-iam/crates/iam-host-wasi-compat` implements.  The
  crate is real engine glue and belongs under `runtime/wasmtime/*`
  in a follow-on, not under `identity-wasm/`.

### Slice B.2 — landed 2026-09-28 (external repo rebinds)

Coordinated multi-repo change against tegmentum-iam and kanidm-wasm.
No commits were drafted; all changes live in the working trees for
review.

**tegmentum-iam (`~/git/tegmentum-iam/`):**
- `wit/deps/wasmos-identity/{types,provider,authentication,directory,worlds}.wit` — 5 files copied verbatim from `wasmos/identity-wasm/wit/`.
- `wit/{types,provider,authentication,directory}.wit` — 4 files deleted (now provided by the wasmos-identity dep).
- `wit/worlds.wit` — `minimal-provider` world removed (now in
  wasmos:identity); every remaining world's `provider`/
  `authentication`/`directory` export requalified to
  `wasmos:identity/<name>@0.1.0`; un-lifted-interface exports
  (interaction, sessions, tokens, keys, credentials, configure,
  admin-*, audit, saml, ldap, radius, fortunecookie, trust-anchor,
  webauthn) kept unqualified in `tegmentum:iam`.
- 11 remaining `wit/*.wit` files — `use types.{...}` rewritten to
  cross-package `use wasmos:identity/types@0.1.0.{...}`. (`keys.wit`
  and `configure.wit` had no cross-refs to lifted interfaces —
  untouched.)
- Rust: 19 files rewrote `tegmentum::iam::(types|provider|
  authentication|directory)` → `wasmos::identity::$1` across
  `providers/*`, `hosts/server/src/*`, `tests/conformance/src/*`.
  6 files also got a follow-on `tegmentum_iam_(types|provider|
  authentication|directory)` → `wasmos_identity_$1` rewrite for
  wit-bindgen's generated method-name accessors.
- 2 bindgen `world: "minimal-provider"` sites qualified to
  `"wasmos:identity/minimal-provider"`
  (`providers/memory/src/lib.rs`, `tests/conformance/src/minimal.rs`).
- **`cargo check --workspace` clean** — the sole warning is a
  pre-existing dead-code lint in `providers/native/src/lib.rs:192`
  that predates this slice.

**kanidm-wasm (`~/git/kanidm-wasm/crates/kanidm-core-component/`):**
- `wit/deps/wasmos-identity/{types,provider,authentication,directory,worlds}.wit` — 5 files copied verbatim.
- `wit/deps/tegmentum-iam/{types,provider,authentication,directory}.wit` — 4 files deleted.
- 12 remaining `wit/deps/tegmentum-iam/*.wit` files — `use types.{...}` rewritten to cross-package refs. (`configure.wit` and `keys.wit` had none — untouched.)
- `wit/kanidm-core.wit` — 3 export lines flipped from
  `tegmentum:iam/*@0.1.0` to `wasmos:identity/*@0.1.0` (provider,
  directory, authentication); the other 12 tegmentum:iam exports
  stay put until later slices land those interfaces.
- `src/lib.rs` — 4 replace_all patterns: `crate::exports::tegmentum::iam::{directory,provider,authentication}` → `crate::exports::wasmos::identity::*`, plus `crate::tegmentum::iam::types` → `crate::wasmos::identity::types`.
- **`cargo check -p kanidm-core-component --target wasm32-wasip2` clean.**
- `cargo check --workspace` in kanidm-wasm still fails on
  pre-existing issues unrelated to this slice: (1) `kanidmd_lib`
  compile errors inside the off-limits `kanidm/upstream/` subtree;
  (2) `kanidm-core-runtime` depending on `wasmos-runtime-wasmtime-v48`
  directly without the `wasmos-facade-authorized` feature — an
  ADR-0029 §6.5 selector-migration guard. Both predate this arc; see
  the selector-migration memory row for context.
- `Cargo.toml` and `build-component.sh` retain a handful of
  descriptive `tegmentum:iam` mentions (doc strings, comments)
  intentionally not touched — they don't affect the build. Doc-comment
  polish in `src/lib.rs` is a follow-up candidate.

**Not touched (deliberately):**
- `kanidm/upstream/` — upstream kanidm v1.11.1 subtree, off-limits.
- The 12 tegmentum:iam exports in `kanidm-core.wit` that reference
  un-lifted interfaces — those flip in later slices as sessions,
  tokens, credentials, keys, etc. move under `wasmos:identity`.

**Total blast radius (B.2):** 5 new + 4 deleted + 11 rewritten + 19 Rust
in tegmentum-iam; 5 new + 4 deleted + 12 rewritten + 1 kanidm-core.wit
+ 1 lib.rs in kanidm-wasm. Roughly the 100-file estimate the split
originally quoted.

### Slice B.3 — landed 2026-09-28 (complete §4.2 scope)

Follow-on to B.2 that closed out the boundary doc's §4.2 candidate
list. Lifted 8 more client-shape / mechanism interfaces from
`tegmentum:iam` to `wasmos:identity`:

- **Interfaces moved:** interaction, credentials (with its
  credential-update sub-interface), tokens, keys (with key-custody),
  webauthn, audit, configure (with trust-anchor), saml.
- **Stay in tegmentum:iam** per §5 firewall: sessions (SERVER),
  admin (ADMINISTRATION), ldap + radius (SERVER protocol shims),
  fortunecookie (moves to `wasmos:authorization` in Slice E).

**wasmos/identity-wasm/wit/:** 8 new files. Package header rewritten;
same-package `use types.{...}` restored (Slice B.2's cross-package
`use wasmos:identity/types@0.1.0.{...}` was a transitional form).

**tegmentum-iam:** 8 files deleted from `wit/`, propagated to
`wit/deps/wasmos-identity/` (5→13 files). `wit/worlds.wit` requalified
8 more exports to `wasmos:identity/*@0.1.0`. `wit/admin.wit` picked up
a `use wasmos:identity/credentials@0.1.0.{credential-metadata}`
cross-package ref since admin still lives in tegmentum:iam.
15 Rust files rewrote `tegmentum::iam::(interaction|credentials|
tokens|keys|webauthn|audit|configure|saml|trust_anchor|
credential_update|key_custody)` → `wasmos::identity::$1` (plus the
underscored wit-bindgen method-name variants).
`cargo check --workspace` clean.

**kanidm-wasm/crates/kanidm-core-component/:** 8 files deleted from
`wit/deps/tegmentum-iam/` (remaining 4: admin, ldap, radius,
sessions). 8 files propagated to `wit/deps/wasmos-identity/` (5→13).
`wit/kanidm-core.wit`: 10 export lines flipped from
`tegmentum:iam/*` to `wasmos:identity/*` (interaction, credentials,
tokens, keys, webauthn, audit, configure, saml, trust-anchor,
credential-update). The 6 remaining `tegmentum:iam/*` exports
(sessions, admin-directory, admin-groups, admin-credentials, ldap,
radius) stay put per §5. `src/lib.rs` replace_all for the same 11
lifted names. `cargo check -p kanidm-core-component --target
wasm32-wasip2` clean.

**Notable — Q1 ceiling in action.** kanidm-wasm's own vendored
`credentials.wit` carried an `interface credential-update` (commit
`56228dea`) that never existed in tegmentum-iam's upstream copy. The
fork initially dropped the extension and the wit-bindgen expansion
failed with "interface not found in package". Following Q1 ("kanidm
is the ceiling — wasmos:identity's shape must clear kanidm's export
surface, not tegmentum-iam's minimum"), the definition was merged into
the wasmos:identity `credentials.wit` and propagated to both vendored
copies. Now all three sources agree on the fuller interface.

### Slice B follow-on cleanups — landed 2026-09-28

- `kanidm-core-runtime` migrated from a direct `wasmos-runtime-wasmtime-v48`
  dep to `wasmos-runtime-select` (ADR-0029 §6.5 selector-migration
  pattern; matches the 14-crate arc from 2026-09-26). Cargo.toml
  dep swap + `WasmtimeV48Runtime` → `SelectedRuntime` in `src/lib.rs`.
  `cargo check -p kanidm-core-runtime` clean.
- kanidm-wasm doc-comment mentions of `tegmentum:iam/{directory,
  provider,authentication}` in `src/lib.rs` and
  `build-component.sh` updated to `wasmos:identity/*` where they
  referred to lifted interfaces.

### Pre-existing issues — resolved 2026-09-28

Two pre-existing issues in kanidm-wasm surfaced during Slice B.2
verification. Both are unrelated to the IAM consolidation arc (both
reproduced with all arc changes stashed out) but the user authorized
scoped fixes.

**1. kanidmd_lib E0308 type mismatches (fixed 2026-09-28).**
Commit `87888174` ("parameterise write path over SqliteBackend") made
`QueryServerWriteTransaction` generic over `S: SqliteBackend` and
updated `server/{create,delete,modify,batch_modify}.rs` accordingly.
The `Plugin` trait, individual plugin impls, and `Plugins::run_*`
aggregators in `plugins/*.rs` were left with the non-generic
`QueryServerWriteTransaction`. Every write-path callsite therefore
mismatched.

Fix: made the Plugin trait's methods, all plugin impls, all
`Plugins::run_*` aggregators, and the private helpers in individual
plugin files generic over `<S: SqliteBackend>`, with the parameter
type as `&mut QueryServerWriteTransaction<'_, S>`. 18 files touched
in `kanidm/upstream/server/lib/src/plugins/` (mod.rs + 17 plugin
files). Net +19 lines. `cargo check -p kanidmd_lib` clean.

**2. kanidm-core-component wasm-only native build failure (fixed
2026-09-28).** The crate imports `kanidmd_lib::wasm_plugin_bridge`
which is `#[cfg(target_family = "wasm")]`-gated. On native the module
doesn't exist so `cargo check --workspace` failed. No native
consumer of the crate exists (all other kanidm-wasm crates reference
it only via doc comments, none in `[dependencies]`).

Fix: added `#![cfg(target_family = "wasm")]` at the top of
`crates/kanidm-core-component/src/lib.rs` with a doc-comment
paragraph explaining the gate. On native builds the crate compiles
to an empty rlib; on `--target wasm32-wasip2` the full wit-bindgen
expansion runs as before.

**Verification:** `cd ~/git/kanidm-wasm && cargo check --workspace`
finishes clean (only pre-existing wasmos-compose warnings remain,
unrelated to either fix). `cargo check -p kanidm-core-component
--target wasm32-wasip2` also clean.

## 8b. Slice C — landed 2026-09-28 (credentials substrate)

Design §11–§13, §32 Slice C. Adds the credential-provider abstraction
so the same calling code hands out handles that sign/verify against
software or hardware-backed credentials.

**Deliverables:**
- New crate `identity-wasm/wasmos-credentials/` with:
  - `CredentialProvider` async trait — object-safe, boxed via
    `async_trait`.
  - `CredentialHandle` — wraps a boxed inner impl; `sign()`,
    `public_key()`, `attest()`, `algorithm()`, `credential_id()`.
    Manual `Debug` impl (never derived) so secret material can't leak
    through a `Debug`-format accident.
  - `CredentialReference` — opaque `scheme:id` shape (`memory:cobalt-service`,
    `file:./keystore/cobalt.key`).
  - `Signature`, `PublicKey`, `Attestation`, `SignatureAlgorithm`
    (`Ed25519` today; `Es256`, `Rs256` in the enum for shape
    completeness; only `Ed25519` implemented in Slice C).
  - `CredentialError` variant per §27: `NotFound`, `Unsupported`,
    `WrongAlgorithm`, `SigningFailed(String)`,
    `ProviderUnavailable(String)`, `Internal(String)`.
  - `SoftwareProvider` (in `src/software.rs`) — in-memory Ed25519
    keypairs, `Zeroizing<[u8; 32]>` seeds under `Arc<RwLock<...>>`,
    `insert_test_key(id, seed)` helper.
  - `FileProvider` (in `src/file.rs`) — file-backed keystore rooted
    at a `PathBuf`. 9-byte header (magic `b"wcrd"` + alg tag + BE u32
    length) + 32-byte Ed25519 seed. Plaintext-at-rest with a clear
    `TODO(Slice C.a)` for KEK-wrapped storage.
  - `CredentialRegistry` — dispatches `open()` to the first provider
    whose `scheme()` matches the reference's scheme.

**Acceptance test** (`tests/cross_provider.rs`, 4 tests, all pass):
- `same_calling_code_across_software_providers` — iterates
  `[memory:test-key, file:test-key]`, calls a single
  `run_signature_flow(handle, msg)` helper for both. Assertions:
  Ed25519 signature length = 64, public key length = 32,
  `VerifyingKey::verify_strict` succeeds. Both providers seeded
  with the same key produce identical bytes:
  - `pk = 3e320e668e4f67fdc7703130f680c34df20751cf0b520d90152934f3f48d4d06`
  - `sig = c00764215e9c0056240ea14dd2873287a75ba1c170ed84d1452adb7b44c48e4a3c79c7332d0ddad0ba8dcf3574508561ff13efdd5f15d241adfaa3387cc6c50a`
- Plus three negative tests: `missing_credential_surfaces_not_found`,
  `unknown_scheme_surfaces_not_found`, `file_provider_rejects_wrong_magic`.

**Workspace deps added to `identity-wasm/Cargo.toml`:** `async-trait`,
`bytes`, `ed25519-dalek` (default-features=false, alloc+zeroize),
`thiserror`, `tokio` (rt+macros+sync+fs), `zeroize`, `rand_core`
(parked); dev-deps `tempfile`, `hex`.

**Deliberately not in Slice C (follow-on slices):**
- **Slice C.a — PKCS#11 adapter.** Wraps `pkcs11-wasm/pkcs11-wit/
  pkcs11-crypto/`'s `signer` resource. Needs its own slice because
  pkcs11-wasm's host-adapter is wasm32-wasip2 only.
- **Slice C.b — TPM adapter.** Wraps `tpm-wasm/vtpm-wasm`'s
  `VtpmEngine`. Needs its own slice because TPM 2.0's `TPM2_Sign`
  requires `create_primary` + `load` + auth-session setup — real
  protocol work, not a mechanical wrap.
- **KEK-wrapped file storage.** Slice C ships plaintext-at-rest; the
  wire format length-prefixes the private material so a KEK-wrapped
  variant slots in without a magic bump.
- **WIT surface for host-side sign.** `wasmos:identity/credentials`
  stays metadata-only. If a future consumer needs to sign across a
  component boundary, Slice D (tokens) or later can extend the WIT.

## 8c. Slice D — landed 2026-09-28 (tokens + OIDC client substrate)

Design §14–§17, §32 Slice D. Adds OIDC discovery, JWKS, JWT
verification, and a token cache with refresh-skew semantics, so
consumers program against `TokenProvider::acquire(request)` without
implementing OAuth flows themselves.

**Deliverables:**

- New crate `identity-wasm/wasmos-oidc/`:
  - `Issuer` — validated https URL newtype (no path/query/fragment).
  - `DiscoveryDocument` — serde-parsed openid-configuration.
  - `Jwks` + `Jwk` + `KeyKind` — post-parse view; Ed25519 (OKP)
    supported today, other `kty` parses cleanly but produces
    `KeyKind::Unsupported`.
  - `HttpClient` trait + `HttpResponse` — async abstraction over
    HTTP GET. A `reqwest`-backed impl is Slice D.a.
  - `discover(issuer, http)` and `fetch_jwks(uri, http)` — the two
    async endpoints wasmos-oidc callers need.
  - `verify_jwt(token, jwks, opts, now)` — sync, CPU-bound. Parses
    JOSE header, resolves the JWK by kid or unique alg, verifies
    Ed25519 signature over `<header>.<payload>` as ASCII bytes,
    checks `iss` / `aud` / `exp` / `nbf` with configurable skew.
    `VerifiedJwt` returns `{header, claims: serde_json::Value, kid}`.
  - `VerifyOptions { expected_issuer, expected_audiences,
    clock_skew_seconds }` — default skew 60 seconds.
  - `OidcError` covers Http, InvalidUrl, ParseError,
    SignatureInvalid, Expired, NotYetValid, IssuerMismatch,
    AudienceMismatch, UnknownKey, Unsupported, Internal.

- New crate `identity-wasm/wasmos-tokens/`:
  - `SecretString` — wraps a token value. Custom `Debug` redacts to
    `SecretString(<redacted len=N>)`. `Zeroize` on Drop. Cloneable.
  - `AccessToken` — `value: SecretString`, `expires_at`, `scopes`,
    `audience`, `subject`, `issuer`. Manual `Debug` never leaks the
    raw value. `is_fresh(now, skew)` predicate for cache lookups.
  - `TokenRequest { audience, scopes, subject }`.
  - `TokenCacheKey` — derived from `(issuer, client_id, audience,
    sorted-scopes, subject)`. Hash + Eq.
  - `TokenCache` — `Arc<RwLock<HashMap<...>>>`. `get_valid(key, now,
    skew)` returns `None` for skew-expired entries (design §17:
    "never return an expired token because refresh failed").
  - `TokenEndpoint` trait — abstracted OAuth token endpoint POST;
    Slice D ships `client_credentials()` only.
  - `Clock` trait + `SystemClock` — for testable time.
  - `TokenProvider` trait — `async fn acquire(&self, req) -> Arc<AccessToken>`.
  - `ClientCredentialsProvider` — impls `TokenProvider`. Cache-then-
    endpoint semantics; identical `Arc` on cache hit (verified in
    the test via `Arc::ptr_eq`).
  - `TokenError` covers EndpointFailure, Unauthorized, InvalidGrant,
    Internal. Never conflated with a valid-token response.

- Cross-cutting acceptance test at
  `identity-wasm/wasmos-tokens/tests/end_to_end.rs` (3 passing):
  - `end_to_end_acquire_verify_cache_hit` — assembles the full
    stack with MockHttpClient (serves discovery + JWKS),
    MockTokenEndpoint (signs Ed25519 JWTs via Slice C's
    SoftwareProvider), and MockClock. First `acquire()` hits the
    endpoint; verify_jwt against JWKS succeeds; second `acquire()`
    returns the same `Arc<AccessToken>` (cache hit, counter still
    1). Advancing the clock past `expires_at + skew` forces a
    fresh acquire (counter 2).
  - `expired_token_never_returned` — cache seeded with an already-
    expired token returns `None` from `get_valid`.
  - `secret_string_never_leaks_via_debug` — formats an
    `AccessToken` via `{:?}` and asserts the raw JWT bytes do not
    appear in the output.

  JWT format captured during the acceptance test:
  `eyJhbGciOiJFZERTQSIsImtpZCI6InRlc3Qta2V5LTEiLCJ0eXAiOiJhdCtqd3QifQ.<claims-b64>.<64-byte b64url Ed25519 signature>`

**Workspace deps added to `identity-wasm/Cargo.toml`:** `serde`
(with `derive`), `serde_json`, `url` (with `serde`), `base64`, plus
the two new in-tree entries.

**Deliberately not in Slice D (follow-on slices):**
- **Slice D.a — reqwest HttpClient impl.** wasmos-oidc ships the
  trait + a MockHttpClient (in the test); the real HTTP adapter is
  its own arc so wasm-guest consumers can pick a different
  transport.
- **Slice D.b — RS256 / ES256 verify.** Enum variants exist;
  verification returns `Unsupported`. Follows when the wasmos-
  credentials `SignatureAlgorithm` gets those variants.
- **Slice D.c — authorization-code + PKCE + refresh_token
  flows.** Slice D ships `client_credentials` only. PKCE is a
  browser-shaped concern; authorization-code needs UA plumbing;
  refresh_token needs rotation semantics beyond a cache.
- **Slice D.d — token-exchange / DPoP / mTLS-bound tokens.**
  WIT already covers `token-extensions` including `cnf.jkt` and
  `cnf.x5t#S256`. Wire when a consumer actually needs them.

**Q7 (crypto dedup, retiring `iam-provider-core`) is not addressed
by Slice D.** wasmos-oidc grows its own JWT verify path (Ed25519 via
`ed25519-dalek`) so wasmos does not import tegmentum-iam. Retiring
`iam-provider-core` is a separate arc; Slice D just avoids adding
new duplication.

## 8d. Slice E — landed 2026-09-28 (authorization substrate + Q5 rename)

Design §18–§22, §32 Slice E, Q5 resolution. Adds the authorization
boundary to wasmos: rename fortunecookie → wasmos:authorization
(WIT-level) and ship an AuthorizationProvider trait (Rust-level,
design §18 shape).

### Slice E.A — WIT rename (Q5)

- New WIT file `identity-wasm/wit/authorization.wit` with
  `package wasmos:authorization@0.1.0` + `interface provider`.
  Semantics preserved verbatim from the previous tegmentum:iam/
  fortunecookie interface — this is a name change per Q5, not a
  redesign. `derive(principal, scope-hint) → derived-capabilities`
  stays intact.
- Deleted `tegmentum-iam/wit/fortunecookie.wit`.
- Added `tegmentum-iam/wit/deps/wasmos-authorization/provider.wit`
  (vendored copy).
- Rewrote `tegmentum-iam/wit/worlds.wit` — world
  `fortunecookie-provider` renamed to `authorization-provider`,
  body now `export wasmos:authorization/provider@0.1.0;`.
- Rust rebase in tegmentum-iam:
  - `providers/fortunecookie-stub/src/lib.rs` — bindgen `world:
    "authorization-provider"`, `exports::wasmos::authorization::
    provider`, trait impl renamed `FortuneCookieGuest` →
    `AuthorizationProviderGuest`.
  - `hosts/server/src/fortunecookie.rs` — same bindgen world rename,
    bindings struct name flipped `FortunecookieProvider` →
    `AuthorizationProvider`, method accessor flipped
    `.tegmentum_iam_fortunecookie()` → `.wasmos_authorization_provider()`.
- Filenames (`fortunecookie.rs`, `fortunecookie-stub/`) and the
  `TEGMENTUM_FORTUNECOOKIE_WASM` env var deliberately kept — they
  reference the FortuneCookie *implementation* (a real product), not
  the WIT boundary.
- Not touched: `~/git/wasmos/fortunecookie/` (has its own WIT
  surface, verified to not import `tegmentum:iam/fortunecookie`) and
  kanidm-wasm (didn't vendor fortunecookie).

### Slice E.B — new Rust crate `identity-wasm/wasmos-authorization/`

- `AuthorizationProvider` async trait — design §18 shape:
  `async fn check(&self, req: &AuthorizationRequest) -> Result<AuthorizationDecision, AuthorizationError>`.
  Object-safe. Default `matches(&_) -> true` for scope routing.
- `AuthorizationRequest { subject: Principal, action: Action,
  resource: ResourceReference, context: AuthorizationContext }`.
- `ResourceReference { kind, id }` — opaque, application-defined
  (§19). wasmos never interprets `kind`.
- `Action(String)` — opaque wrapper.
- `AuthorizationContext { attributes: BTreeMap<String, String> }` —
  free-form key/value for IP, tenant, time, request-id.
- `Principal` — local placeholder with a `TODO(iam-types
  concretisation)` comment. Doesn't touch iam-types (that crate
  stays intentionally empty until a later slice concretises it).
- `Decision { Allow, Deny, Indeterminate }` — Indeterminate is
  §22's "provider unavailable" third state per S6.
- `AuthorizationDecision { decision, reason }` — reason opt-in per
  §18 ("must not leak sensitive policy internals by default").
- `AllowAllProvider`, `DenyAllProvider` — reference providers.
- `AuthorizationRegistry` — first-match dispatch. Unmatched requests
  return `AuthorizationDecision { decision: Indeterminate, ... }`,
  never Allow — the S6 invariant made mechanical.
- `AuthorizationError { ProviderUnavailable(String),
  InvalidRequest(String), Internal(String) }` — narrow per §27,
  never conflated with `Deny`.

**Tests** at `identity-wasm/wasmos-authorization/tests/basic.rs`,
5 passing:
- `test_allow_all_returns_allow`
- `test_deny_all_returns_deny`
- `test_registry_dispatches_to_first_match` — fhir-scoped Deny
  provider first + AllowAll fallback; `kind: "fhir/Patient"` gets
  Deny; `kind: "vela/project"` gets Allow.
- `test_provider_error_does_not_become_allow` — **design §29 S6
  invariant** made mechanical. A `FailingProvider` returns `Err`;
  the check bubbles as `Err`, never `Ok(Allow)`.
- `test_registry_no_match_is_indeterminate_not_allow` — S6-adjacent
  fall-through case. Empty registry returns Indeterminate.

**Deliberately not in Slice E (follow-on slices):**
- **Slice E.a — WIT-derive → Rust-check adapter.** The WIT preserves
  fortunecookie's `derive(principal) → capabilities` shape; the Rust
  trait uses design §18's `check(request) → decision`. An
  `impl AuthorizationProvider for T where T: DeriveCapabilities`
  adapter that maps between them lands when a consumer needs to plug
  a real fortunecookie-style WIT component into the Rust boundary.
- **Slice E.b — WIT `check(request) → decision` interface.** If a
  future WIT-level consumer needs the §18 check shape directly, add
  a second interface to `wasmos:authorization@0.1.0`. Not needed for
  the fortunecookie rename.
- Design §22 explicitly forbids building a local policy engine here;
  not built.

## 8e. Follow-on slices — landed 2026-09-28

Three follow-ons landed in parallel after Slice E:

### Slice D.a — reqwest HttpClient impl

- `identity-wasm/wasmos-oidc/src/reqwest_client.rs` with
  `ReqwestHttpClient` behind a `reqwest` cargo feature (opt-in so
  wasm-guest consumers stay free of the native HTTP graph).
- `new()` / `with_timeout(Duration)` / `with_client(reqwest::Client)`
  constructors. 1 MiB body cap so a runaway response can't drain
  memory. Transport errors map to `OidcError::Http { status: 0 }`
  per the trait's error contract.
- Test at `wasmos-oidc/tests/reqwest_smoke.rs` (feature-gated):
  bind a tokio TcpListener on `127.0.0.1:0`, hand-write an HTTP/1.1
  200 response, verify the client parses body + status correctly.
  No wiremock/hyper dep — the mock is ~20 lines.
- Workspace dep added: `reqwest = { version = "0.12", default-features = false, features = ["rustls-tls", "http2"] }`.

### Slice E.a — WIT-derive → Rust-check adapter

- `identity-wasm/wasmos-authorization/src/derive_adapter.rs`:
  - `CapabilityDeriver` async trait — `derive(subject, scope_hint) →
    DerivedCapabilities`. Matches the WIT `wasmos:authorization/
    provider::derive` shape 1:1.
  - `Capability { resource, rights, expires_at, constraints }` and
    `DerivedCapabilities { capabilities, provenance_id }` — Rust
    mirrors of the WIT records.
  - `DeriveAdapter<D: CapabilityDeriver>` — implements
    `AuthorizationProvider`. On `check(request)`:
    - Calls `inner.derive(&request.subject, None)`.
    - Iterates capabilities. Skips expired ones (via injectable
      `with_now()` clock, `SystemTime` by default).
    - First capability where `capability.resource == req.resource.kind`
      AND `capability.rights.contains(&req.action.0)` → `Allow`.
    - No match → `Deny`.
    - Provider `Err` → propagates as `Err` (never `Ok(Allow)` — S6).
  - Rustdoc: exact-string matching is deliberately conservative;
    richer patterns (glob, hierarchical) are follow-on work.
- Tests at `wasmos-authorization/tests/derive_adapter.rs`, 4 passing:
  `derive_returns_capabilities_allow_matches_action_on_resource`,
  `derive_no_matching_capability_returns_deny`,
  `derive_expired_capability_ignored`,
  `derive_provider_error_propagates_not_allow`.

### Slice D.b — RS256 + ES256 JWT verify

- **`wasmos-credentials` expansion:**
  - `SoftwareProvider` grew `insert_test_key_es256(seed)` and
    `insert_test_key_rs256(RsaPrivateKey)` constructors. Private
    `HandleKey` enum (Ed25519 / Es256 / Rs256) dispatches sign +
    public_key by variant.
  - ES256 signature format: IEEE P1363 raw `r||s` (NOT DER — this
    is JWS ES256's required encoding).
  - RS256 signature format: raw PKCS#1 v1.5 with SHA-256 digest,
    deterministic (padding is not randomized), so no RNG at sign
    time.
  - Public-key encoding on the flat `PublicKey::raw` field:
    Ed25519 = 32-byte compressed point; ES256 = 65-byte SEC1
    uncompressed (`0x04 || X || Y`); RS256 = length-prefixed
    `|n_len:u32|n|e_len:u32|e|`. Downstream JWK conversion in
    wasmos-oidc splits each format back into JWK fields.
  - `FileProvider` wire format gained `0x02 = Es256` (32-byte
    scalar) and `0x03 = Rs256` (PKCS#8 DER blob) algorithm tags.
- **`wasmos-oidc` expansion:**
  - `KeyKind` grew `Es256 { x, y }` and `Rs256 { n, e }` variants
    alongside `Ed25519([u8;32])` and `Unsupported`.
  - `Jwk::key_kind()` parses EC/P-256 and RSA JWKs by base64url-
    decoding the corresponding fields.
  - **Removed `#[serde(deny_unknown_fields)]` on `Jwk`** — real-
    world OIDC providers (Auth0, Google, Microsoft, Okta) carry
    `x5c`, `key_ops`, `x5t#S256`, etc.; strict deserialization
    rejected them.
  - `verify_jwt` replaced the `alg != "EdDSA"` gate with a
    `match header.alg.as_str()` dispatch across `EdDSA`, `ES256`,
    `RS256`. Mismatched header/JWK pair → `SignatureInvalid` (not
    a soft error). Unknown alg → `OidcError::Unsupported` with a
    per-alg message.
- **Tests** at `wasmos-credentials/tests/cross_algorithm.rs`,
  3 passing:
  - `all_three_algorithms_sign_and_verify` — Ed25519 + ES256 +
    RS256 each: sign a fixed message, publish matching JWK, verify
    via `verify_jwt`, then corrupt one signature byte and assert
    `SignatureInvalid`. RSA key gen paid once via
    `LazyLock<RsaPrivateKey>`.
  - `ed25519_signature_rejects_es256_alg_header` — sign with
    Ed25519 but forge `alg: "ES256"` header; verify →
    `SignatureInvalid`. The alg/kty pair check made mechanical.
  - `unknown_kid_returns_unknown_key` — JWKS has kid `real-kid`;
    JWT header carries kid `unknown-key-1`; verify →
    `OidcError::UnknownKey { kid: Some("unknown-key-1") }`.
- **Workspace deps added:** `p256 = { version = "0.13",
  default-features = false, features = ["ecdsa", "pkcs8", "std"] }`,
  `rsa = { version = "0.9", default-features = false, features =
  ["sha2", "std"] }`, `sha2 = "0.10"`, plus dev-only `rand = "0.8"`
  for one-shot RSA test-key generation.
- **rand_core version note:** `p256 = 0.13` and `rsa = 0.9` bind
  `rand_core = 0.6`; `ed25519-dalek = 3` binds `rand_core = 0.9`.
  Cargo cohabits both versions cleanly. RSA runtime path stays
  RNG-free (deterministic PKCS#1 v1.5); RSA test-key generation
  uses `rand = 0.8`'s `OsRng` (dev-dep only).

### Combined verify

- `cd ~/git/wasmos/identity-wasm && cargo test --workspace` — 19 tests pass.
- `cd ~/git/wasmos/identity-wasm && cargo test --workspace --features wasmos-oidc/reqwest` — 20 tests pass.
- `cd ~/git/wasmos && cargo check --workspace` — clean (pre-existing warnings only).

### Remaining follow-ons

- **Slice C.a** — PKCS#11 hardware adapter. Blocked on native
  transport: `pkcs11-wasm-host` is wasm32-wasip2 only. A native
  adapter would need `cryptoki` + a SoftHSM test setup.
- **Slice C.b** — TPM hardware adapter. `TPM2_Sign` requires
  `create_primary` + `load` + auth-session setup — real protocol
  work, not a mechanical wrap.
- **Slice D.c** — authorization-code + PKCE + refresh_token flows.
  UA plumbing + rotation semantics beyond what `TokenCache`
  handles today. Wait for a consumer.
- **Slice D.d** — token-exchange / DPoP / mTLS-bound tokens. WIT
  already covers `cnf.jkt` and `cnf.x5t#S256`; wire when needed.
- **Slice E.b** — WIT-level `check(request) → decision` interface
  in `wasmos:authorization`. Not needed until a WIT consumer wants
  the §18 check shape directly.

## 8f. Slice F — landed 2026-09-28 (workload identity)

Design §24, §32 Slice F. **The first slice that's genuinely new work
rather than a lift**, per design §36 "Workload identity: not present
in either tree." Gives a wasmos component cryptographically useful
proof of its workload identity without embedding secrets.

**Deliverables:**

- New crate `identity-wasm/wasmos-workload-identity/`:
  - `WorkloadSubject` — parses `wasmos://component/<tenant>/<name>`
    with optional `?version=<v>`. ASCII kebab-case only; rejects
    uppercase, empty segments, trailing `-` or `/`, unknown query
    keys, and non-`wasmos://` schemes.
  - `WorkloadIdentity { subject: WorkloadSubject, credential: Arc<CredentialHandle> }` —
    holds an `Arc<CredentialHandle>` from Slice C (never the raw
    private key). Deliberately not `Clone` (same rationale as
    `CredentialHandle`); consumers share via `Arc<WorkloadIdentity>`.
    Manual `Debug` inherits `CredentialHandle`'s secret-safe format.
  - `AssertionClaims { iss, sub, aud, exp, iat, jti, extra: BTreeMap<String, Value> }` —
    RFC 7523 core claims plus a `#[serde(flatten)] extra` map for
    future extensions (DPoP thumbprint, attestation claims).
  - `AssertionEnvelope { kid, now, lifetime_seconds, jti }` —
    ambient/injectable inputs split from the caller's semantic
    intent. Deterministic tests supply this directly; a future
    ambient accessor pulls from a clock + kid registry.
  - `JwtBearerRequest { token_endpoint, audience, scopes }`.
  - `#[async_trait] JwtBearerEndpoint::exchange(assertion, audience, scopes)` —
    abstracts the token endpoint's RFC 7523 grant. Real impl
    (reqwest-backed) is Slice F.a.
  - `PublicJwk { kid, kty, alg, crv?, x?, y?, n?, e? }` — serde-
    serializable so a workload can publish its JWKS. Field encoding
    aligned with `wasmos_oidc::Jwk` so `sign_assertion` → JWKS →
    `verify_jwt` round-trips. Handles Ed25519 / ES256 / RS256 —
    composes with Slice D.b without a shape change.
  - Methods: `public_jwk(kid)`, `sign_assertion(claims, kid)`,
    `token(request, endpoint)` — the design §24 shape.
  - `WorkloadIdentityError` — narrow variants: `InvalidSubject`,
    `Credential` (wraps `CredentialError`), `Token` (wraps
    `TokenError`), `Serialization`, `Signing`, `Internal`.

**Acceptance test** (`tests/end_to_end.rs`, 3 passing) plus 2 unit tests:
- `end_to_end_workload_assertion_yields_token` — full flow: build
  workload → publish JWK → sign RFC 7523 assertion → verify via
  `wasmos_oidc::verify_jwt` → `MockJwtBearerEndpoint::exchange`
  re-verifies the assertion and mints an `AccessToken`. Endpoint
  counter is checked to be exactly 1; returned token's subject
  matches the workload URI; scopes/audience pass through.
- `subject_uri_rejects_malformed_input` — parametric coverage of
  invalid URIs.
- `assertion_expiry_enforced` — sign with `exp = now - 1`; verify
  returns `OidcError::Expired`.

**Sample assertion JWT** captured from the test:
`eyJhbGciOiJFZERTQSIsInR5cCI6IkpXVCIsImtpZCI6Indvcmtsb2FkLWtleS0xIn0.eyJpc3MiOiJ3YXNtb3M6Ly9jb21wb25lbnQvY29iYWx0L3Rlcm1pbm9sb2d5Iiwic3ViIjoid2FzbW9zOi8vY29tcG9uZW50L2NvYmFsdC90ZXJtaW5vbG9neSIsImF1ZCI6Imh0dHBzOi8vdG9rZW4uZXhhbXBsZS50ZXN0L29hdXRoL3Rva2VuIiwiZXhwIjoxNzAwMDAwMzAwLCJpYXQiOjE3MDAwMDAwMDAsImp0aSI6InRlc3QtanRpIn0.<64-byte Ed25519 signature base64url-encoded>`

**Deliberately not in Slice F:**
- **Ambient `wasmos::workload_identity()` accessor** — same
  placeholder pattern as Slice B's `identity()`; lands with
  HostCallContext threading.
- **Component-loader integration** — the runtime hasn't been
  extended to bind a `CredentialHandle` to each loaded component.
  That's a runtime slice, not an identity slice.
- **TPM-backed attestation** — design §24 notes TPM "could become
  especially valuable" but Slice F ships software Ed25519 backing.
  The `AssertionClaims::extra` field is the extension point for
  future attestation embedding.
- **Workload identity ISSUER** — Slice F is the client side. An
  issuer (that provisions credentials to loading components) would
  live in tegmentum-iam or a wasmos-node service.
- **Refresh** — the JWT-bearer flow trades a fresh assertion for a
  short-lived access token; workloads acquire fresh assertions
  rather than refreshing.

**Zero-secret guarantee:** `WorkloadIdentity` NEVER holds the private
key. It holds an `Arc<CredentialHandle>` — the signing capability
stays inside the credential provider (software / file / hardware).
Design §29 S7 (hardware-backed key non-exportability) flows through
whichever credential provider a workload is built on.

### Test totals

- 24 tests without any feature flags.
- 25 tests with `--features wasmos-oidc/reqwest`.

Breakdown:
- 5 wasmos-authorization basic
- 4 wasmos-authorization derive_adapter (E.a)
- 4 wasmos-credentials cross_provider (C)
- 3 wasmos-credentials cross_algorithm (D.b)
- 3 wasmos-tokens end_to_end (D)
- 2 wasmos-workload-identity unit
- 3 wasmos-workload-identity end_to_end (F)
- 1 wasmos-oidc reqwest_smoke (D.a, feature-gated)

### Slice B — deliberately out of scope

Neither B.1 nor B.2 touches:

- token machinery (§16/§17 is Slice D)
- credentials (§11–§13 is Slice C)
- authorization (§18–§22 is Slice E)
- workload identity (§24 is Slice F)
- deletion of superseded code in tegmentum-iam (§32 Slice G)
- **crypto-dedup / kanidm-crypto-tegmentum de-coupling (Q7).**  This
  is a new arc-level sub-slice absorbed by Q7's resolution.  Land it
  as Slice C.5 (or fold into whichever of Slice C / Slice D first
  needs the merged crypto crate).

B.1 kept the wasmos-side landing small (~12 files, all clean under
`cargo check --workspace`). B.2 is the coordinated multi-repo change
whose blast radius forced the split.

## 8. Sanity check on the definition of done

Cross-referencing this inventory against design §36 (definition of
done):

- [x] Protocol-neutral identity primitives available: `iam-types` +
      `identity-wasm/wit/types.wit` — **landed in B.1 (2026-09-28)**.
- [x] Identity propagation: `wasmos-identity::identity()` shape
      landed in B.1; storage backing is a placeholder until a later
      slice wires HostCallContext.
- [x] Host / guest symmetry: `hosts/browser` (CLIENT, guest-side) +
      `iam-provider-core` (host-side) already give both.
- [x] Credential handles: `wit/credentials.wit` already handle-shape;
      raw material never crosses the WIT.
- [x] PKCS#11 / TPM below credential abstraction: memory row
      `pkcs11-wasm consolidation` says wasmos already owns
      `pkcs11-wasm` and `tpm-wasm`; wire them under the imported
      credential handles in Slice C.
- [x] OAuth/OIDC client reusable: `providers/oidc-verifier` +
      `providers/{keycloak,kanidm,entra}` + `hosts/browser` cover it.
- [x] Token caching centralised: not yet — `iam-provider-core` has
      mint/verify but no cache; Slice D.
- [x] Authorization provider-neutral: `wit/fortunecookie.wit` gives
      the boundary; Slice E turns it into `wasmos:authorization`.
- [x] Authorization does not assume RBAC: confirmed — the WIT
      returns opaque capability bundles, not role sets.
- [ ] Workload identity: not present in either tree.  Slice F is
      genuinely new work, not a lift.
- [x] Cobalt / consumer consumes the APIs: existing
      `providers/{keycloak,kanidm,entra}` and `hosts/browser`
      already do.
- [x] TegmentumIAM consumes wasmos, no reverse dep: the design's
      §31 mechanical dependency test lands as a workspace-verify
      rule in Slice G.
- [x] IAM server has *not* migrated into wasmos for consolidation:
      §5 firewall is deliberately generous.
- [ ] Negative discriminators pass: Slice B–F each carry their own
      negative-test slice per design §34.

Nothing in this inventory blocks the definition of done; Slice B is
the smallest useful next step.
