# FC-0014 — WIT → Canonical CBOR Mapping

- **Status:** Reference (see [spec/README.md § RFC status designations](README.md#reference))
- **Version:** 0.1
- **Depends on:** FC-0002, FC-0004
- **Enables:** FC-0003 (revision), FC-0009 (revision), FC-0013 (revision)

## Scope

This document is a **Reference** RFC. It pins the WIT-to-CBOR mapping
the reference runtime uses to encode every FortuneCookie-defined data
structure — manifests, capability grants, revocation sets, delegation
records, audit events — into the FC-0002 wire envelope. The normative
FortuneCookie surface is the WIT type system in FC-0004; this mapping
is one specific way to serialise it deterministically. An alternative
implementation MAY pick a different mapping — WIT-to-JSON, WIT-to-
Protobuf, or a different CBOR profile — as long as it round-trips
through the same WIT logical values the reference mapping does.

Two implementations that agree on the WIT logical values but disagree
on the byte encoding are still FortuneCookie-conformant, measured
through the WIT interface against the FC-0023 fixture corpus.

## Abstract

This document specifies a normative, deterministic mapping from the
WebAssembly Interface Type (WIT) type system to canonical CBOR bytes.
The mapping lets FortuneCookie use WIT as the sole schema language for
every FortuneCookie-defined data structure — manifests, capability
grants, revocation sets, delegation records, and audit events — while
keeping canonical CBOR (RFC 8949) as the on-disk and on-wire encoding
that COSE_Sign already binds and that every language on the planet has
a library for.

The mapping is one-to-one: for every logical value described by a WIT
type, the mapping produces exactly one byte string, and that byte
string decodes back to the same logical value in every conforming
implementation.

## Motivation

Prior FortuneCookie drafts split schema between two languages:

- WIT for anything a component might import or export.
- CDDL for anything that appears inside a signed artifact (manifest,
  grant description, revocation set).

The split had two costs:

1. **Redundancy.** FC-0009's `effective-grant` is described in WIT (the
   `fortunecookie:authorization/grants` interface) *and* in CDDL. Two
   sources of truth, two chances to drift.
2. **Schema-vs-transport confusion.** CDDL is a schema language and
   canonical CBOR is a wire encoding, but readers wrongly conflated
   them. When someone asked "what is the CBOR for?", the honest answer
   was "it's doing three jobs — envelope framing, signing framing, and
   redundant-with-WIT schema". Only the first two are essential.

FC-0014 resolves the third by declaring: **WIT is the schema language.
Canonical CBOR is the wire encoding. This mapping is the seam.**

## Design principles

- **Deterministic.** For a given WIT type and logical value, the
  mapping emits exactly one byte string. No ambiguity, no
  implementation-defined behaviour.
- **Round-trippable.** Every byte string emitted by the mapping decodes
  back to a logical value; every logical value decodes to the same
  bytes on re-encoding.
- **Cross-language identical.** A Rust implementation, a Go
  implementation, and a language that hasn't been invented yet produce
  identical bytes for identical values. The mapping is defined
  precisely enough to make this achievable without an interop test
  suite (though an interop test suite will still be shipped alongside
  the reference implementation).
- **Signature-friendly.** Signed payloads are exactly the bytes
  emitted by this mapping. FC-0002's `external_aad` is unchanged;
  FC-0006's COSE_Sign framing is unchanged. The signature covers
  bytes, and those bytes come from this mapping.
- **WIT-native.** The mapping targets WIT as it exists today
  (Component Model Preview 2). It does not require WIT extensions,
  new keywords, or annotations. Any WIT type expressible today can
  be mapped, subject to §Non-serializable types.
- **Human-inspectable.** Field keys are UTF-8 text (the WIT field
  name), not integers. Diff, `jq`, and `cbor2diag` all produce
  useful output. This is a deliberate departure from
  packet-optimising CBOR conventions.

## Scope

This RFC applies to every FortuneCookie-defined data structure that
travels through a signed envelope, a persistent store, or a
serialised audit stream. In particular:

- Manifests (FC-0003, revised).
- Grant descriptions (FC-0009, revised).
- Revocation sets (FC-0013, revised).
- Audit events (FC-0010 §Audit), when persisted to disk or CBOR
  transports.
- Any future FortuneCookie data type described in WIT.

Out of scope:

- The `.fc` envelope frame (FC-0002 §File signature and version).
  Envelope framing is 5 raw bytes of magic + version, then two
  top-level CBOR items — not a WIT-typed record.
- The COSE_Sign structure itself (FC-0006). COSE is RFC 9052; we
  reuse it, we don't redefine it.
- The Component Model canonical ABI. Canonical ABI targets in-process
  handoffs between component instances (linear-memory layouts,
  alignment, offsets) and is deliberately not a wire format. FC-0014
  targets on-disk and on-wire encoding.

## Reference to WIT

WIT is specified in the WebAssembly Component Model
(<https://component-model.bytecodealliance.org/design/wit.html>).
This RFC treats the following WIT types as its input vocabulary:

- Primitives: `bool`, `s8`, `u8`, `s16`, `u16`, `s32`, `u32`, `s64`,
  `u64`, `f32`, `f64`, `char`, `string`.
- Aggregates: `list<T>`, `tuple<T1, T2, ...>`, `option<T>`,
  `result<T, E>`, `result<_, E>`, `result<T>`, `result`.
- User-defined: `record`, `variant`, `enum`, `flags`.
- Handle types: `own<T>`, `borrow<T>`, `resource` — **not
  serializable** (see §Non-serializable types).
- Futures / streams: `future<T>`, `stream<T>` — **not serializable**.

## Primitive mapping

Every primitive maps to a single CBOR data item. Encoding uses the
shortest form permitted by RFC 8949 §4.2.1.

| WIT type | CBOR representation                                             |
| -------- | --------------------------------------------------------------- |
| `bool`   | Major type 7, value 20 (false) or 21 (true).                    |
| `s8`, `s16`, `s32`, `s64` | Signed integer, shortest form. Negatives use major type 1. |
| `u8`, `u16`, `u32`, `u64` | Unsigned integer, shortest form (major type 0).    |
| `f32`, `f64` | See §Float handling.                                       |
| `char`   | Major type 3 (text string), one Unicode scalar (1–4 bytes UTF-8). |
| `string` | Major type 3 (text string). Definite-length, UTF-8.             |

### Integer shortest form

RFC 8949 §4.2.1 already requires this, but it is worth stating: an
implementation emitting a `u64` value of `42` MUST emit it as
`0x18 0x2a` (single-byte unsigned integer 42), not `0x1a 0x00 0x00
0x00 0x2a` (four-byte width). Consumers that accept a longer form
have accepted non-canonical bytes and MUST report it as such per
§Canonical-form enforcement.

### Char encoding

`char` in WIT is a Unicode scalar (excluding surrogates). It maps to
a CBOR text string of length 1 in Unicode scalars, which is 1 to 4
UTF-8 bytes. Producers MUST NOT emit surrogate code points; consumers
MUST reject them.

### Float handling

FC-0002 already prohibits floats in the signed payload (FC-0002
§Canonical encoding). FC-0014 upholds that prohibition for every WIT
type used in a signed context (manifest, grant, revocation set,
delegation record, audit event). A WIT `f32` or `f64` appearing in
such a type is a specification error and MUST be rejected by the
mapping.

For non-signed contexts (future extensions, debugging tooling), `f32`
maps to CBOR half or single-precision float (major type 7, additional
25 or 26) and `f64` to double-precision (additional 27), with
shortest-form encoding per RFC 8949 §4.2.1. NaN is prohibited in
canonical form; ±0 is encoded as `f16 0x0000` (positive zero) only.
This rule exists for completeness; it is not exercised by any current
FortuneCookie schema.

## Aggregate mapping

### `list<T>`

- Encoded as a CBOR array (major type 4), definite length, of the
  mapped items.
- **Special case**: `list<u8>` MAY be encoded as a CBOR byte string
  (major type 2) when the value is opaque (digests, keys,
  signatures). Producers SHALL choose the byte-string encoding
  wherever the WIT source declares the field's semantic purpose is
  opaque bytes, and MUST use it consistently for that WIT type; the
  choice is a property of the schema, not of the value.

  In practice, FortuneCookie schemas mark opaque-bytes fields
  explicitly by naming them with the doc-comment convention
  `/// @wire: bytes` at the field's WIT declaration. See
  §Doc-comment conventions.

- The empty list is `0x80` (definite-length array of length 0), NOT
  omitted. See §Optional and empty distinction.

### `tuple<T1, T2, ...>`

- Encoded as a CBOR definite-length array of the tuple's arity.
- Elements appear in declaration order.

### `option<T>`

- Inside a record field: **omit** the field when None (see §Record
  field optionality). Present when Some, encoded as the mapping of
  `T`.
- Outside a record field (as a list element, tuple element, variant
  payload): Some encodes as the mapping of `T`; None encodes as CBOR
  `null` (major type 7, value 22).

Rationale: FortuneCookie's record schemas overwhelmingly use
`option<T>` in field position, where omission is the natural
canonical form. Standalone `option<T>` in a list is rare enough that
the small asymmetry is acceptable.

### `result<T, E>`

- Encoded as a CBOR map with exactly one entry:
  - `{"ok": encode(T)}` for the success case.
  - `{"err": encode(E)}` for the error case.
- `result<_, E>` (no success payload) encodes as `{"ok": null}` or
  `{"err": encode(E)}`; `result<T, _>` (no error payload) analogously.
- `result` (no payload on either side) encodes as `{"ok": null}` or
  `{"err": null}`.

## User-defined types

### `record`

- Encoded as a CBOR map (major type 5), definite length.
- Keys are CBOR text strings holding the WIT field name (verbatim,
  including `-` characters — WIT's kebab-case is preserved).
- Values are the mapping of each field's type.
- Field order in the on-the-wire map is determined by canonical CBOR
  key ordering (RFC 8949 §4.2.1: bytewise lexicographic comparison
  of the canonical encoding of each key). Since our keys are text
  strings of varying length, the effective ordering is:
  shorter-encoded keys first, then bytewise within equal-length.
- Optional fields (`option<T>`) with value None are omitted from the
  map (see §Record field optionality). All other fields MUST be
  present.

Example (illustrative, WIT → CBOR diag):

```wit
record component-decl {
    id:      list<u8>,
    name:    string,
    role:    component-role,
    imports: list<string>,
}
```

encodes as

```
{
  "id":      h'...32 bytes...',
  "imports": ["clock", "identity"],
  "name":    "gh-eng-team",
  "role":    "verify"
}
```

The keys appear in CBOR-canonical order (which happens to be
alphabetical here because the keys are short and equal-length).

### `variant`

- Encoded as a CBOR map with one or two entries.
- Unit case (no payload): `{"type": <case-name>}`.
- Non-unit case: `{"type": <case-name>, "value": encode(payload)}`.
- Case names use the WIT identifier verbatim (kebab-case retained).
- The discriminator field is exactly `"type"` and the payload field
  is exactly `"value"`. Neither is configurable.
- Map key ordering follows canonical CBOR rules — `"type"` sorts
  before `"value"` because it is shorter.

Example:

```wit
variant principal {
    did-web(string),
    did-key(string),
    spiffe(string),
    opaque(string),
}
```

A value `principal::did-web("auth.example.com")` encodes as:

```
{"type": "did:web", "value": "auth.example.com"}
```

**Note — DID method spelling exception.** The `principal` variant is
the one documented deviation from the "case names verbatim" rule
above. Its DID-method case names carry the W3C DID Method natural
form on the CBOR "type" field (`did:web`, `did:key`) rather than the
WIT kebab spelling (`did-web`, `did-key`). This is the wire form the
reference producer `fc-manifest` emits and the form the CDDL rule
`principal-kind` in `spec/FC-0002/schemas/fortunecookie-wire.cddl`
accepts. Producers of new WIT variants SHOULD NOT introduce
additional exceptions; the DID-method spelling is grandfathered in
because W3C DID Method identifiers are colon-shaped by definition
and the wire form pre-dates this RFC. FC-0006 §Signer identification
is the normative source for the four principal spellings.

See also: FC-0021 § Extension model. The DID method spelling is one
case of a more general open-scheme surface; FC-0021 § Extension model
is the extensibility contract for the `principal` type.

### `enum`

- Encoded as a CBOR text string holding the case name.
- Example: WIT `enum severity { info, warning, error }` and a value
  `severity::warning` → `"warning"`.

### `flags`

- Encoded as a CBOR array of text strings, holding the case names of
  set flags, in the order they are declared in the WIT source.
- The empty set is `[]` (empty CBOR array).
- Rationale: bitmask integers are more compact but obscure diffs.
  Flags are set-valued and low-cardinality; the text-array form is
  a better fit for authorization audit logs.

## Non-serializable types

The following WIT types **cannot** be serialised by this mapping:

- `resource` — a resource is a live handle owned by the runtime, not
  a value.
- `own<T>` and `borrow<T>` — resource-adjacent.
- `future<T>` and `stream<T>` — asynchronous.

A WIT type used in a signed context that contains any of these
(directly or transitively) is a specification error. The mapping
layer MUST refuse to encode such a value and MUST report the offending
type path.

## Canonical-form enforcement

Producers SHALL emit canonical form. Consumers SHOULD detect
non-canonical input and reject it or explicitly flag it — the FC-0002
requirements apply verbatim to every byte string produced by this
mapping.

Canonical form is defined as RFC 8949 §4.2.1 plus:

- Every map key that this mapping produces is a CBOR text string
  (major type 3). Byte-string, integer, or floating-point keys are
  never emitted and MUST be rejected on input.
- No CBOR tags are used unless a downstream RFC (e.g. FC-0006's
  COSE_Sign, tag 98) explicitly requires them.
- No indefinite-length arrays, maps, or strings.
- No `undefined` (major type 7, value 23).
- No CBOR `f16` / `f32` / `f64` values unless the schema explicitly
  permits floats (which no FortuneCookie schema does).

A parser that decodes a byte string of unknown provenance MAY use a
lenient mode that accepts non-canonical input for diagnostic
purposes; that mode SHALL NOT be the default for signed-payload
consumption. See fc-manifest's `parse` (lenient) vs. `parse_canonical`
(strict) split for the reference implementation.

## Doc-comment conventions

WIT does not have a first-class annotation system for wire-encoding
hints. This RFC uses doc comments on WIT fields to select between
encodings that are semantically identical but wire-distinct.

- `/// @wire: bytes` on a `list<u8>` field selects the byte-string
  encoding (major type 2) instead of the array encoding (major type
  4). Consumers infer the intended encoding from the WIT source,
  which is the authoritative schema.

- `/// @wire: hex-text` on a `list<u8>` field emits a lower-case hex
  text string. Reserved for human-facing types (e.g. audit-event
  cookie ids on JSON sinks). Not used by any signed FortuneCookie
  type.

Doc-comment annotations are part of the schema. A change to a
`@wire:` annotation is a schema break and requires an RFC amendment.

## Signature binding

FC-0002's `external_aad` (envelope header) is unchanged: signatures
cover the 5-byte envelope header plus the canonical CBOR payload.
The canonical CBOR payload is defined by this mapping — that is the
only substantive change to the signature model.

Because this mapping is deterministic, `Manifest::parse_canonical`
(fc-manifest) can compare a producer's canonical bytes against a
receiver's re-encoding and detect any discrepancy. The signed-bytes
lifecycle is:

1. Producer builds the logical WIT value.
2. Producer encodes via this mapping → canonical bytes.
3. Producer signs canonical bytes with COSE_Sign, `external_aad` =
   envelope header.
4. Verifier receives envelope bytes.
5. Verifier extracts the COSE payload (the canonical bytes).
6. Verifier verifies the COSE signature over those exact bytes.
7. Verifier decodes via this mapping.
8. Verifier RE-ENCODES via this mapping and asserts byte-equality
   against the payload — catches non-canonical inputs from a lazy
   relayer.

Step 8 is the `parse_canonical` behaviour and is required in any
context where signature-time bytes matter (i.e., every signed
context).

## WIT schema versioning

Every FortuneCookie WIT package is versioned (FC-0004 §Versioning,
FC-0011 §WASI version pins). Signed structures name their schema
version implicitly via the outer RFC: FC-0003 pins the manifest
schema, FC-0009 pins the grant vocabulary, and so on. This mapping is
neutral to WIT version bumps in the sense that a bump in the
underlying WIT drives a bump in the signed schema's own version
field.

Adding a new required field to a WIT record is a breaking change
under this mapping: existing signed artifacts do not carry the field,
so verifiers built against the new schema would reject them.
Producers of a new schema version SHALL bump their outer RFC's
version field, and verifiers negotiate on that.

Adding an optional field (`option<T>`) is a **minor** change: existing
signed artifacts omit the field (per §Record field optionality),
which decodes as None under the new schema.

Adding a variant case is a **breaking** change for verifiers that
must reject unknown case names.

Adding an enum case is a **breaking** change for the same reason.

Reordering fields is a no-op — the canonical CBOR key ordering makes
declaration order semantically irrelevant on the wire.

## Interaction with other RFCs

- **FC-0002 (Artifact Format).** No change. The envelope layout is
  raw bytes plus two CBOR items; the second item's schema (component
  bag) is a `map<list<u8>, list<u8>>` under this mapping, encoded as
  a byte-string-keyed CBOR map. FC-0002's normative canonical rules
  remain; FC-0014 layers on top.

- **FC-0003 (Manifest Schema).** REVISION REQUIRED. The CDDL sections
  are replaced with a WIT interface reference (`fortunecookie:
  manifest@1.0.0`) and a note that the wire encoding is this
  mapping. The manifest examples are re-rendered from the WIT source.

- **FC-0004 (Standard WIT Interfaces).** Already WIT-native. FC-0014
  clarifies that where FC-0004's types cross a serialisation
  boundary (audit persistence, evidence transport), the wire
  encoding is this mapping.

- **FC-0006 (Signature and Evidence Model).** No change. COSE_Sign
  wraps whatever bytes come out of this mapping.

- **FC-0009 (Capability Grant Model).** REVISION REQUIRED. The
  `grant` CDDL section becomes a WIT record with the same fields;
  wire encoding is this mapping. The
  `fortunecookie:authorization/grants` WIT interface (already
  defined) is the authoritative schema.

- **FC-0010 (Runtime Capability Broker) §Audit.** REVISION SUGGESTED.
  Audit events cross serialisation boundaries when persisted (to
  disk, to a secure-log store, to a Merkle-chained audit ledger).
  Their WIT source of truth already exists; the wire encoding is
  this mapping.

- **FC-0013 (Revocation Transport).** REVISION REQUIRED. The
  CDDL for `revocation-set`, `revocation-entry`, `revocation-scope`
  moves into a WIT interface (`fortunecookie:revocation@0.1.0`) and
  the payload wire encoding is this mapping. The envelope framing
  (magic `\0rfc` + version + tagged COSE_Sign) is unchanged.

- **Reference implementation.** `fc-manifest` and `fc-revocation`
  gain wit-bindgen-generated types as their schema source of truth,
  keeping their canonical CBOR emitter as the wire adapter. The
  emitter's behaviour is normatively defined by this document.

## Non-goals

- **Component Model canonical ABI.** Not used. Canonical ABI is for
  in-process handoffs, not on-disk transport.

- **Protobuf, JSON, MessagePack.** Alternatives exist and are
  reasonable for different projects. FortuneCookie commits to CBOR
  because COSE requires it and because the deterministic-encoding
  rules of RFC 8949 §4.2.1 are already what FC-0002 assumes.

- **A general-purpose WIT wire format.** This RFC is scoped to
  FortuneCookie. Nothing prevents adoption elsewhere, and the
  authors would welcome it, but FC-0014 does not claim to be the
  wire format for every WIT-using project.

- **Schema-driven size limits.** Envelope-level size limits live in
  FC-0002 §Size limits. FC-0014 does not impose limits on individual
  fields; that is a schema-per-type concern.

## Security considerations

- **Encoding malleability is a signature-bypass risk.** If a lazy
  parser accepts non-canonical bytes and re-canonicalises them, an
  attacker can present different byte strings that all verify
  against the same signature. FC-0014 requires strict canonical
  parsing in signed contexts precisely to prevent this. See
  `Manifest::parse_canonical`.

- **Cross-language drift is a signature-bypass risk.** If two
  language implementations produce different bytes for the same
  logical value, one signer's artifact fails to verify under the
  other's implementation. This RFC's normative constraints are
  designed to make cross-language identity achievable; a
  reference test corpus (per §Compatibility) is the guardrail.

- **Doc-comment annotations are trust-critical.** A downstream
  toolchain that strips WIT doc comments loses the `@wire:`
  annotations and produces different bytes. Consumers of WIT
  packages MUST preserve doc comments; producers SHOULD publish
  the WIT packages with content hashes.

- **Float prohibition.** Float support is banned in signed
  contexts. Any producer that emits a float in a signed WIT type
  is producing an artifact that no conforming verifier will accept.

## Compatibility

A reference test corpus of `(WIT source, logical value, expected CBOR
bytes)` triples MUST accompany the reference implementation. Every
conforming implementation MUST pass the corpus. New corpus entries
land through amendments to this RFC.

The corpus is versioned alongside this document at `spec/testdata/
fc-0014/`.

## Open questions

- **dCBOR alignment.** The IETF draft "Deterministic CBOR" (dCBOR)
  extends RFC 8949 §4.2.1 with stricter rules on NaN handling,
  integer/float normalisation, and simple values. Should FC-0014
  align with dCBOR before or after it advances to standards-track?

- **Doc-comment annotations vs. WIT extension.** The `@wire:`
  convention is a workaround for WIT's lack of first-class encoding
  attributes. If a future WIT revision adds attribute syntax (e.g.,
  `@[wire(bytes)]`), FC-0014 should migrate. Deferred.

- **Component Model resources in audit paths.** Some audit shapes
  reference resource handles (e.g., a live capability whose
  provenance we log). Today FC-0014 refuses to serialise resources
  and callers must project them to a serialisable summary
  (`EffectiveGrantSummary`). Should FC-0014 define a resource-
  projection convention?

- **Non-CBOR transports.** A future JSON adapter for browser
  contexts might want a schema-preserving JSON emitter derived from
  this mapping. Should the JSON form be a normative sibling or a
  purely-informative derivation?

- **Integration with `wit-bindgen`.** wit-bindgen's Rust output uses
  `enum` for variants without explicit discriminators. Reference
  implementations that emit CBOR via wit-bindgen types need a small
  adapter layer. Should FC-0014 recommend a specific generator
  pattern to reduce boilerplate?

## References

- RFC 8949 — Concise Binary Object Representation (CBOR).
- RFC 9052 — CBOR Object Signing and Encryption (COSE) Structures.
- WebAssembly Component Model — Types —
  <https://component-model.bytecodealliance.org/design/wit.html>.
- Deterministic CBOR (dCBOR) —
  <https://datatracker.ietf.org/doc/draft-mcnally-deterministic-cbor/>.
- FC-0002 — Artifact Format.
- FC-0003 — Manifest Schema (revision pending).
- FC-0004 — Standard WIT Interfaces.
- FC-0006 — Signature and Evidence Model.
- FC-0009 — Capability Grant Model (revision pending).
- FC-0010 — Runtime Capability Broker.
- FC-0013 — Revocation Transport (revision pending).

## Appendix A — Complete mapping summary

```
WIT type                    →  Canonical CBOR encoding
─────────────────────────      ────────────────────────────────────────
bool                        →  major 7, value 20 or 21
sN, uN (N ∈ {8,16,32,64})   →  shortest-form integer (major 0 or 1)
f32, f64                    →  PROHIBITED in signed contexts
char                        →  text string of one Unicode scalar
string                      →  text string (major 3)
list<T>                     →  array (major 4) of encoded T
list<u8>  with @wire:bytes  →  byte string (major 2)
tuple<T1, T2, ...>          →  fixed-length array (major 4)
option<T>  in record field  →  omit if none, else encode(T)
option<T>  standalone       →  null (major 7, value 22) or encode(T)
result<T, E>                →  {"ok": encode(T)} or {"err": encode(E)}
record { ... }              →  map (major 5) with text-string keys
                                = WIT field names, canonical order
variant Name { ... }        →  {"type": <case-name>, "value": <payload>}
                                (payload omitted for unit cases)
enum { ... }                →  text string of case name
flags { ... }               →  array of text strings (case names of set flags)
resource, own, borrow       →  PROHIBITED
future<T>, stream<T>        →  PROHIBITED
```

## Appendix B — Worked example: manifest fragment

Given a WIT record (illustrative):

```wit
record component-decl {
    /// @wire: bytes
    id:      list<u8>,
    name:    string,
    role:    component-role,
    imports: list<string>,
}

enum component-role { verify, produce, authorize, explain, delegate }
```

and the value

```
component-decl {
    id:      0xd8 08 f0 …  (32 bytes),
    name:    "gh-eng-team",
    role:    verify,
    imports: ["clock", "identity"],
}
```

the canonical CBOR (diagnostic notation) is:

```
{
  "id":      h'd808f0...',    ; byte string, 32 bytes
  "imports": ["clock", "identity"],
  "name":    "gh-eng-team",
  "role":    "verify"
}
```

Bytes (hex):

```
a4                          ; map(4)
  62 69 64                  ;   text(2) "id"
  58 20 d8 08 f0 …          ;   bytes(32)
  67 69 6d 70 6f 72 74 73   ;   text(7) "imports"
  82                        ;   array(2)
    65 63 6c 6f 63 6b       ;     text(5) "clock"
    68 69 64 65 6e 74 69 74 79  ; text(8) "identity"
  64 6e 61 6d 65            ;   text(4) "name"
  6b 67 68 2d 65 6e 67 2d 74 65 61 6d ; text(11) "gh-eng-team"
  64 72 6f 6c 65            ;   text(4) "role"
  66 76 65 72 69 66 79      ;   text(6) "verify"
```

Key order in the on-wire map is canonical CBOR (shortest encoding
first, bytewise tie-break), which for these keys places `id` before
`imports`, `imports` before `name`, and `name` before `role`.
