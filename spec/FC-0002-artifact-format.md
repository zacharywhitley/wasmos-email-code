# FC-0002 — Artifact Format (`.fc`)

- **Status:** Draft
- **Version:** 0.2
- **Depends on:** FC-0001
- **Enables:** FC-0003, FC-0006, FC-0008

## Change Log

- **0.2** — Open the CDDL `principal-kind` rule at
  `spec/FC-0002/schemas/fortunecookie-wire.cddl` from the closed
  four-alternative choice (`did:web` / `did:key` / `spiffe` /
  `opaque`) to `tstr`, matching the wave-20 `fc-manifest`
  open-scheme wire form per FC-0021 § Extension model. No
  envelope-layer contract change: the four default spellings
  remain normative in FC-0006 § Wire spelling of DID method case
  names, and the wave-18 CDDL smoke test's `did:web` fixture is
  still a valid `tstr`.
- **0.1** — Initial draft. Defined the FC-0002 five-byte header,
  the COSE_Sign_Tagged envelope layout, the component bag, and
  the canonical CBOR rules that bind them; shipped the
  machine-readable CDDL companion under
  `spec/FC-0002/schemas/fortunecookie-wire.cddl`.

## Abstract

This document specifies the physical layout of a FortuneCookie artifact. It
defines the file signature, the envelope container, how the manifest is
framed, how embedded components are packaged, and how signatures cover the
whole. It does **not** define the manifest schema (FC-0003), the WIT
interfaces (FC-0004), or the trust model (FC-0006).

## Motivation

An implementation-independent artifact needs a stable, canonical, binary
layout. The layout must:

- be deterministic — two implementations serializing the same logical
  content produce byte-identical output;
- support cryptographic signatures over the manifest;
- accommodate multiple embedded components without duplicating them in the
  signed payload;
- be extensible without invalidating older artifacts.

This RFC picks a concrete encoding (canonical CBOR + COSE_Sign) and freezes
the outer frame.

## File signature and version

A `.fc` file begins with a 5-byte header:

```
offset  0   1   2   3   4
bytes  0x00 'f' 'c' 0x01 <envelope-version>
       └── magic ──┘    └── u8 ──┘
```

- Bytes 0..3 are the **magic** `0x00 0x66 0x63 0x01`, chosen to fail
  `file(1)` string heuristics and to make raw text tools display an
  identifiable prefix.
- Byte 4 is the **envelope version**. This document defines version `0x01`.
  Later envelope versions may change the layout of everything after byte 4;
  they SHALL NOT change bytes 0..3.

A parser that does not recognise the envelope version SHALL reject the
artifact.

## Envelope

Bytes 5..end are the **envelope**, encoded as a canonical CBOR sequence
(RFC 8949 §4.2.1). Envelope version `0x01` defines the sequence as exactly
two CBOR data items, in order:

1. **Signed manifest** — a `COSE_Sign_Tagged` structure (RFC 9052 §4.1,
   CBOR tag `98`). The payload of this COSE structure is the canonical CBOR
   encoding of the manifest (FC-0003).
2. **Component bag** — a CBOR map from **component identity** (a byte
   string) to **component bytes** (a byte string).

Both items MUST be present. If no components are embedded, the component
bag SHALL be an empty map (`0xa0`).

```
┌────────────────────────────────────────────────────────────┐
│ magic                       (5 bytes, incl. version)       │
├────────────────────────────────────────────────────────────┤
│ CBOR item 1: COSE_Sign_Tagged                              │
│   payload = canonical CBOR manifest (FC-0003)              │
│   signatures = [ COSE_Signature, … ]                       │
├────────────────────────────────────────────────────────────┤
│ CBOR item 2: { <component-id>: <component-bytes>, … }      │
└────────────────────────────────────────────────────────────┘
```

There is no length prefix on the envelope. The file ends when the second
CBOR item ends.

### Canonical encoding

CBOR items in a `.fc` artifact SHALL be encoded per the deterministic
encoding rules of RFC 8949 §4.2.1, with these additional constraints:

- Integer encoding uses the shortest form that preserves the value.
- Map keys are sorted by the bytewise lexicographic order of their canonical
  CBOR encoding (§4.2.1, "length-first" is disallowed here).
