# FC-0013 — Revocation Semantics

- **Status:** Draft
- **Version:** 0.2
- **Depends on:** FC-0002, FC-0003, FC-0006, FC-0007, FC-0008, FC-0014
- **Enables:** FC-0024 (reference wire encoding, distribution, CLI, and
  cache format for revocation artifacts).

## Abstract

This document specifies the **revocation semantics** for FortuneCookie:
the `revocation-set` schema, the trust and epoch model, the freshness
guarantees a verifier must enforce, how revocation propagates through
delegation, and how revocation interacts with signer rotation and
deterministic replay.

FC-0007 requires that a runtime "have a way" to receive revocations
without specifying what that way looks like. FC-0013 fills the
semantics gap so that any two conformant verifiers make the same
admission decision given the same trusted revocation state.

The reference implementation's chosen wire encoding for `.fcrev`
files, the URL schemes revocation sets are fetched over, the
`fc revocation` CLI subcommand surface, and the on-disk cache format
are documented separately in FC-0024. Two runtimes that reproduce
FC-0013's semantics interoperate at the WIT layer even if one uses
the FC-0024 envelope and the other picks a different encoding.

## Motivation

Revocation is a distributed-systems problem, not a cryptographic one.
Every runtime needs an authenticated, current answer to two questions:

1. "Has this cookie id been revoked?"
2. "Has this signer, or this specific signing key, been revoked?"

Existing revocation stories fragment badly across signatures (X.509
CRLs, OCSP), tokens (JWT denylists), and container supply chains
(Sigstore, Cosign). FortuneCookie reuses the format machinery it
already has — canonical CBOR + COSE_Sign + content-addressed
distribution — rather than inventing a fourth revocation surface.

## Design principles

- **Signed sets, not streams.** Revocations travel as authenticated
  documents; there is no long-lived streaming protocol at 0.1.
- **Mandatory expiry.** Every revocation set has an `expires` field.
  A verifier that only has expired revocation sets fails admission
  in configured "strict-revocation" mode; in "permissive-revocation"
  mode it operates on the last known state and logs a warning.
- **Monotonic epochs.** Revocation sets carry a monotonically
  increasing `epoch` per issuer so verifiers know which set is
  newest without needing to trust the transport ordering.
- **Additive semantics.** A revocation set adds entries; a
  hypothetical "un-revocation" is not permitted. Withdrawing a
  revocation requires issuing a new set that omits the entry and
  allowing the previous set to expire.
- **Content-addressed distribution.** Revocation sets ride the same
  distribution channels as components (FC-0008): OCI, CAS, HTTPS.
  The reference wire envelope that carries them is documented in
  FC-0024 § Envelope header.

## Revocation set schema

The revocation-set payload is defined in WIT at
[`wit/revocation/types.wit`](../wit/revocation/types.wit) (package
`fortunecookie:revocation@0.1.0`). Wire encoding is FC-0014.

The WIT package declares `revocation-set`, `revocation-scope`,
`revocation-entry` (variant with `cookie` / `signer` / `signer-key`
cases and their record payloads), `principal`, `signer-ref`, and
`interface-id`. Cookie ids and COSE `kid` bytes are `list<u8>` fields
annotated `/// @wire: bytes`, so under FC-0014 they encode as CBOR
byte strings rather than arrays. `option<T>` fields are omitted from
the CBOR map when None; every other field is mandatory.

The wire envelope format lives in FC-0024 § Envelope header.

### Field semantics

- **`issuer`** is the principal responsible for this revocation set.
  Runtimes trust revocation sets separately from cookies: the same
  `did:web` principal that issues cookies MAY or MAY NOT be trusted
  to revoke them, depending on the runtime's configuration.
- **`issued`, `expires`** bound the validity window. A verifier
  MUST reject a set whose `expires` is in the past (subject to
  configured skew).
- **`epoch`** is monotonically increasing per issuer. A revocation
  set with epoch ≤ the last locally-cached set from the same issuer
  is either a replay or a rollback attempt; the verifier SHALL
  ignore it and log a warning.
- **`scope`** narrows the set's authority. A revocation set with
  `scope.issuers = ["did:web:auth.example.com"]` cannot revoke a
  cookie issued by `did:web:other.example.com`, even if signed by a
  trusted revocation authority.
- **`revocations`** SHALL be non-empty. An empty revocation set
  wastes bytes and confuses verifiers about intent.

### Reason strings

The `reason` field is advisory. Runtimes SHALL NOT parse or
condition behaviour on it. Reasons SHOULD be short human-readable
strings (`"key compromised"`, `"cookie issued in error"`,
`"employee departure"`) suitable for audit logs and operator UIs.

## Distribution

Distribution URL schemes are enumerated in FC-0024 § Distribution.
The semantic requirement is only that revocation sets reach
verifiers via a channel whose authenticity ultimately derives from
the COSE_Sign signature on the set itself; the transport is not
trusted.

## Verifier lifecycle

A conforming runtime SHALL:

1. **On startup**, load the last known revocation set for each
   configured issuer from local cache.
2. **On configured intervals** (recommended default: 5 minutes),
   attempt to fetch a fresh revocation set for each issuer. Failure
   to fetch is not an admission-blocking event by itself — see
   § Freshness modes.
3. **On successful fetch**, validate the COSE_Sign signature against
   the trusted revocation-authority principals, verify `epoch >`
   locally-cached epoch, verify `expires >` current time, and merge
   the new entries into the local cache.
