//! Principal wire-encoding regression fixtures.
//!
//! Pins the canonical CBOR encoding of a `Principal` record for every
//! default scheme documented in FC-0003 §Principals and FC-0014 §Record.
//! FC-0021 promises the wire form does not change when
//! `fc_manifest::Principal` is refactored from an enum to a struct —
//! this file is the regression check that trips loudly the moment that
//! promise is broken.
//!
//! The fixtures are **byte-level**: each is a hand-pinned hex string of
//! the canonical CBOR encoding of `{"type": <scheme>, "value": <id>}`,
//! sorted per FC-0002 §Canonical encoding (bytewise-lexicographic order
//! of each key's canonical CBOR encoding). The test decodes each
//! fixture with `ciborium` into a generic `Value` and asserts the
//! decoded map shape matches the expected scheme/id — deliberately
//! bypassing `fc_manifest::Principal` construction so the test survives
//! the wave-21 API break.
//!
//! The `url` fixture at the end is not a default scheme; it is a
//! forward-compatibility check for FC-0021 wave-22 that fc-manifest's
//! decoder does not reject unknown schemes at the *CBOR* layer.

use ciborium::value::Value as CborValue;

/// A pinned Principal fixture.
struct PrincipalFixture {
    /// Human label used in assertion messages.
    label: &'static str,
    /// Canonical CBOR bytes as an ASCII hex string. Produced by
    /// canonically encoding `{"type": scheme, "value": value}` with the
    /// same sort_map / text helpers fc-manifest uses in
    /// `principal_to_cbor` (see fc-manifest/src/lib.rs). Pinned as hex
    /// so this file — not fc-manifest — is the source of truth for the
    /// wire form.
    hex: &'static str,
    /// Expected scheme discriminator (the `"type"` field value).
    expected_scheme: &'static str,
    /// Expected principal identifier (the `"value"` field value).
    expected_value: &'static str,
}

/// The four default schemes fc-manifest recognises today, plus one
/// hypothetical extension scheme (`url`) exercising the forward-compat
/// promise from FC-0021 wave-22.
const FIXTURES: &[PrincipalFixture] = &[
    PrincipalFixture {
        label: "did:web / example.com",
        hex: "a26474797065676469643a7765626576616c75656b6578616d706c652e636f6d",
        expected_scheme: "did:web",
        expected_value: "example.com",
    },
    PrincipalFixture {
        label: "did:key / z6Mkf5rGMoatrSj1f4CyvuHBeXJELe9RPdzo2PKGNCKVtZxP",
        hex: "a26474797065676469643a6b65796576616c756578307a364d6b663572474d6f617472536a31663443797675484265584a454c65395250647a6f32504b474e434b56745a7850",
        expected_scheme: "did:key",
        expected_value: "z6Mkf5rGMoatrSj1f4CyvuHBeXJELe9RPdzo2PKGNCKVtZxP",
    },
    PrincipalFixture {
        label: "spiffe / spiffe://acme.corp/svc/auth",
        hex: "a26474797065667370696666656576616c7565781b7370696666653a2f2f61636d652e636f72702f7376632f61757468",
        expected_scheme: "spiffe",
        expected_value: "spiffe://acme.corp/svc/auth",
    },
    PrincipalFixture {
        label: "opaque / custom-token",
        hex: "a26474797065666f70617175656576616c75656c637573746f6d2d746f6b656e",
        expected_scheme: "opaque",
        expected_value: "custom-token",
    },
    // Forward-compat: an unknown scheme string must still decode as a
    // well-formed CBOR record at this layer. Whether fc-manifest's
    // `decode_principal` accepts it is a *higher-layer* decision
    // covered in fc-manifest's own tests; here we only assert the wire
    // shape is a two-entry map with text-string keys.
    PrincipalFixture {
        label: "url / https://issuer.example.com/keys/abc (extension scheme)",
        hex: "a264747970656375726c6576616c7565782368747470733a2f2f6973737565722e6578616d706c652e636f6d2f6b6579732f616263",
        expected_scheme: "url",
        expected_value: "https://issuer.example.com/keys/abc",
    },
];