- Definite-length encoding is required for every array, map, and string.
- Floating-point values are prohibited in the manifest (see FC-0003). A
  parser encountering one SHALL reject the artifact.

## Signed manifest

The first envelope item is a `COSE_Sign_Tagged` structure. Signatures cover
the manifest bytes, the protected header of each signer, and the envelope
header bytes carried as `external_aad`, per RFC 9052 §4.4.

Because the manifest cryptographically commits to every referenced component
by its content hash (FC-0003, "components" and "references" fields), a
verifier that trusts the manifest signature also transitively trusts the
component bytes. Component bytes therefore do not need to appear inside the
signed payload; they ride in the component bag and are validated by hash
comparison at load time.

### External AAD binds the envelope

Issuers and verifiers SHALL use the full 5-byte envelope header — the
4-byte magic plus the 1-byte envelope-version — as the COSE `external_aad`
when producing or checking every signature. This binds each signature to
the file-type magic and the envelope version, and prevents a well-signed
manifest from being re-served under a different envelope version or
re-labelled as a different file type.

For envelope version `0x01`, the `external_aad` is the constant 5-byte
sequence `0x00 0x66 0x63 0x01 0x01`. The apparent double `0x01`
reflects two independent fields — the final magic byte (a fixed brand
byte, invariant across envelope versions) and the envelope-version byte
itself. When envelope-version advances to `0x02`, the fifth byte
becomes `0x02` while the first four bytes remain unchanged.

Signature-table semantics (multi-signer, algorithms, signer identification,
in-guest evidence access, and the two-stage verification pipeline) are
specified in FC-0006.

## Component bag

The component bag is a CBOR map:

```
{
  h'<sha-256 digest>' : h'<component bytes>',
  h'<sha-256 digest>' : h'<component bytes>',
  …
}
```

- **Keys** are byte strings that SHALL match the component identity encoding
  defined in FC-0003 §Component-Identity. Version `0x01` requires SHA-256
  (32-byte digests).
- **Values** are byte strings containing the raw WebAssembly Component
  binary (WASM component model binary format).
- The map SHALL NOT contain duplicate keys.
- The map SHALL NOT contain keys that are not referenced by the manifest.
  Verifiers SHALL reject unreferenced components (they would otherwise
  provide a covert channel of unsigned data).
- The map MAY contain a subset of the manifest's declared embedded
  components if the runtime is expected to resolve the remainder from an
  external cache; however, when a manifest declares a component as
  `source: embedded`, its bytes SHALL be present in the bag.

## Referenced components

References — components resolved from an OCI registry, HTTPS URL, or CAS —
appear only in the manifest, never in the component bag. Their bytes are
fetched at load time and validated against the manifest's content hash.
See FC-0008 for resolution and caching semantics.

## Ordering and reproducibility

Given the same logical manifest and the same signer set:

- Canonical CBOR guarantees a byte-identical manifest payload.
- Canonical CBOR guarantees a byte-identical component-bag encoding for a
  given ordered set of `(id, bytes)` pairs. Because CBOR map key order is
  fixed by canonical encoding, the bag's byte layout depends only on the
  set of components, not on the order in which the issuer inserted them.
- The COSE `unprotected` header field SHALL NOT be used to carry data that
  affects verification. It MAY carry advisory hints (issuer display name,
  toolchain version) that do not influence acceptance.

This makes `.fc` artifacts reproducible from a manifest and a component
directory, enabling deterministic builds and content-addressable storage of
the artifact itself.

## Size limits

Version `0x01` sets these advisory limits. Runtimes MAY apply lower limits
in their configuration.

| Element                    | Recommended limit |
| -------------------------- | ----------------- |
| Envelope (whole file)      | 64 MiB            |
| Manifest payload           | 1 MiB             |
| Single embedded component  | 8 MiB             |
| Number of components       | 256               |
| Number of references       | 256               |
| Number of signers          | 16                |

Runtimes SHALL reject artifacts that exceed their configured limits before
performing signature verification.

## Parsing algorithm

A conforming parser SHALL:

1. Read and verify the 5-byte header. Reject unknown envelope versions.
2. Streamingly decode the CBOR sequence. Reject any encoding that violates
   canonical CBOR (see §Canonical encoding).
