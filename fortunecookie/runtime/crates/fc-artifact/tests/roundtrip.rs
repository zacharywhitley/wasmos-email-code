//! Integration-level roundtrip tests exercising the public API.

use std::collections::BTreeMap;

use fc_artifact::{component_id, external_aad, Envelope, ENVELOPE_VERSION_1, HEADER_LEN, MAGIC};

/// Build a syntactic-COSE placeholder (`tag(98) empty-array`).
///
/// The framing tests don't need a real COSE_Sign structure — that lives
/// in `fc-signature`. This is just enough for the parser to accept.
fn cose_placeholder() -> Vec<u8> {
    vec![0xd8, 0x62, 0x80]
}

fn envelope_bytes(cose: &[u8], components: &BTreeMap<Vec<u8>, Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&MAGIC);
    out.push(ENVELOPE_VERSION_1);
    out.extend_from_slice(cose);
    let map_value = ciborium::Value::Map(
        components
            .iter()
            .map(|(k, v)| {
                (
                    ciborium::Value::Bytes(k.clone()),
                    ciborium::Value::Bytes(v.clone()),
                )
            })
            .collect(),
    );
    ciborium::ser::into_writer(&map_value, &mut out).unwrap();
    out
}

#[test]
fn header_length_and_external_aad_agree_with_fc0002() {
    assert_eq!(HEADER_LEN, 5);
    assert_eq!(MAGIC, [0x00, b'f', b'c', 0x01]);
    // FC-0002 § External AAD: for envelope v1, the 5 header bytes end
    // in 0x01 0x01 — the fixed brand byte followed by the variable
    // envelope-version byte.
    assert_eq!(
        external_aad(ENVELOPE_VERSION_1),
        [0x00, 0x66, 0x63, 0x01, 0x01]
    );
}

#[test]
fn parse_then_write_is_bytewise_identical_empty_bag() {
    let cose = cose_placeholder();
    let bag = BTreeMap::new();
    let original = envelope_bytes(&cose, &bag);

    let env = Envelope::parse(&original).expect("parse");
    let rewritten = env.write().expect("write");
    assert_eq!(original, rewritten, "roundtrip must be bytewise identical");
}

#[test]
fn parse_then_write_is_bytewise_identical_with_components() {
    let cose = cose_placeholder();
    let mut bag = BTreeMap::new();
    for payload in ["alpha", "beta", "gamma", "delta"].iter() {
        let bytes = payload.as_bytes().to_vec();
        bag.insert(component_id(&bytes).to_vec(), bytes);
    }
    let original = envelope_bytes(&cose, &bag);

    let env = Envelope::parse(&original).expect("parse");
    assert_eq!(env.component_bag.len(), 4);
    let rewritten = env.write().expect("write");
    assert_eq!(original, rewritten);
}

#[test]
fn envelope_external_aad_matches_freestanding_helper() {
    let cose = cose_placeholder();
    let bytes = envelope_bytes(&cose, &BTreeMap::new());
    let env = Envelope::parse(&bytes).unwrap();
    assert_eq!(env.external_aad(), external_aad(env.version));
}
