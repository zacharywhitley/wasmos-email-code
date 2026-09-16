//! Canonical serialization and digest computation — Phase 2 of
//! the Trust / Integrity / Attestation Component.
//!
//! §19.8 lock-in: sorted-key JSON.  Every serde-serializable
//! object is first serialized to `serde_json::Value`, then
//! re-serialized with sorted keys to produce deterministic bytes.
//! Those bytes are fed to SHA-256 to produce the measurement
//! digest.
//!
//! For raw binary blobs (memory chunks, device state segments)
//! that don't go through serde, [`digest_raw`] hashes the bytes
//! directly.

use sha2::{Digest, Sha256};

use super::measurement::MeasurementRecord;
use super::types::{
    CanonicalizationMethod, DigestAlgorithm, MeasuredObjectType,
};

// ----------------------------------------------------------------
// Canonical JSON
// ----------------------------------------------------------------

/// Serialize any serde-serializable value to sorted-key canonical
/// JSON bytes.  This is the canonical representation that gets
/// hashed for measurements.
///
/// Returns `Err` if the value cannot be serialized to JSON.
pub fn canonical_json<T: serde::Serialize>(
    value: &T,
) -> Result<Vec<u8>, serde_json::Error> {
    let v = serde_json::to_value(value)?;
    let sorted = sort_json_value(v);
    serde_json::to_vec(&sorted)
}

/// Recursively sort all object keys in a JSON value.
fn sort_json_value(v: serde_json::Value) -> serde_json::Value {
    match v {
        serde_json::Value::Object(map) => {
            let sorted: serde_json::Map<String, serde_json::Value> = map
                .into_iter()
                .map(|(k, v)| (k, sort_json_value(v)))
                .collect();
            serde_json::Value::Object(sorted)
        }
        serde_json::Value::Array(arr) => {
            serde_json::Value::Array(
                arr.into_iter().map(sort_json_value).collect(),
            )
        }
        other => other,
    }
}

// ----------------------------------------------------------------
// Digest helpers
// ----------------------------------------------------------------

/// Compute SHA-256 over canonical sorted-key JSON of a
/// serde-serializable value.  Returns a hex-encoded digest
/// string prefixed with `"sha256:"`.
pub fn digest_json<T: serde::Serialize>(
    value: &T,
) -> Result<String, serde_json::Error> {
    let bytes = canonical_json(value)?;
    Ok(format_sha256(&bytes))
}

fn format_sha256(bytes: &[u8]) -> String {
    super::types::DigestAlgorithm::Sha256.digest(bytes)
}

/// Compute digest over raw bytes using the active algorithm.
/// Returns a hex-encoded digest string prefixed with the
/// algorithm name.
pub fn digest_raw(bytes: &[u8]) -> String {
    active_algorithm().digest(bytes)
}

/// Compute SHA-256 specifically (for backward-compat paths).
pub fn digest_sha256(bytes: &[u8]) -> String {
    super::types::DigestAlgorithm::Sha256.digest(bytes)
}

/// Get the active digest algorithm.  Defaults to BLAKE3 for
/// performance; override with V86_DIGEST_ALGORITHM=sha256.
pub fn active_algorithm() -> super::types::DigestAlgorithm {
    use super::types::DigestAlgorithm;
    // Cache the choice in a static to avoid env var lookup per call.
    use std::sync::OnceLock;
    static ALG: OnceLock<DigestAlgorithm> = OnceLock::new();
    *ALG.get_or_init(|| {
        match std::env::var("V86_DIGEST_ALGORITHM").as_deref() {
            Ok("sha256") => DigestAlgorithm::Sha256,
            Ok("blake3") => DigestAlgorithm::Blake3,
            _ => DigestAlgorithm::Blake3, // default: BLAKE3 for speed
        }
    })
}

// ----------------------------------------------------------------
// Measurement construction
// ----------------------------------------------------------------