3. Reject if fewer or more than two top-level items are present.
4. Reject if item 1 is not a `COSE_Sign_Tagged`.
5. Reject if item 2 is not a map.
6. Extract the manifest payload from the COSE structure.
7. Continue to FC-0005 §Phase 1..2 for signature validation and to
   FC-0003 for manifest interpretation.

Rejection at steps 1–5 is deterministic — an artifact either has the right
frame or it does not. This is intentional: framing errors are not policy
errors and MUST NOT enter the authorization decision path.

## Machine-readable wire schema

A CDDL (Concise Data Definition Language, RFC 8610) artefact formalising
the canonical CBOR wire types defined by this RFC and its dependencies
(FC-0003 manifest, FC-0006 signatures, FC-0009 delegation-constraints,
FC-0014 WIT-to-CBOR mapping) ships under
[`spec/FC-0002/schemas/`](./FC-0002/schemas/):

- `fortunecookie-wire.cddl` — root CDDL file defining every top-level
  wire type (`envelope-body`, `signed-manifest`, `component-bag`,
  `manifest`, `principal`, `component-decl`, `delegation-record`,
  `metadata-value`, `constraint`, …). Each rule carries a comment
  referencing the FC section that governs it.
- `README.md` — how to validate the CDDL and consume it for envelope
  validation (using `cddl` Rust/Ruby, Python `cbor2 + zcbor`, and so
  on), plus a smoke fixture and layout notes.

The prose in FC-0002 / FC-0003 / FC-0006 / FC-0009 / FC-0014 is
authoritative; the CDDL is a machine-readable mirror. If they diverge,
the prose wins and the schema file is updated to match.

## Media type and file extension

- **File extension:** `.fc`
- **Media type:** `application/vnd.fortunecookie+cbor` (to be registered).

Runtimes that transport cookies over HTTP SHOULD send this media type and
SHOULD accept `application/octet-stream` as a fallback.

## Extension points

The following knobs are reserved for future envelope versions and MUST NOT
be used by version `0x01` producers:

- Additional top-level CBOR items after the component bag.
- Compression of the envelope. If needed, compression SHALL be introduced as
  envelope version `0x02` (or later) rather than as an optional flag.
- Multiple manifests in a single envelope (delegated ancestries, FC-0007).
  A dedicated envelope version will be defined if this is required rather
  than overloading version `0x01`.

## Security considerations

- The unsigned component bag is only safe because the manifest commits to
  each component by cryptographic hash. Verifiers MUST hash and compare
  every component before instantiation; a bag entry whose bytes do not
  match its declared identity is a hard failure (FC-0005 §Failure).
- Canonical CBOR eliminates encoding-ambiguity attacks (differently
  encoded values that hash differently but decode identically) between
  issuer and verifier.
- The 5-byte magic is not a security boundary. It is a parser hint.
- Rejecting artifacts that exceed size limits before signature
  verification prevents attackers from forcing costly cryptographic work
  with cheap network payloads.

## Open questions

- **Compression** — should envelope `0x02` mandate zstd-compression of the
  manifest, of the component bag, or of neither?
- **Multi-manifest envelopes** — delegated ancestries (FC-0007) may
  benefit from packaging the whole chain in one file; is that best done
  by a new envelope version or by out-of-band bundling?
- **Alternate hash algorithms** — SHA-256 is the sole identity algorithm
  in `0x01`. FC-0006 will handle cryptographic agility for signatures;
  identity-hash agility is deferred.

## References

- RFC 8949 — Concise Binary Object Representation (CBOR).
- RFC 9052 — CBOR Object Signing and Encryption (COSE).
- RFC 8610 — Concise Data Definition Language (CDDL).
- WebAssembly Component Model binary format —
  <https://github.com/WebAssembly/component-model>.
- [`spec/FC-0002/schemas/fortunecookie-wire.cddl`](./FC-0002/schemas/fortunecookie-wire.cddl)
  — machine-readable CDDL companion to this RFC and its dependencies
  (FC-0003, FC-0006, FC-0009, FC-0014). See
  [`spec/FC-0002/schemas/README.md`](./FC-0002/schemas/README.md) for
  how to validate and consume it.
