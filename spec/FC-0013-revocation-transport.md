# FC-0013 — Revocation Transport

- **Status:** Draft
- **Version:** 0.1
- **Depends on:** FC-0002, FC-0003, FC-0006, FC-0007, FC-0008, FC-0014
- **Enables:** —

## Abstract

This document specifies the **revocation transport** for FortuneCookie:
the signed artifact format that carries revocation information, the
distribution channels it travels over, the freshness semantics
verifiers enforce, and how revocation propagates through delegation
chains.

FC-0007 requires that a runtime "have a way" to receive revocations
without specifying what that way looks like. FC-0013 fills that gap
with a concrete protocol that runtimes can implement interoperably.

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

## Artifact format

Revocation sets use the same envelope conventions as `.fc` artifacts
(FC-0002) but with distinct magic and no component bag.

### File header

```
offset  0    1    2    3    4
bytes  0x00 'r' 'f' 'c' <envelope-version>
       └────── magic ──────┘└─── u8 ────┘
```

- Bytes 0..3 are the 4-byte magic `0x00 0x72 0x66 0x63` — `\0rfc`.
- Byte 4 is the envelope version; this document defines version `0x01`.
- Total header: 5 bytes.

### Envelope

Bytes 5..end are a canonical CBOR sequence of exactly one item:

- a `COSE_Sign_Tagged` structure whose payload is the canonical CBOR
  encoding of the revocation-set (see §Revocation set schema).

There is no component bag — revocations do not carry code.

### File extension and media type

- **Extension:** `.fcrev`
- **Media type:** `application/vnd.fortunecookie.rev+cbor` (to be
  registered).

### External AAD

Signatures over the revocation set SHALL use the 5-byte file header
as COSE `external_aad`, matching the FC-0002/FC-0006 convention.
For envelope version `0x01`:

```
external_aad = h'0072666301'
```

This binds each signature to both the file type (rev vs. artifact)
and the envelope version.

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

Revocation sets are content-addressed and travel over the same
channels as components (FC-0008):

- `oci://…@sha256:<digest>` — recommended for production.
- `cas://…` — internal distribution.
- `https://…` — testing and development.

Runtimes SHOULD support **revocation registries**: named endpoints
in configuration that return the current revocation set for a given
issuer. A registry endpoint responds with either:

- the canonical CBOR bytes of the current revocation set, or
- a manifest listing several revocation sets by digest (for verifier
  redundancy).

The registry protocol itself is intentionally underspecified: any
HTTPS-fetchable endpoint that returns bytes matching this schema
qualifies. A future RFC may standardise a discovery protocol
(`.well-known/fortunecookie-revocations`), but 0.1 relies on
configuration.

## Verifier lifecycle

A conforming runtime SHALL:

1. **On startup**, load the last known revocation set for each
   configured issuer from local cache.
2. **On configured intervals** (recommended default: 5 minutes),
   attempt to fetch a fresh revocation set for each issuer. Failure
   to fetch is not an admission-blocking event by itself — see
   §Freshness modes.
3. **On successful fetch**, validate the COSE_Sign signature against
   the trusted revocation-authority principals, verify `epoch >`
   locally-cached epoch, verify `expires >` current time, and merge
   the new entries into the local cache.