/// Measure a serde-serializable object and produce a
/// [`MeasurementRecord`] with the canonical sorted-key JSON
/// digest.
///
/// If `parent_digest` is `Some`, the record's
/// `parent_digest_ref` is set and the parent digest bytes are
/// mixed into the hash per §7.2:
///
/// ```text
/// digest = H(canonical_json(object) || parent_digest_bytes)
/// ```
///
/// For the chain root (specification measurement), pass `None`.
pub fn measure_json<T: serde::Serialize>(
    object_type: MeasuredObjectType,
    object_id: impl Into<String>,
    value: &T,
    parent_digest: Option<&str>,
) -> Result<MeasurementRecord, serde_json::Error> {
    let mut bytes = canonical_json(value)?;
    if let Some(pd) = parent_digest {
        bytes.extend_from_slice(pd.as_bytes());
    }
    let digest = format_sha256(&bytes);
    Ok(MeasurementRecord::new(
        object_type,
        object_id,
        CanonicalizationMethod::SortedKeyJson,
        DigestAlgorithm::Sha256,
        digest,
        parent_digest.map(String::from),
    ))
}

/// Measure a raw byte slice and produce a [`MeasurementRecord`].
/// Used for opaque blobs (memory chunks, device state segments).
pub fn measure_raw(
    object_type: MeasuredObjectType,
    object_id: impl Into<String>,
    bytes: &[u8],
    parent_digest: Option<&str>,
) -> MeasurementRecord {
    let mut buf = bytes.to_vec();
    if let Some(pd) = parent_digest {
        buf.extend_from_slice(pd.as_bytes());
    }
    let digest = format_sha256(&buf);
    MeasurementRecord::new(
        object_type,
        object_id,
        CanonicalizationMethod::RawBytes,
        DigestAlgorithm::Sha256,
        digest,
        parent_digest.map(String::from),
    )
}

// ----------------------------------------------------------------
// Input-log chain helpers
// ----------------------------------------------------------------

use super::measurement::InputLogChainEntry;

/// Compute the running digest for the next entry in an input-log
/// hash chain.  The running digest is:
///
/// ```text
/// H(previous_running_digest || entry_content_bytes)
/// ```
///
/// For the first entry, pass `previous_running_digest` as an
/// all-zeros hex string.
pub fn extend_input_log_chain(
    sequence: u64,
    previous_running_digest: &str,
    entry_bytes: &[u8],
) -> InputLogChainEntry {
    let mut buf = Vec::with_capacity(
        previous_running_digest.len() + entry_bytes.len(),
    );
    buf.extend_from_slice(previous_running_digest.as_bytes());
    buf.extend_from_slice(entry_bytes);
    let digest = format_sha256(&buf);
    InputLogChainEntry {
        sequence,
        running_digest: digest,
        digest_algorithm: DigestAlgorithm::Sha256,
    }
}

/// The initial "previous running digest" for the first entry in
/// an input-log hash chain: 64 hex zeros (the hex representation
/// of a 32-byte all-zeros SHA-256 "seed").
pub const INPUT_LOG_CHAIN_SEED: &str =
    "sha256:0000000000000000000000000000000000000000000000000000000000000000";

