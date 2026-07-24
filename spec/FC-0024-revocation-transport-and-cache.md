# FC-0024 — Revocation Transport and Cache

- **Status:** Reference (see [spec/README.md § RFC status designations](README.md#reference))
- **Version:** 0.1
- **Depends on:** FC-0013 (Revocation Semantics — the normative behaviour this
  document supplies a wire and on-disk encoding for), FC-0002 (Artifact Format
  — the 5-byte header + COSE_Sign_Tagged envelope + `external_aad` conventions
  reused here), FC-0008 (Component Distribution — the URL schemes reused for
  revocation-set distribution), FC-0014 (WIT → Canonical CBOR Mapping).
- **Enables:** —

## Scope

This document is a **Reference** RFC. It describes the reference
implementation's chosen wire encoding, distribution surface, CLI
subcommands, and on-disk cache format for FortuneCookie revocation
artifacts:

- the 5-byte `.fcrev` envelope header (magic `0x00 'r' 'f' 'c'` + version
  byte) and the matching `external_aad` literal;
- the `.fcrev` file extension and `application/vnd.fortunecookie.rev+cbor`
  media type;
- the URL schemes (`oci://`, `cas://`, `https://`) revocation sets travel
  over, mirroring FC-0008;
- the `fc revocation fetch | list | inspect` CLI subcommand surface;
- the on-disk cache directory layout under
  `<cache_root>/revocations/<issuer-fingerprint>/current.fcrev`;
- the byte-identical cache-file format (magic `0x00 'c' 'f' 'c'` +
  version byte + canonical CBOR map) that lets operators copy a
  revocation cache between hosts.

The **normative** revocation surface — issuer trust model, monotonic
epoch guard, expiry semantics, freshness modes, first-run bootstrap,
interaction with delegation and signer rotation, determinism, and the
`revocation-set` WIT schema — lives in FC-0013. Every conformant
verifier reproduces those semantics regardless of the wire encoding it
picks. An alternative implementation that agrees with FC-0013 on the
semantics but ships a different envelope layout, distribution surface,
CLI, or cache format is FortuneCookie-conformant; it simply does not
interoperate with the reference-runtime cache and CLI documented here.

Conformance for the WIT-normative surface is measured through the
FC-0023 fixture corpus, not by byte-for-byte agreement with the
encoding described in this document.

## Abstract

FC-0013 defines what a revocation set means and how a verifier reacts
to one. It does not define the bytes of a `.fcrev` file, the URL
scheme it is fetched over, the CLI a human uses to fetch or inspect
one, or the on-disk format the reference runtime stores its cache in.
This document supplies all four for the reference implementation.

## Envelope header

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

### Envelope body

Bytes 5..end are a canonical CBOR sequence of exactly one item:

- a `COSE_Sign_Tagged` structure whose payload is the canonical CBOR
  encoding of the `revocation-set` WIT record (schema pinned by
  FC-0013 § Revocation set schema; wire encoding governed by FC-0014).

There is no component bag — revocations do not carry code.

### File extension and media type

- **Extension:** `.fcrev`
- **Media type:** `application/vnd.fortunecookie.rev+cbor` (to be
  registered).

### External AAD

Signatures over the revocation set SHALL use the 5-byte file header
as COSE `external_aad`, matching the FC-0002 / FC-0006 convention.
For envelope version `0x01`:

```
external_aad = h'0072666301'
```

This binds each signature to both the file type (rev vs. artifact)
and the envelope version.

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

## CLI

FC-0012's `fc revoke` subcommand publishes revocation entries; the
reference runtime's CLI additionally supports **fetching** and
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

## Cache directory layout

Runtimes SHOULD persist the revocation cache to a location under
their configured `registry.cache_root` (FC-0012 § Configuration),
alongside the component cache. Persistence lets verifiers survive
restarts without a bootstrap fetch (see FC-0013 § First-run
bootstrap).

Interoperability requires only that revocation sets round-trip
through the CBOR envelope above; two runtimes are free to use
different on-disk layouts. Runtimes that want a portable
byte-identical cache file (for backup, migration, or offline
warm-start) SHOULD use the format defined in Appendix A. A
recommended directory layout:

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
- **Registry compromise** cannot forge revocations because the
  revocation set is signed. It can, however, withhold new
  revocations. Strict-revocation mode (FC-0013 § Freshness modes)
  partially mitigates this by refusing to operate on stale data;
  the residual risk is a motivated adversary who prevents any
  fresh fetch.

Semantics-layer security considerations — time skew handling and
cross-issuer masquerade — live in FC-0013 § Security considerations.

## Open questions

- **Sparse Merkle trees.** Should a follow-up revision use a
  sparse-Merkle encoding so a verifier can prove non-revocation of a
  specific cookie id with a compact witness, rather than downloading
  the full set? Attractive for large fleets; complex to implement.
- **Transparency log integration.** Should revocations be
  published to a Rekor-style append-only log with inclusion
  proofs? Would strengthen the "no silent rollback" property.
- **Streaming updates.** A push-based protocol would reduce the
  freshness window from ~5 minutes to seconds. Deferred until we
  understand the deployment patterns.

## Appendix A: Cache-file format

The `RevocationCache` in-memory data structure from FC-0013 §
Verifier lifecycle serialises to a self-describing byte blob suitable
for on-disk storage. This appendix defines that blob format so an
operator can copy a cache file between hosts, or an out-of-band tool
can inspect one, without needing runtime-specific machinery.

The reference implementation is the `RevocationCache::write_to_bytes`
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
principal, matching § Cache directory layout — so byte-identical
cache contents serialise to byte-identical blobs. A reader SHOULD
reproduce that order when re-emitting, so a round-trip is
bytewise-idempotent.

### Round-trip semantics

Parsing feeds every `RevocationSet` back through the same
`RevocationCache::insert` path as a live update. Two consequences
follow:

- The monotonic-epoch guard from FC-0013 § Verifier lifecycle applies
  to parsing exactly as it does to live merges. A blob that carries
  two sets for the same issuer where the second does not strictly
  beat the first on `epoch` is silently deduplicated. The canonical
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
  `RevocationSet` payload per FC-0013 § Revocation set schema.

## References

- FC-0002 — Artifact Format (envelope and `external_aad` conventions).
- FC-0008 — Component Distribution (URL schemes reused here).
- FC-0013 — Revocation Semantics (the normative behaviour this
  document supplies a wire and on-disk encoding for).
- FC-0014 — WIT → Canonical CBOR Mapping.
- Reference cache implementation:
  `runtime/crates/fc-revocation` (`RevocationCache::write_to_bytes`
  and `RevocationCache::parse_from_bytes`).
- RFC 9052 — COSE.
