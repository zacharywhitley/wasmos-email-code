//! `x5chain` evidence — a CBOR array of DER-encoded X.509 certs,
//! end-entity first. Payload semantics per FC-0006 §Registered
//! evidence labels + RFC 9360 §2. The producer side is in
//! `runtime/crates/fc-sign-sigstore/src/signer.rs`
//! (`additional_protected_headers` → the `HEADER_LABEL_X5CHAIN`
//! entry).

use ciborium::value::Value as CborValue;

/// Decode the CBOR envelope of an `x5chain` evidence entry into a
/// vector of raw DER cert bytes, preserving end-entity-first order.
///
/// The producer side (`fc_sign_sigstore::signer`) constructs this as
/// `CborValue::Array(cert_ders.map(CborValue::Bytes))`. Anything else
/// is a schema violation and returns an error rather than being
/// silently tolerated — the verifier must fail closed on malformed
/// evidence.
pub fn decode(bytes: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let value: CborValue = ciborium::de::from_reader(bytes)
        .map_err(|e| format!("cbor decode x5chain: {e}"))?;
    match value {
        CborValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.into_iter().enumerate() {
                match item {
                    CborValue::Bytes(b) => out.push(b),
                    other => {
                        return Err(format!(
                            "x5chain[{i}] must be a bstr, got {other:?}"
                        ))
                    }
                }
            }
            if out.is_empty() {
                return Err("x5chain array is empty".to_string());
            }
            Ok(out)
        }
        other => Err(format!("x5chain must be an array, got {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(value: &CborValue) -> Vec<u8> {
        let mut out = Vec::new();
        ciborium::ser::into_writer(value, &mut out).expect("encode");
        out
    }

    #[test]
    fn decodes_array_of_bstrs_preserving_order() {
        let cbor = CborValue::Array(vec![
            CborValue::Bytes(vec![0xEE; 4]),
            CborValue::Bytes(vec![0x11; 4]),
        ]);
        let bytes = encode(&cbor);
        let out = decode(&bytes).expect("ok");
        assert_eq!(out.len(), 2);
        assert_eq!(out[0], vec![0xEE; 4]);
        assert_eq!(out[1], vec![0x11; 4]);
    }

    #[test]
    fn rejects_empty_array() {
        let bytes = encode(&CborValue::Array(vec![]));
        let err = decode(&bytes).expect_err("must fail");
        assert!(err.contains("empty"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_non_array_top_level() {
        let bytes = encode(&CborValue::Text("not an array".to_string()));
        let err = decode(&bytes).expect_err("must fail");
        assert!(err.contains("must be an array"), "unexpected error: {err}");
    }

    #[test]
    fn rejects_non_bstr_element() {
        let bytes = encode(&CborValue::Array(vec![
            CborValue::Bytes(vec![0xEE]),
            CborValue::Text("not-a-cert".to_string()),
        ]));
        let err = decode(&bytes).expect_err("must fail");
        assert!(err.contains("[1]") && err.contains("bstr"), "unexpected error: {err}");
    }
}
