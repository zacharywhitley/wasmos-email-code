# FC-0027 — JWT / OAuth Bridge

- **Status:** Reference
- **Version:** 0.1
- **Depends on:** FC-0002, FC-0006, FC-0007, FC-0009, FC-0025, FC-0026
- **Enables:** FC deployments that consume via existing JWT / OAuth
  infrastructure without adopting FC-native wire formats

## Change Log

- **0.1** (2026-07-25) — Initial. Specifies the two integration
  variants FC-0026 §Tier-1 committed this bridge to: **wrapping**
  (a JWT carries an FC envelope in a claim; the resource server
  extracts + runs fc-verify) and **projection** (a JWT signed by an
  fc-issuer carries claims populated from a verified FC envelope's
  effective grants). Reverse-flow (JWT → FC) is deliberately out of
  scope per FC-0026 §Governance rule #4; a future amendment MAY add
  it.

## Abstract

Every REST API on Earth speaks JWT. The wrapping variant lets an FC
envelope ride inside a JWT claim so a JWT-native resource server can
extract + verify FC semantics without rewriting its transport
layer. The projection variant lets an FC-issuer emit a JWT populated
from an FC envelope's verified grants so consumers that have no
bridge awareness at all still receive FC-derived authority in the
shape they already consume. Both are Reference status per
FC-0026 §Governance rule #1.

Both variants share three commitments:

1. **The FC envelope is the source of authority.** The JWT is
   transport (wrapping) or a lossy render (projection). A resource
   server that treats the JWT's own signature as sufficient without
   consulting the wrapped envelope has a shaped-but-empty guarantee.
2. **Projection is documented lossy.** Typed FC constraints don't
   fit `scope`; constraints and delegation-chain provenance are
   dropped in the FC → JWT direction. Consumers that need them use
   wrapping instead.
3. **Trust anchors are shared.** A deployment running both variants
   (or FC-0027 alongside FC-0028) uses one trust store; rotation is
   one operation, not per-bridge.

## Motivation

FC-0026 §Tier-1 named JWT the highest-priority bridge because
**reach**: no other authorization wire format is deployed at
comparable scale. A JWT-native resource server can be upgraded to
consume FC-derived authority in two operational shapes:

- **Wrapping (FC-under).** The resource server keeps its JWT parser
  + signature-verification path unchanged. FC semantics are added
  by extracting a single new claim (`fc-envelope`), decoding, and
  running fc-verify on the extracted bytes. Deployment cost:
  ~200 lines of glue in the resource server. No client-side change
  beyond issuing wrapped JWTs.
- **Projection (FC-projected).** The resource server can be
  completely FC-unaware. It reads standard OAuth `scope` claims;
  the JWT is signed by an fc-issuer that projected FC grants into
  scope strings. Deployment cost: **zero** at the resource server;
  the fc-issuer is where the projection happens. Constraint
  narrowing is lost in the projection, so the resource server is
  operating on a coarser signal than an FC-native consumer would
  be.

Both variants ship together in this RFC because the same reference
crate produces + consumes both, and the design decisions
(base64url encoding, claim naming, timing intersection) are shared.

## Specification

### Variant 1: Wrapping