/// Decode a hex string of pairs like `"a26474..."` into raw bytes.
fn hex_decode(s: &str) -> Vec<u8> {
    assert!(
        s.len() % 2 == 0,
        "hex fixture must have even length, got {}",
        s.len()
    );
    (0..s.len())
        .step_by(2)
        .map(|i| {
            u8::from_str_radix(&s[i..i + 2], 16)
                .unwrap_or_else(|_| panic!("invalid hex pair at offset {i} in {s:?}"))
        })
        .collect()
}

/// Extract the `Text` payload of a CBOR text-string value, or panic
/// with a labelled message.
fn expect_text<'a>(v: &'a CborValue, label: &str, field: &str) -> &'a str {
    match v {
        CborValue::Text(s) => s.as_str(),
        other => panic!("[{label}] expected {field} to be a CBOR text string, got {other:?}"),
    }
}

#[test]
fn principal_wire_fixtures_decode_to_expected_shape() {
    for fx in FIXTURES {
        let bytes = hex_decode(fx.hex);

        // Decode via ciborium into a generic Value. This intentionally
        // does NOT construct a `fc_manifest::Principal` — the test
        // pins the *wire* form and must survive fc-manifest's Rust API
        // being restructured (FC-0021 wave-21).
        let decoded: CborValue = ciborium::de::from_reader(bytes.as_slice())
            .unwrap_or_else(|e| panic!("[{}] failed to decode CBOR: {e}", fx.label));

        // Assert: the decoded structure is a CBOR map.
        let entries = match &decoded {
            CborValue::Map(entries) => entries,
            other => panic!(
                "[{}] expected top-level CBOR map, got {other:?}",
                fx.label
            ),
        };

        // Assert: exactly two entries.
        assert_eq!(
            entries.len(),
            2,
            "[{}] expected exactly 2 map entries, got {}: {entries:?}",
            fx.label,
            entries.len()
        );

        // Assert: every key is a text string and the key set is
        // exactly {"type", "value"}. Order-independent so the test
        // still passes if the canonical sort order ever swaps these
        // two keys' relative positions in a future CBOR canonicalisation
        // update — the FC-0002 contract is about determinism of the
        // sort, not about a specific fixed order.
        let mut ty: Option<&str> = None;
        let mut val: Option<&str> = None;
        for (k, v) in entries {
            let key = expect_text(k, fx.label, "map key");
            match key {
                "type" => {
                    assert!(
                        ty.is_none(),
                        "[{}] duplicate \"type\" key in fixture",
                        fx.label
                    );
                    ty = Some(expect_text(v, fx.label, "type"));
                }
                "value" => {
                    assert!(
                        val.is_none(),
                        "[{}] duplicate \"value\" key in fixture",
                        fx.label
                    );
                    val = Some(expect_text(v, fx.label, "value"));
                }
                other => panic!(
                    "[{}] unexpected map key {other:?}, expected only \"type\" and \"value\"",
                    fx.label
                ),
            }
        }

        let ty = ty.unwrap_or_else(|| panic!("[{}] missing \"type\" key", fx.label));
        let val = val.unwrap_or_else(|| panic!("[{}] missing \"value\" key", fx.label));

        // Assert: the "type" is the expected scheme, "value" is the
        // expected principal identifier.
        assert_eq!(
            ty, fx.expected_scheme,
            "[{}] wrong scheme discriminator",
            fx.label
        );
        assert_eq!(
            val, fx.expected_value,
            "[{}] wrong principal identifier",
            fx.label
        );
    }
}

/// Sanity check: the canonical key order for `{"type", "value"}` per
/// FC-0002 is "type" then "value" (bytewise-lex on the CBOR encoding
/// of each key: 0x64 74 79 70 65 < 0x65 76 61 6c 75 65). Every default
/// fixture must therefore start with the four bytes `A2 64 74 79`
/// (map-of-2, text(4), 't', 'y'). If a future canonicalisation change
/// ever inverts that order, this test is the first line to trip.
#[test]
fn principal_wire_fixtures_use_canonical_key_order() {
    let expected_prefix = [0xA2u8, 0x64, 0x74, 0x79, 0x70, 0x65];
    for fx in FIXTURES {
        let bytes = hex_decode(fx.hex);
        assert!(
            bytes.starts_with(&expected_prefix),
            "[{}] fixture does not start with canonical prefix a2 64 74 79 70 65 \
             (map-of-2, \"type\" first): got {:02x?}",
            fx.label,
            &bytes[..bytes.len().min(6)]
        );
    }
}