4. **During cookie verification**, check every cookie id in the
   delegation chain and every signer against the merged local
   revocation cache. A match aborts admission with
   `revocation-error` (a distinct error class per FC-0005 § Failure
   semantics).

Runtime step 4 is part of host admission (Stage 1 per FC-0006), not
Stage 2 executable trust. A revoked cookie's components are never
instantiated.

### Freshness modes

FC-0013 defines two operating modes:

- **Strict-revocation** (recommended for production): if the most
  recent locally-cached revocation set for any trusted issuer has
  `expires <` current time, host admission fails with
  `revocation-error` code `fc.revocation.stale`. This is the safest
  posture — a partitioned verifier refuses to make decisions with
  stale revocation data.
- **Permissive-revocation** (for offline or high-availability
  scenarios): the verifier continues to use the last known
  revocation state even when stale, but SHALL emit a warning-severity
  audit event `fc.revocation.stale-fallback` on every verification
  in this state.

The mode is a runtime configuration choice; artifacts SHALL NOT be
able to select it.

### First-run bootstrap

A verifier with no locally-cached revocation set has no way to know
whether an artifact under verification has been revoked. Runtimes
SHALL:

- In **strict** mode: fail host admission with `revocation-error`
  code `fc.revocation.bootstrap` until a fresh set is available.
- In **permissive** mode: proceed and log
  `fc.revocation.bootstrap-fallback`.

Operators SHOULD pre-populate the cache during deployment. The
`fc revocation` CLI subcommand surface is documented in FC-0024 §
CLI.

## Interaction with delegation

Delegation (FC-0007) makes revocation propagation richer: a revoked
ancestor invalidates every delegate that descends from it. The
runtime SHALL:

- For each cookie in the delegation chain, look up its cookie id in
  the revocation cache.
- Fail admission if any ancestor cookie id, the current cookie's id,
  or any of their signers is present.
- Fail admission if the delegate itself is revoked but the parent is
  not — the parent may retain independent utility.

This is a natural consequence of § Verifier lifecycle step 4 and does
not require additional revocation-set structure.

## Interaction with signature rotation

A signer that rotates keys (FC-0006 § Signer rotation) SHOULD publish
a `signer-key-revocation` for the retired `kid`. This ensures
verifiers using cached configurations retire the old key even if
they haven't refreshed the trust configuration itself.

A blanket `signer-revocation` retires *every* key for that signer —
useful when a signing principal is compromised or dissolved.
Runtimes SHALL treat this as terminal for the principal: no
subsequent unrevocation is possible.

## Multiple revocation authorities

A runtime MAY configure multiple trusted revocation authorities. In
that case:

- Each authority maintains its own epoch counter; they are not
  synchronised.
- A cookie SHALL be considered revoked if it appears in **any**
  trusted authority's current revocation set whose `scope` (if
  present) admits the cookie. This is a disjunction — one authority
  is enough.
- The runtime SHALL surface which authority revoked each cookie in
  audit output so operators can attribute revocations correctly.

## Storage of the revocation cache

Runtimes SHOULD persist the revocation cache to a location under
their configured `registry.cache_root` (FC-0012 § Configuration) so
verifiers survive restarts without a bootstrap fetch. Two runtimes
are free to use different on-disk layouts and still be
FortuneCookie-conformant, provided they honour the semantics in this
document. Reference cache-file format lives in FC-0024 Appendix A.

## Security considerations

- **Time skew** between the issuer's `issued`/`expires` and the
  verifier's clock is handled by the same skew tolerance as cookie
  timing (FC-0005 § Phase 2). Long-lived offline verifiers require
  particular care.
- **Cross-issuer masquerade** is prevented by the `scope.issuers`
  field: a revocation authority for issuer A cannot revoke a
  cookie issued by B, even if the runtime trusts the same
  principal for both roles, provided `scope.issuers` is populated.
  Runtimes SHALL enforce scope.

Transport-layer and cache-layer security considerations —
rollback protection for a local cache directory, denial-of-service
size limits on incoming revocation sets, and registry-compromise
posture — live in FC-0024 § Security considerations.

## Determinism

Revocation-cache freshness inherently introduces non-determinism
between two verifiers. Deterministic mode (FC-0012 § Deterministic
mode) SHALL:

- Freeze the revocation cache to a specific snapshot per
  verification.
- Fail admission if the frozen snapshot cannot cover every
  ancestor's issuer.

This makes replay of a historical decision reproducible without
querying live revocation state.

## Open questions

- **Revocation of revocation authorities.** How does a runtime
  retire a trusted revocation-authority principal? Currently pure
  configuration; a bootstrap-signed authority-revocation could
  automate it.

Transport-oriented open questions (sparse-Merkle non-inclusion
witnesses, transparency-log integration, push-based streaming
updates) live in FC-0024 § Open questions.

## References

- FC-0002 — Artifact Format.
- FC-0003 — Manifest Schema.
- FC-0006 — Signature and Evidence Model.
- FC-0007 — Delegation Semantics.
- FC-0008 — Component Distribution.
- FC-0014 — WIT → Canonical CBOR Mapping.
- FC-0024 — Revocation Transport and Cache (reference wire encoding,
  distribution, CLI, and cache-file format for this document's
  semantics).
- RFC 9052 — COSE.
- RFC 6960 — OCSP (historical reference).
- Sigstore Rekor — <https://docs.sigstore.dev/rekor/overview>.