An FC envelope is base64url-encoded and carried as the value of a
well-known JWT claim. The outer JWT MAY be signed (per the
deployment's usual JWT signing policy) but its signature is
protocol-level, not authority-level — the wrapped envelope is the
source of authority.

#### Claim shape

The JWT payload MUST include:

```json
{
  "fc-envelope": "<base64url-encoded FC envelope bytes>"
}
```

Additional JWT claims (`iss`, `sub`, `aud`, `iat`, `nbf`, `exp`,
`jti`, custom claims) MAY appear and are treated as protocol-level
context (routing hints, replay protection, audience selection) but
NOT as authority. The FC envelope's own manifest is the
authoritative expression of issuer, timing, and grants.

#### Encoding

The `fc-envelope` claim value is base64url (RFC 4648 §5) without
padding — matching JWS's own base64url convention (RFC 7515).
Padding characters (`=`) in the value are a `bad-encoding` error
regardless of whether a decoder would accept them. This keeps the
claim's canonical form byte-stable so operators can diff two JWTs
without normalisation.

#### Consumer contract

A wrapping-mode consumer MUST:

1. Parse the JWT per its usual JWT library. Signature verification
   of the outer JWT is optional at this layer — see §Trust boundary.
2. Extract the `fc-envelope` claim. Absent claim = "not an
   FC-wrapping JWT" — the consumer decides whether that's a hard
   reject or a fall-through to non-FC handling.
3. base64url-decode the claim value. Bad encoding is a hard reject.
4. Run `fc_verify::Verifier::verify` on the decoded bytes against
   the trust anchors + policy digests the deployment maintains. Any
   fc-verify error is a hard reject with the error surfaced.
5. Use the returned `Verification` (per FC-0025 § Verifier
   semantics — read `static_grants` if the consumer cannot execute
   authorize components) as the authorization decision.

A wrapping-mode consumer MUST NOT authorise a request on the JWT's
own claims alone when the `fc-envelope` claim is present. Doing so
treats the FC envelope as decorative — the wrapping guarantee is
"the envelope was verified", not "the envelope was carried."

#### Timing intersection

When both the outer JWT (`iat`, `nbf`, `exp`) and the inner FC
envelope (`issued`, `not_before`, `expires`) carry timing bounds,
the effective window is the intersection:

- effective `not-before` = max(JWT `nbf`, FC `not_before`)
- effective `expires` = min(JWT `exp`, FC `expires`)

The FC verifier already enforces its own bounds; consumers SHOULD
additionally enforce the JWT bounds so a JWT presented outside its
declared window is rejected before the FC verify path runs
(cheaper failure).

#### Audience semantics

JWT `aud` and FC audience selection carry independent meaning. FC
audience is implicit via trust-anchor selection (per FC-0007 §Trust
model summary) — a chain rooted at anchor X is only verifiable
against X. JWT `aud` names the intended recipient of the JWT itself.

When both are present:

- JWT `aud` is protocol-level routing / replay context.
- FC anchor selection is authority-level admissibility.

A consumer that receives a JWT with `aud` naming a different
service SHOULD reject the JWT before extracting the envelope
(defence-in-depth), but the FC-side check is what determines
authorization.

### Variant 2: Projection

An FC issuer that has verified an FC envelope emits a JWT whose
claims are populated from the verified `Verification`. The JWT is
signed by the fc-issuer's own key. Consumers of the JWT need no
FC awareness at all — they receive standard `scope` + custom claims
and authorise per their existing JWT policy.

Projection is documented lossy. Structured FC constraints do not
fit the `scope` grammar; per-cap expiry doesn't fit a single JWT
`exp`; provenance chains don't fit a JWT audience.

#### Standard-claim mapping

FC field → JWT standard claim:

| FC (`Verification` / `Manifest`)      | JWT claim | Notes |
|---------------------------------------|-----------|-------|
| `manifest.issuer` (canonical form)    | `iss`     | e.g. `"did:web:issuer.example"` |
| `manifest.issued`                     | `iat`     | POSIX seconds, direct copy |
| `manifest.not_before` (if present)    | `nbf`     | POSIX seconds |
| `manifest.expires` (if present)       | `exp`     | POSIX seconds |
| `cookie_id` (32-byte SHA-256, hex)    | `jti`     | Standard JWT id; the cookie's hex is unique by construction |
| Consumer-declared target              | `aud`     | Supplied by the projecting issuer; NOT derived from the FC manifest |
| The workload principal (if declared)  | `sub`     | Deployment-specific mapping; MAY be omitted |

#### `scope` derivation

`scope` is a space-separated list of interface identifiers per
FC-0025 § Manifest addition. Each entry is a canonical WIT
interface identity (`namespace:package/interface@version`) — the
same string `Manifest::static_grants` uses as its map key.

Example: an FC envelope declaring two static grants renders as:

```
scope: "wasi:filesystem/types@0.2.6 wasi:http/outgoing-handler@0.2.0"
```

Interfaces are sorted lexicographically before joining so the
scope string is deterministic.

An FC envelope without `static_grants` (per FC-0025) cannot be
projected to a JWT — the projecting issuer cannot determine the
grant set without executing authorize components, and the JWT
requires a `scope` value. This is a hard reject with a
`static-grants-required-for-projection` error.

#### Custom claims (namespace `fc.*`)

Beyond `scope`, projection SHOULD populate:

- `fc.grants` — a JSON array of `{interface, operations, resource?,
  expires_at?}` records, one per `Manifest::static_grants` entry.
  Constraints are dropped (see §Loss). Consumers that need
  structured operations survive on `fc.grants`; scope-only
  consumers ignore it.
- `fc.cookie-id` — the cookie id as a hex string (`sha256:<hex>`).
  Same value as `jti` in a different shape; both are surfaced
  because operators querying either shape find it.
- `fc.chain` — array of ancestor cookie ids as hex strings, root
  first. Empty for root cookies. Preserves delegation-chain
  attribution for audit consumers.
- `fc.trust-anchor` — canonical principal string of the root
  anchor the chain terminated at. Lets a consumer distinguish
  otherwise-identical grants issued under different deployments.

#### Loss

The following FC surface is NOT expressible in the JWT projection
and is dropped:

- **Typed constraints** — `Constraint::StringValue`,
  `ListStringValue`, `IntegerValue`, `BooleanValue`, `BytesValue`.
  A grant declared as `wasi:filesystem/types@0.2.6` with a
  `root=/allowed` constraint projects as `scope`
  `"wasi:filesystem/types@0.2.6"` — the path narrowing is invisible
  to the consumer. Deployments that need constraint enforcement
  MUST use wrapping instead of projection.
- **Per-grant expiry** — `StaticGrant::expires_at`. JWT has one
  `exp` claim for the whole token. Per-grant expiries collapse to
  the minimum across all grants. A JWT-only consumer sees
  everything expire at once.
- **Delegation-result narrowing hints** — `permitted-signers`,
  `permitted-scope-hints`, etc. Advisory metadata that doesn't
  survive projection.

These losses are properties of the projection direction, not the
FC substrate. Wrapping preserves them all.

#### Consumer contract

A projection-mode consumer authorises using its existing JWT
verifier. Nothing about the JWT signature-verification path
changes. The consumer:

1. Verifies the JWT signature against the projecting issuer's
   public key (per its existing JWT infrastructure).
2. Reads `scope` and any custom `fc.*` claims relevant to its
   authorization logic.
3. Enforces timing (`iat`, `nbf`, `exp`) per its usual policy.

The consumer needs no FC library, no fc-verify runtime, and no
awareness that the JWT was projected from an FC envelope. That is
the point of projection — it exists to give FC-derived authority
to consumers that cannot or will not adopt FC.

### Shared design decisions

#### Claim naming

- Wrapping claim: `fc-envelope` (kebab-case, `fc-` prefix). Not
  confusable with any IANA-registered JWT claim.
- Projection custom claims: `fc.grants`, `fc.cookie-id`,
  `fc.chain`, `fc.trust-anchor`. Dot notation matches common JWT
  private-claim conventions.

Deployments MAY register additional `fc.*` claims for their own
purposes. This RFC pins only the four above; local extensions do
not need FC governance approval.

#### JWT signing

- Wrapping: the JWT MAY be signed by any key the deployment
  chooses (typically an OAuth authorization server). The signature
  is protocol-level and does not affect FC authority.
- Projection: the JWT MUST be signed by the FC issuer that
  performed the underlying fc-verify. This is what lets a
  downstream JWT verifier trust the projected claims.

Signing algorithm follows JOSE conventions (RFC 7518). FC-0006
algorithm identifiers (`ed25519`, `p256`, `p384`, `rsa-2048/3072/4096`)
map to JOSE `alg` values (`EdDSA`, `ES256`, `ES384`, `PS256` for
the RSA variants) so an FC-issuer key can sign a JWT with its
existing keypair without derivation.

#### Trust boundary

Bridges are trust boundaries (FC-0026 § Security). Two
distinctions this bridge makes explicit:

- **JWT presence ≠ FC verification.** A resource server that reads
  the wrapping JWT and finds `fc-envelope` but does not decode +
  verify is not benefiting from FC's guarantees. The wrapping-mode
  consumer contract in §Variant 1 pins the verification obligation.
- **Projection signature is on the JWT, not the FC envelope.** A
  projected JWT's authority comes from the projecting fc-issuer's
  signature over the JWT — not from any residual FC signature. A
  consumer that trusts the projected JWT is trusting the fc-issuer
  to have correctly performed the underlying fc-verify.

### Reference crate: `fc-jwt-bridge`

A `runtime/crates/fc-jwt-bridge/` crate ships with the following
public surface (deferred implementation; the spec pins the shape):

```rust
pub fn wrap(
    envelope: &[u8],
    jwt_claims: JwtClaims,
    signer: &dyn JwtSigner,
) -> Result<String, WrapError>;

pub fn unwrap(jwt: &str) -> Result<Vec<u8>, UnwrapError>;

pub fn project(
    verification: &fc_verify::Verification,
    aud: Option<&str>,
    signer: &dyn JwtSigner,
) -> Result<String, ProjectError>;

pub fn verify_wrapped(
    jwt: &str,
    verifier: &fc_verify::Verifier,
) -> Result<fc_verify::Verification, VerifyWrappedError>;
```

Behaviour is normative; error types and internal signer trait
shapes are implementation choices. FC-0023 conformance suite grows
a set of wrap / unwrap / project fixtures under
[`spec/fixtures/jwt-bridge/`](fixtures/jwt-bridge/README.md) — six
directories covering wrap happy-path + roundtrip identity, project
happy-path + multi-interface (proving the sorted `scope` derivation),
and the two hard-reject error variants (`NonCanonicalBase64`,
`MissingEnvelope`).

The fixtures are content-addressed to the reference `fc-jwt-bridge`
crate. A second implementation claims conformance by producing
byte-identical output against the same inputs; the reference tree is
regenerated by `bash spec/fixtures/jwt-bridge/generate.sh` when the
crate deliberately emits different bytes (algorithm swap, JSON
key-order change, header shape shift). A conformance test at
`runtime/crates/fc-jwt-bridge/tests/conformance.rs` fails the crate
build if its output drifts from the checked-in fixtures — the two
always move together.

### Reverse-flow (out of scope)

Per FC-0026 §Governance rule #4, reverse-flow (JWT → FC) is opt-in
per bridge and gets its own specification when the trust-boundary
implications are worked through. This RFC does NOT specify:

- How a bridge would sign an FC envelope from JWT claims (bridge
  as issuer).
- How a bridge would present a JWT as "advisory" FC input.
- How chain-of-custody metadata would attach a source JWT to a
  derived FC envelope.

An amendment (FC-0027 v0.2) or a follow-up (FC-0027.1) adds
reverse-flow when a real deployment surfaces the requirement.

## Security considerations

**Wrap-vs-verify.** Named in FC-0026 §Security; concrete for this
bridge. A JWT with an `fc-envelope` claim that a resource server
reads but never decodes-and-verifies presents *no* FC guarantee.
The reference crate's `verify_wrapped` closes the gap by combining
extraction + verification into one call; operators SHOULD prefer
that entry point over hand-rolled extract-then-verify sequences.

**Projection signature scope.** A projected JWT signed by
fc-issuer key K conveys the authority K had over the underlying
FC envelope. If K is trusted to project one deployment's cookies,
K should NOT be trusted to project another deployment's cookies
without an explicit trust configuration on the consumer side.
JWT verifiers with a single `iss`-keyed trust store SHOULD scope
projection issuers narrowly (one issuer per deployment) to prevent
cross-deployment authority leak through a shared key.

**Projection loss = weaker guarantee.** A projection-mode consumer
authorises on scope alone. If the FC envelope carried a
`root=/allowed` narrowing, the consumer allows the whole
interface. Deployments MUST decide per interface whether the
lossy authorization is acceptable — for public-read APIs it often
is; for filesystem/database access it usually isn't. Bridge
adopters SHOULD document per-interface which variant is
appropriate for their consumer set.

**Claim collision.** The `fc-envelope` claim and `fc.*` custom
claims may collide with a deployment's existing private-claim
usage. Adopters MUST audit their existing JWT payloads before
enabling the bridge on a shared JWT infrastructure. FC does not
own the `fc.*` namespace generally — the four claims named in
§Custom claims are the only ones FC-0027 v0.1 pins.

**Base64url misencoding.** Non-canonical base64url (with padding,
with `+`/`/` characters instead of `-`/`_`, with whitespace) is a
hard reject regardless of whether a permissive decoder would
accept it. Accepting non-canonical forms would let an attacker
present two byte-different but semantically-identical JWTs and
bypass idempotency checks (e.g. replay-cache lookups on the JWT
string).

**Timing skew across layers.** Wrapping-mode consumers checking
both JWT and FC timing bounds have two independent clock skew
tolerances to configure. The reference crate takes both
tolerances as separate parameters (default: zero JWT skew, FC's
default for FC skew) so the composition is explicit rather than
guessed.

**Nested JWT depth.** Nothing in this RFC pins a maximum wrapping
depth (an FC envelope containing... no, envelopes don't nest;
but a JWT containing a JWT containing an fc-envelope could).
Consumers SHOULD cap JWT parsing depth (typical JWT libraries do)
to prevent stack-exhaustion attacks; FC's verification path is
depth-bounded by FC-0007 §Cycles and depth for delegation chains.

## Open questions

- **`fc.chain` completeness.** Should projection include full
  parent-manifest snapshots (with per-cookie signers, timing) or
  just the id list? Full snapshots blow up JWT size for deep
  chains; id list loses attribution. v0.1 pins id-only; deployments
  needing more use wrapping. Revisit if audit consumers ask.
- **`fc.grants` compression.** For envelopes with many static
  grants, the projected JSON claim can dominate JWT size. Should
  the bridge deflate-compress `fc.grants` before base64ing per
  RFC 7519's JWE conventions? Deferred; JWTs are short-lived and
  size is rarely load-bearing today.
- **Wrapping without outer JWT signature.** RFC 7515 permits
  unsigned JWS (`alg: none`) but most JWT libraries reject them.
  Should the bridge document a canonical unsigned-wrapper shape?
  Deferred until a deployment surfaces the need — the FC envelope
  is already signed, so an unsigned outer JWT is defensible.
- **`aud` matching in wrapping-mode.** Should the reference
  verifier enforce JWT `aud` against a configured expected value,
  or leave that to the caller? v0.1 leaves it to the caller (JWT
  `aud` is protocol-level, not authority); the reference API
  MIGHT grow a `verify_wrapped_for_aud` variant if the pattern
  proves common.
- **Interaction with FC-0028 (OPA).** Can a deployment run both
  bridges (JWT wrapping for public APIs, OPA composition for
  internal services)? Nothing in this RFC prohibits it; FC-0026
  §Governance rule about shared trust anchors means rotation is
  atomic. Worth an explicit interaction example once FC-0028
  lands.
- **Bidirectional round-trip.** Given a JWT projected from an FC
  envelope, can a consumer reconstruct enough FC context to make
  the same authorization decision an FC-native consumer would?
  Empirically no (projection is lossy). The bridge SHOULD ship a
  conformance test that documents the round-trip fidelity — how
  much of the FC decision is recoverable from the JWT alone —
  once the reference crate exists.

## References

- FC-0002 — Artifact Format (envelope framing carried inside the
  wrapping claim).
- FC-0006 — Signature and Evidence Model (algorithm identifiers,
  trust anchors).
- FC-0007 — Delegation Semantics (chain preservation in the
  `fc.chain` projected claim).
- FC-0009 — Capability Grant Model (grant shape rendered into
  `fc.grants`).
- FC-0025 — Static Grant Declarations (projection requires
  `static_grants` to be populated).
- FC-0026 — External-System Integration Bridges (the substrate
  positioning and governance this RFC inhabits).
- RFC 7515 — JSON Web Signature (JWS).
- RFC 7519 — JSON Web Token (JWT).
- RFC 4648 — Base16, Base32, Base64 encodings (base64url without
  padding).
- IANA JWT Claims Registry — the standard-claim names
  (`iss`, `sub`, `aud`, `iat`, `nbf`, `exp`, `jti`, `scope`)
  wrapping and projection populate.