4. **During cookie verification**, check every cookie id in the
   delegation chain and every signer against the merged local
   revocation cache. A match aborts admission with
   `revocation-error` (a distinct error class per FC-0005 §Failure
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

Operators SHOULD pre-populate the cache during deployment. FC-0012's
CLI provides `fc revocation fetch` (see §CLI integration below).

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

This is a natural consequence of §Verifier lifecycle step 4 and does
not require additional revocation-set structure.

## Interaction with signature rotation

A signer that rotates keys (FC-0006 §Signer rotation) SHOULD publish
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

## CLI integration

FC-0012's `fc revoke` subcommand publishes revocation entries; FC-
0013 requires the CLI to also support **fetching** and
**inspecting** revocation sets:

- **`fc revocation fetch [--issuer <principal>]`** — pull the
  latest revocation set for one or all configured issuers and
  update the local cache.
- **`fc revocation list [--issuer <principal>]`** — dump the
  current revocation cache.
- **`fc revocation inspect <path>.fcrev`** — human-readable dump of
  a revocation-set file.

Publication tooling for issuers is provided by
`runtime/crates/fc-issuer`.

## Storage of the revocation cache

Runtimes SHOULD persist the revocation cache to a location under
their configured `registry.cache_root` (FC-0012 §Configuration),
alongside the component cache. Persistence lets verifiers survive
restarts without a bootstrap fetch.

Interoperability requires only that revocation sets round-trip
through the CBOR envelope above; two runtimes are free to use
different on-disk layouts. Runtimes that want a portable
byte-identical cache file (for backup, migration, or offline
warm-start) SHOULD use the format defined in the appendix below.
A recommended directory layout:

```
<cache_root>/revocations/
    <issuer-fingerprint>/current.fcrev
    <issuer-fingerprint>/history/<epoch>.fcrev   # optional retention
```

The `<issuer-fingerprint>` SHALL be the SHA-256 of the canonical
CBOR encoding of the issuer principal.

## Security considerations

- **Rollback protection** relies on trustworthy local storage. A
  tampered local cache can be reset to an older epoch, allowing
  revoked cookies to slip through. Runtimes SHOULD use OS-level
  integrity protections for the cache directory.
- **Denial of service** via oversized revocation sets is a risk.
  Runtimes SHALL enforce a maximum revocation-set size
  (recommended 32 MiB) and a maximum number of entries
  (recommended 100 000). Sets exceeding either limit SHALL be
  rejected.
- **Time skew** between the issuer's `issued`/`expires` and the
  verifier's clock is handled by the same skew tolerance as cookie
  timing (FC-0005 §Phase 2). Long-lived offline verifiers require
  particular care.
- **Registry compromise** cannot forge revocations because the
  revocation set is signed. It can, however, withhold new
  revocations. Strict-revocation mode partially mitigates this by
  refusing to operate on stale data; the residual risk is a
  motivated adversary who prevents any fresh fetch.
- **Cross-issuer masquerade** is prevented by the `scope.issuers`
  field: a revocation authority for issuer A cannot revoke a
  cookie issued by B, even if the runtime trusts the same
  principal for both roles, provided `scope.issuers` is populated.
  Runtimes SHALL enforce scope.

## Determinism

Revocation-cache freshness inherently introduces non-determinism
between two verifiers. Deterministic mode (FC-0012 §Deterministic
mode) SHALL:

- Freeze the revocation cache to a specific snapshot per
  verification.
- Fail admission if the frozen snapshot cannot cover every
  ancestor's issuer.

This makes replay of a historical decision reproducible without
querying live revocation state.

## Open questions

- **Sparse Merkle trees.** Should FC-0013 v2 use a sparse-Merkle
  encoding so a verifier can prove non-revocation of a specific
  cookie id with a compact witness, rather than downloading the
  full set? Attractive for large fleets; complex to implement.
- **Transparency log integration.** Should revocations be
  published to a Rekor-style append-only log with inclusion
  proofs? Would strengthen the "no silent rollback" property.
- **Revocation of revocation authorities.** How does a runtime
  retire a trusted revocation-authority principal? Currently pure
  configuration; a bootstrap-signed authority-revocation could
  automate it.
- **Streaming updates.** A push-based protocol would reduce the
  freshness window from ~5 minutes to seconds. Deferred until we
  understand the deployment patterns.

## Appendix: Cache-file format

The `RevocationCache` in-memory data structure from §Verifier lifecycle
serialises to a self-describing byte blob suitable for on-disk
storage. This appendix defines that blob format so an operator can
copy a cache file between hosts, or an out-of-band tool can inspect
one, without needing runtime-specific machinery.

The normative implementation is the `RevocationCache::write_to_bytes`
/ `RevocationCache::parse_from_bytes` pair in the
`runtime/crates/fc-revocation` Rust crate.

### File header

```
offset  0    1    2    3    4
bytes  0x00 'c' 'f' 'c' <cache-version>
       └────── magic ──────┘└─── u8 ────┘
```

- Bytes 0..3 are the 4-byte magic `h'0063 6663'` (i.e. `NUL c f c`).
  This is deliberately distinct from the `.fcrev` envelope magic
  (`h'0072 6663'`, `NUL r f c`) so a cache blob cannot be confused
  with an envelope by a magic-only sniff.
- Byte 4 is the cache-version byte. This document defines
  cache-version `0x01`. Values `!= 0x01` SHALL be rejected with an
  `unsupported-cache-version` diagnostic.
- Total header: 5 bytes.

### Envelope

Bytes 5..end are the canonical CBOR encoding of a two-entry map:

```cddl
revocation-cache = {
    "version": uint,           ; cache schema version, mirrors byte 4
    "sets":    [ * bytes ],    ; one entry per (issuer, epoch)
}
```

Each element of `sets` is a `bstr` wrapping the exact canonical CBOR
bytes of a `RevocationSet` payload (the same bytes that appear as the
COSE `payload` inside a `.fcrev` envelope, defined earlier in this
document). Wrapping each set as `bstr` rather than inlining its map
decouples the cache file format from any future schema evolution of
the revocation-set payload itself: a reader that understands the
cache envelope but not the newer payload can still enumerate,
partition, or re-emit the sets it holds.

Sets are emitted in bytewise-sorted order of their issuer
fingerprints — SHA-256 of the canonical CBOR encoding of the issuer
principal, matching §Storage of the revocation cache — so
byte-identical cache contents serialise to byte-identical blobs. A
reader SHOULD reproduce that order when re-emitting, so a
round-trip is bytewise-idempotent.

### Round-trip semantics

Parsing feeds every `RevocationSet` back through the same
`RevocationCache::insert` path as a live update. Two consequences
follow:

- The monotonic-epoch guard from §Verifier lifecycle applies to
  parsing exactly as it does to live merges. A blob that carries two
  sets for the same issuer where the second does not strictly beat
  the first on `epoch` is silently deduplicated. The canonical
  writer never emits that shape, so a well-formed blob does not
  trigger this branch; it is a defence against a hand-crafted blob.
- A parsed cache is `write_to_bytes → parse_from_bytes → write_to_bytes`
  bytewise-idempotent for any cache that was produced by a
  conforming writer.

### The cache is NOT signed

The cache file is a **private artefact of a single runtime**. It is
populated by verifying signed `.fcrev` envelopes upstream and storing
the (already-authenticated) payloads. The cache blob itself carries
no COSE signature — the file header is 5 bytes, and everything after
it is canonical CBOR of the map above, with no `COSE_Sign_Tagged`
wrapping.

This has an operational consequence that matters for how the file may
be shared:

- **Redistributing a cache file requires re-verifying every entry.**
  The recipient MUST NOT trust a cache file received out-of-band.
  Concretely, an FC-0013-conforming loader that ingests a cache from
  a non-local source SHALL re-fetch the underlying signed `.fcrev`
  envelopes from a trusted transport and verify them, then compare
  the derived payloads against the entries in the received cache. A
  loader that skips that step opens itself to a rollback attack via
  a stale-but-signed cache — the cache blob has no `epoch` at the
  envelope level, only in each individual set, and no
  transport-level authentication of "this is the newest cache from
  issuer X".

The recommended posture is: use the cache to warm-start a runtime
after a legitimate local restart; treat any non-local copy as a
distribution medium for the underlying `.fcrev` envelopes, not as an
authoritative artefact in its own right.

### Rejection matrix

A conforming parser SHALL reject:

- a blob shorter than 5 bytes (truncated header);
- a blob whose bytes 0..3 do not match the cache magic (including
  the case where the blob is actually a `.fcrev` envelope, which
  starts with `h'0072 6663'`);
- a blob whose byte 4 is not `0x01` (unsupported cache version);
- a blob whose bytes 5..end do not decode as a canonical CBOR map;
- a map that is missing the `"version"` or `"sets"` field, or whose
  `"version"` disagrees with byte 4, or whose `"sets"` is not an
  array of byte strings;
- a `bstr` inside `"sets"` that is not a well-formed
  `RevocationSet` payload per §Revocation set schema.

## References

- FC-0002 — Artifact Format.
- FC-0003 — Manifest Schema.
- FC-0006 — Signature and Evidence Model.
- FC-0007 — Delegation Semantics.
- FC-0008 — Component Distribution.
- FC-0014 — WIT → Canonical CBOR Mapping.
- Normative cache implementation:
  `runtime/crates/fc-revocation` (`RevocationCache::write_to_bytes`
  and `RevocationCache::parse_from_bytes`).
- RFC 9052 — COSE.
- RFC 6960 — OCSP (historical reference).
- Sigstore Rekor — <https://docs.sigstore.dev/rekor/overview>.
