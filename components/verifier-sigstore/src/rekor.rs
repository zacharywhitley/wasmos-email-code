//! `rekor-inclusion` evidence — a CBOR map carrying a Rekor log entry
//! + inclusion proof, private COSE label `-65537` in the reference
//! runtime. Payload shape per FC-0006 §Registered evidence labels and
//! `runtime/crates/fc-sign-sigstore/src/rekor.rs`
//! (`build_cbor_evidence`).
//!
//! Shape reproduced from the producer for context:
//!
//! ```text
//! {
//!   "logID":          tstr,   ; UUID of the log entry
//!   "logIndex":       int,    ; leaf index in the Merkle tree
//!   "integratedTime": int,    ; POSIX seconds Rekor stamped the entry
//!   "body":           bstr,   ; base64-encoded Rekor entry body
//!   "inclusionProof": {
//!       "logIndex":  int,
//!       "treeSize":  int,
//!       "rootHash":  tstr,   ; hex
//!       "hashes":    [tstr], ; hex
//!       "checkpoint": tstr,  ; optional Rekor signed checkpoint
//!   },
//! }
//! ```

use ciborium::value::Value as CborValue;

/// Fields the verifier uses from a `rekor-inclusion` evidence entry.
/// Additional fields (body, hashes, checkpoint) are parsed but not
/// surfaced — the MVP only needs `log_id` for the trust check and
/// `integrated_time` for a future `NotBefore`/`NotAfter` window check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RekorInclusion {
    pub log_id: String,
    pub log_index: i64,
    pub integrated_time: i64,
    /// Whether the entry carried an `inclusionProof` sub-map. Rekor
    /// deployments that queue signing MAY return an entry without
    /// one; the producer side reproduces that by omitting the key.
    pub has_inclusion_proof: bool,
}

/// Decode the CBOR envelope of a `rekor-inclusion` evidence entry.
/// Missing optional fields are tolerated; a missing `logID` or a
/// wrong-typed value is a schema violation.
pub fn decode(bytes: &[u8]) -> Result<RekorInclusion, String> {
    let value: CborValue = ciborium::de::from_reader(bytes)
        .map_err(|e| format!("cbor decode rekor-inclusion: {e}"))?;
    let entries = match value {
        CborValue::Map(m) => m,
        other => {
            return Err(format!("rekor-inclusion must be a map, got {other:?}"))
        }
    };

    let mut log_id: Option<String> = None;
    let mut log_index: Option<i64> = None;
    let mut integrated_time: Option<i64> = None;
    let mut has_inclusion_proof = false;

    for (k, v) in entries {
        let key = match k {
            CborValue::Text(s) => s,
            _ => continue,
        };
        match key.as_str() {
            "logID" => match v {
                CborValue::Text(s) => log_id = Some(s),
                other => {
                    return Err(format!("logID must be tstr, got {other:?}"))
                }
            },
            "logIndex" => log_index = cbor_int_to_i64(&v),
            "integratedTime" => integrated_time = cbor_int_to_i64(&v),
            "inclusionProof" => has_inclusion_proof = matches!(v, CborValue::Map(_)),
            _ => {}
        }
    }

    let log_id = log_id.ok_or_else(|| "rekor-inclusion missing logID".to_string())?;

    Ok(RekorInclusion {
        log_id,
        log_index: log_index.unwrap_or(0),
        integrated_time: integrated_time.unwrap_or(0),
        has_inclusion_proof,
    })
}

/// Check whether the parsed inclusion's `log_id` appears in the
/// configured allowlist. Comparison is case-insensitive on the log
/// ID hex — Rekor log IDs are 32-byte SHA-256 fingerprints of the
/// log's public key, conventionally rendered as lower-case hex, but
/// tolerating mixed case avoids operator-config paper cuts.
///
/// The MVP stops here. A full verifier would also:
///
/// TODO: walk `inclusionProof.hashes` reconstructing the Merkle root
/// from the leaf hash + audit path, then compare against
/// `inclusionProof.rootHash`.
///
/// TODO: verify the signed `checkpoint` note against the log
/// operator's public key so the reconstructed root is anchored to a
/// witness signature — the log-ID check alone is only a *transport
/// trust* signal, not a *cryptographic inclusion* signal.
pub fn log_id_allowed(inclusion: &RekorInclusion, allowlist: &[&str]) -> bool {
    let normalised = inclusion.log_id.to_ascii_lowercase();
    allowlist.iter().any(|id| id.eq_ignore_ascii_case(&normalised))
}

fn cbor_int_to_i64(v: &CborValue) -> Option<i64> {
    match v {
        CborValue::Integer(i) => i64::try_from(*i).ok(),
        _ => None,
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

    fn sample_map(with_ip: bool) -> CborValue {
        let mut m: Vec<(CborValue, CborValue)> = vec![
            (
                CborValue::Text("logID".to_string()),
                CborValue::Text("abcd1234".to_string()),
            ),
            (
                CborValue::Text("logIndex".to_string()),
                CborValue::Integer(42i64.into()),
            ),
            (
                CborValue::Text("integratedTime".to_string()),
                CborValue::Integer(1_700_000_000i64.into()),
            ),
            (
                CborValue::Text("body".to_string()),
                CborValue::Bytes(b"body".to_vec()),
            ),
        ];
        if with_ip {
            let ip = CborValue::Map(vec![(
                CborValue::Text("rootHash".to_string()),
                CborValue::Text("deadbeef".to_string()),
            )]);
            m.push((CborValue::Text("inclusionProof".to_string()), ip));
        }
        CborValue::Map(m)
    }

    #[test]
    fn decodes_full_shape_with_inclusion_proof() {
        let bytes = encode(&sample_map(true));
        let out = decode(&bytes).expect("decode");
        assert_eq!(out.log_id, "abcd1234");
        assert_eq!(out.log_index, 42);
        assert_eq!(out.integrated_time, 1_700_000_000);
        assert!(out.has_inclusion_proof);
    }

    #[test]
    fn decodes_without_inclusion_proof() {
        let bytes = encode(&sample_map(false));
        let out = decode(&bytes).expect("decode");
        assert!(!out.has_inclusion_proof);
    }

    #[test]
    fn rejects_missing_log_id() {
        let bytes = encode(&CborValue::Map(vec![(
            CborValue::Text("logIndex".to_string()),
            CborValue::Integer(1i64.into()),
        )]));
        let err = decode(&bytes).expect_err("must fail");
        assert!(err.contains("logID"), "unexpected: {err}");
    }

    #[test]
    fn rejects_non_map_top_level() {
        let bytes = encode(&CborValue::Text("nope".to_string()));
        let err = decode(&bytes).expect_err("must fail");
        assert!(err.contains("must be a map"), "unexpected: {err}");
    }

    #[test]
    fn log_id_allowlist_case_insensitive() {
        let inc = RekorInclusion {
            log_id: "ABCD1234".to_string(),
            log_index: 0,
            integrated_time: 0,
            has_inclusion_proof: false,
        };
        assert!(log_id_allowed(&inc, &["abcd1234"]));
        assert!(log_id_allowed(&inc, &["ABCD1234"]));
        assert!(!log_id_allowed(&inc, &["deadbeef"]));
    }

    #[test]
    fn empty_log_id_allowlist_rejects_everything() {
        let inc = RekorInclusion {
            log_id: "abcd".to_string(),
            log_index: 0,
            integrated_time: 0,
            has_inclusion_proof: false,
        };
        assert!(!log_id_allowed(&inc, &[]));
    }
}
