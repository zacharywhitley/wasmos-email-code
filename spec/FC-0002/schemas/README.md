# FC-0002 machine-readable CDDL wire schema

This directory contains a Concise Data Definition Language (CDDL,
RFC 8610) artefact for the FortuneCookie canonical CBOR wire format:

- `fortunecookie-wire.cddl` — the single, top-level CDDL file. It
  formalises the envelope layout of FC-0002, the COSE_Sign_Tagged
  structure and the FC-0006 protected-header entries, the manifest
  schema of FC-0003 (`principal`, `component-decl`, `component-source`,
  `execution-graph`, `delegation-record`, `metadata-value`, ...), and
  the `delegation-constraints` wire form pinned by FC-0009. Every
  rule carries a comment referencing the FC section that governs it.

The wire side of the FortuneCookie stack was previously pinned only in
the FC-0002/0003/0006/0014 prose and in the reference Rust source
(`fc-artifact`, `fc-manifest`, `fc-signature`). Third-party CBOR
tooling — Go/Java/JS `.fc` producers, cross-language envelope
validators, offline decoders — now has a machine-readable schema it
can consume without reading Rust.

## Normative status

The RFC prose is the authoritative source of the wire shape:

- FC-0002 — envelope framing, canonical CBOR rules, external-AAD.
- FC-0003 — manifest schema.
- FC-0006 — signature-table protected headers, algorithm registry.
- FC-0009 — `delegation-constraints` wire form.
- FC-0014 — WIT-to-canonical-CBOR mapping (record / variant / enum /
  list / option / open-keyed map conventions).

`fortunecookie-wire.cddl` is a **best-effort machine-readable mirror**
of that prose. If the CDDL and the prose disagree, the prose wins and
the schema file MUST be updated to match. Third-party tooling that
pins to this file SHOULD track the FC-0002 change log.

Some rejection rules FortuneCookie enforces are not expressible in
CDDL alone and live only in the reference runtime:

- Non-canonical CBOR encoding (unsorted map keys, indefinite-length
  strings, non-shortest integers) — CDDL cannot express canonical
  form; use `fc-manifest`'s `Manifest::parse_canonical` or a
  re-encode-and-compare pass in your language of choice.
- Duplicate component names within a manifest.
- Component-id / SHA-256 mismatch on `component-source::embedded`.
- Bag-integrity checks (every bag key must be referenced by the
  manifest; every embedded component must appear in the bag).
- The FC-0009 §Never widen intersection test on delegation
  constraints — CDDL captures the shape, FC-0011 defines the
  semantic narrowing predicates.

A producer that only validates against this CDDL gets the CBOR-shape
guarantees but still needs the runtime's Stage 1 admission logic to
catch the framing-class rejections FC-0006 §Two-stage verification
and FC-0005 §Failure enumerate.

## Smoke test in the reference workspace

`runtime/crates/fc-cli/tests/cddl_smoke.rs` runs `fc issue` against a
fixed JSON manifest, strips the 5-byte envelope prefix, and walks the
resulting CBOR sequence to assert the structural invariants this CDDL
encodes (magic bytes, envelope-version, tag-98 wrapping the outer
`COSE_Sign`, manifest CBOR type is `map`, keys are text strings per
FC-0014 §record, and each required top-level field is present with
the right CBOR type). Any drift where a new required field lands in
the wire format without a corresponding CDDL update — or a CDDL
tightening without a producer update — trips the smoke test at
`cargo test --workspace` time.

The smoke test currently takes the lighter "ciborium structural
check" path described in the wave-17 task brief; upgrading to a full
`cddl`-crate validation pass is a follow-on item. The prior
open reconciliation between the CDDL and the on-wire producer over
the principal case spelling (`did-web` vs `did:web`) is closed: the
wire form emitted by `fc-manifest` uses the W3C DID Method colon
convention (`did:web`, `did:key`) for the four default schemes.
FC-0006 §Signer identification is the normative source for the four
principal spellings, and FC-0014 §Variant carries the documented
deviation from the "WIT case names verbatim" mapping rule. The
CDDL rule `principal-kind` itself is now `tstr` per the wave-21
open-scheme model (FC-0021 § Extension model); the smoke test's
`did:web` fixture is a valid `tstr` and the assertion pinning the
concrete `"did:web"` string on the wire still trips if a producer
regresses on the FC-0006 default spelling. If you edit the CDDL
rules that govern the envelope, the signed manifest, the component
bag, or a required manifest field, refresh the fixture:

- The JSON manifest lives in the test source as an inline string; add
  or remove fields there to exercise the new rule.
- The inline `verify` component's `id` is the SHA-256 of the inline
  hex payload — leave the id derivation alone and only change the
  payload if you need larger / smaller component bytes.
- The deterministic Ed25519 seed `TEST_SEED` should stay stable so
  the fixture's byte layout is reproducible across CI runs; any
  regeneration is documented in the module docstring.
- Re-run `cargo test -p fc-cli --test cddl_smoke` after the edit.

## Layout of the file

Reading order for the file:

1. **File-level layout** — the raw 5-byte magic + envelope-version
   prefix and the two-item CBOR sequence that follows it.
2. **COSE_Sign_Tagged** — RFC 9052 §4.1 structure inlined with the
   FortuneCookie-specific protected-header entries (`fc.signer`,
   `fc.issued-at`) from FC-0006.
3. **Component bag** — `map<bstr, bstr>`.
4. **Manifest** — top-level record with every FC-0003 field.
5. **Manifest primitives** — `schema-version`, `posix-time`, `nonce`,
   `cookie-id`, `component-id`.
6. **`principal`** — `{"type": tstr, "value": tstr}` map. Wave 21
   opened `principal-kind` to arbitrary scheme strings per FC-0021
   § Extension model; the four default schemes (`did:web`,
   `did:key`, `spiffe`, `opaque`) remain normative in FC-0006
   § Signer identification and § Wire spelling of DID method case
   names, and the DID methods retain the W3C colon convention per
   FC-0014 § Variant.
7. **Components** — `component-decl`, `component-role`,
   `component-source`.
8. **Execution graph** — `execution-graph`, `graph-edge`,
   `attribute-import`.
9. **Delegation** — `delegation-record`.
10. **Metadata / config values** — `metadata-value`, `config-value`,
    open-keyed map convention.
11. **Delegation constraints** — `interface-id`, `constraint` (the
    three-element `[kind, key, value]` array per FC-0009).

Every FC-0003 nested record / variant has one CDDL rule; multi-case
variants are expressed with the `//` type-choice operator per FC-0014
§variant.

## How to validate the CDDL

The file targets vanilla CDDL (RFC 8610) with no extensions. Any
conforming CDDL parser accepts it.

### `cddl` (Rust)

The [`cddl`](https://crates.io/crates/cddl) crate (also shipped as a
CLI, `cddl-rs`) parses the file and validates arbitrary CBOR against
any rule:

```bash
cargo install cddl
cddl compile-cddl --cddl spec/FC-0002/schemas/fortunecookie-wire.cddl
cddl validate-cbor \
    --cddl spec/FC-0002/schemas/fortunecookie-wire.cddl \
    --cbor path/to/manifest.cbor \
    --rule manifest
```

### `cddl` (Ruby, `cbor-diag` companion)

The Ruby `cddl` gem is the reference implementation from the CDDL
authors:

```bash
gem install cddl
cddl spec/FC-0002/schemas/fortunecookie-wire.cddl generate manifest
cddl spec/FC-0002/schemas/fortunecookie-wire.cddl validate path/to/manifest.cbor
```

### Python (`cbor2` + `zcbor`)

```bash
pip install cbor2 zcbor
```

```python
import cbor2, zcbor

cddl = open("spec/FC-0002/schemas/fortunecookie-wire.cddl").read()
types = zcbor.DataTranslator.from_cddl(cddl, 32)

manifest = cbor2.loads(open("path/to/manifest.cbor", "rb").read())
types.my_types["manifest"].validate_obj(manifest)
```

`zcbor` is a partial validator (its focus is code generation) but is
enough to smoke-check the schema parses and the sample values fit.
Full CDDL validation is easier via the Rust or Ruby tools above.