// ----------------------------------------------------------------
// Tests
// ----------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_json_sorts_keys() {
        let obj = serde_json::json!({
            "z_key": 1,
            "a_key": 2,
            "m_key": {"z_inner": true, "a_inner": false}
        });
        let bytes = canonical_json(&obj).unwrap();
        let s = String::from_utf8(bytes).unwrap();
        assert!(s.find("a_key").unwrap() < s.find("m_key").unwrap());
        assert!(s.find("m_key").unwrap() < s.find("z_key").unwrap());
        assert!(s.find("a_inner").unwrap() < s.find("z_inner").unwrap());
    }

    #[test]
    fn canonical_json_is_deterministic() {
        let obj = serde_json::json!({"b": 2, "a": 1});
        let b1 = canonical_json(&obj).unwrap();
        let b2 = canonical_json(&obj).unwrap();
        assert_eq!(b1, b2);
    }

    #[test]
    fn digest_json_produces_sha256_prefix() {
        let obj = serde_json::json!({"hello": "world"});
        let d = digest_json(&obj).unwrap();
        assert!(d.starts_with("sha256:"));
        assert_eq!(d.len(), "sha256:".len() + 64);
    }

    #[test]
    fn digest_raw_produces_valid_prefix() {
        let d = digest_raw(b"test bytes");
        // Default is BLAKE3 unless V86_DIGEST_ALGORITHM overrides.
        assert!(
            d.starts_with("sha256:") || d.starts_with("blake3:"),
            "unexpected prefix: {}", d,
        );
    }

    #[test]
    fn digest_raw_is_stable() {
        let d1 = digest_raw(b"hello");
        let d2 = digest_raw(b"hello");
        assert_eq!(d1, d2);
        let d3 = digest_raw(b"world");
        assert_ne!(d1, d3);
    }

    #[test]
    fn measure_json_chain_root_has_no_parent() {
        let obj = serde_json::json!({"machine_id": "m0"});
        let rec = measure_json(
            MeasuredObjectType::Specification,
            "m0",
            &obj,
            None,
        )
        .unwrap();
        assert!(rec.is_chain_root());
        assert_eq!(rec.object_type, MeasuredObjectType::Specification);
        assert!(rec.digest.starts_with("sha256:"));
    }

    #[test]
    fn measure_json_child_carries_parent() {
        let spec = serde_json::json!({"machine_id": "m0"});
        let spec_rec = measure_json(
            MeasuredObjectType::Specification,
            "m0",
            &spec,
            None,
        )
        .unwrap();

        let manifest = serde_json::json!({"machine_id": "m0", "version": 1});
        let man_rec = measure_json(
            MeasuredObjectType::Manifest,
            "m0",
            &manifest,
            Some(&spec_rec.digest),
        )
        .unwrap();
        assert!(!man_rec.is_chain_root());
        assert_eq!(
            man_rec.parent_digest_ref.as_deref(),
            Some(spec_rec.digest.as_str()),
        );
    }

    #[test]
    fn parent_digest_changes_measurement() {
        let obj = serde_json::json!({"x": 1});
        let a = measure_json(
            MeasuredObjectType::Manifest,
            "m0",
            &obj,
            Some("sha256:parent-a"),
        )
        .unwrap();
        let b = measure_json(
            MeasuredObjectType::Manifest,
            "m0",
            &obj,
            Some("sha256:parent-b"),
        )
        .unwrap();
        assert_ne!(a.digest, b.digest);
    }

    #[test]
    fn measure_raw_works() {
        let rec = measure_raw(
            MeasuredObjectType::BootReady,
            "snap-1",
            b"raw cpu state",
            Some("sha256:parent"),
        );
        assert!(!rec.is_chain_root());
        assert_eq!(
            rec.canonicalization,
            CanonicalizationMethod::RawBytes,
        );
    }

    #[test]
    fn extend_input_log_chain_from_seed() {
        let entry = extend_input_log_chain(
            0,
            INPUT_LOG_CHAIN_SEED,
            b"first event",
        );
        assert_eq!(entry.sequence, 0);
        assert!(entry.running_digest.starts_with("sha256:"));
    }

    #[test]
    fn input_log_chain_extends_deterministically() {
        let e0 = extend_input_log_chain(
            0,
            INPUT_LOG_CHAIN_SEED,
            b"event-0",
        );
        let e1 = extend_input_log_chain(
            1,
            &e0.running_digest,
            b"event-1",
        );
        assert_ne!(e0.running_digest, e1.running_digest);

        let e1_again = extend_input_log_chain(
            1,
            &e0.running_digest,
            b"event-1",
        );
        assert_eq!(e1.running_digest, e1_again.running_digest);
    }

    #[test]
    fn input_log_chain_different_content_diverges() {
        let e_a = extend_input_log_chain(
            0,
            INPUT_LOG_CHAIN_SEED,
            b"event-a",
        );
        let e_b = extend_input_log_chain(
            0,
            INPUT_LOG_CHAIN_SEED,
            b"event-b",
        );
        assert_ne!(e_a.running_digest, e_b.running_digest);
    }
}