## How to consume for envelope validation

A full `.fc` envelope has a raw byte prefix followed by a CBOR
sequence. Because CDDL describes CBOR items and not raw bytes,
validation is a two-step process:

1. Read bytes 0..4 of the file. Assert:
   - bytes 0..3 equal `0x00 0x66 0x63 0x01` (the FC-0002 magic).
   - byte 4 is a supported envelope version (`0x01` for this document).
2. Read the remainder of the file as a CBOR sequence of exactly two
   items and validate each against the corresponding CDDL rule:
   - Item 1 against `signed-manifest` (the COSE_Sign_Tagged).
   - Item 2 against `component-bag`.
   Reject on more than two items.

The `envelope-body` rule captures step 2 as a CDDL group so a tool
that supports CBOR-sequence validation (`.cborseq` or the equivalent)
can validate both items together.

Reference Rust implementation: `runtime/crates/fc-artifact/src/lib.rs`
performs the raw-header check and CBOR-sequence decode; the two items
then flow into `fc-signature::SignatureTable::parse` and
`fc-manifest::Manifest::parse_canonical` for schema-level checks.

## Smoke fixture

The following 162-byte canonical CBOR blob is a well-formed FC-0003
manifest that validates against the `manifest` rule in this CDDL:

```text
a4 66 69 73 73 75 65 64 1a 6a a8 8a 80 66 69 73 73 75 65 72 a2 64
74 79 70 65 67 64 69 64 3a 77 65 62 65 76 61 6c 75 65 70 61 75 74
68 2e 65 78 61 6d 70 6c 65 2e 63 6f 6d 67 76 65 72 73 69 6f 6e 01
6a 63 6f 6d 70 6f 6e 65 6e 74 73 81 a4 62 69 64 58 20 01 02 03 04
05 06 07 08 09 0a 0b 0c 0d 0e 0f 10 11 12 13 14 15 16 17 18 19 1a
1b 1c 1d 1e 1f 20 64 6e 61 6d 65 66 70 6f 6c 69 63 79 64 72 6f 6c
65 66 76 65 72 69 66 79 66 73 6f 75 72 63 65 a1 64 74 79 70 65 68
65 6d 62 65 64 64 65 64
```

Decoded (CBOR diagnostic notation):

```text
{
    "issued":     1789430400,
    "issuer":     { "type": "did:web", "value": "auth.example.com" },
    "version":    1,
    "components": [
        {
            "id":     h'0102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f20',
            "name":   "policy",
            "role":   "verify",
            "source": { "type": "embedded" }
        }
    ]
}
```

The map keys are in canonical CBOR order (bytewise-lexicographic on
their encoded bytes): `issued` (6 bytes) < `issuer` (6 bytes) <
`version` (7 bytes) < `components` (10 bytes). Within each nested
record the same rule applies (`type` < `value`, `id` < `name` <
`role` < `source`).

Reproducing the fixture with Python:

```python
import cbor2

def canonicalize(v):
    if isinstance(v, dict):
        entries = [(cbor2.dumps(k, canonical=True), k, canonicalize(x))
                   for k, x in v.items()]
        entries.sort(key=lambda kv: kv[0])
        return {k: x for _, k, x in entries}
    if isinstance(v, list):
        return [canonicalize(x) for x in v]
    return v

manifest = {
    "version":  1,
    "issuer":   {"type": "did:web", "value": "auth.example.com"},
    "issued":   1789430400,
    "components": [{
        "id":     bytes.fromhex("01" + "".join(f"{b:02x}" for b in range(2, 33))),
        "name":   "policy",
        "role":   "verify",
        "source": {"type": "embedded"},
    }],
}
print(cbor2.dumps(canonicalize(manifest), canonical=True).hex())
```

This blob is the manifest **payload**; a full `.fc` envelope wraps it
in a `COSE_Sign_Tagged` alongside a component-bag entry keyed by
`h'0102...1f20'`. Building the envelope requires a signing key and is
easiest via the reference `fc issue` CLI (FC-0012) or the `fc-issuer`
crate.
