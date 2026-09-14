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
//!   "body":           bstr,   ; base64-encoded Rekor entry body (the
//!                             ; RFC 6962 leaf-hash input; hash is
//!                             ; SHA-256(0x00 || body))
//!   "inclusionProof": {
//!       "logIndex":  int,     ; MUST equal outer logIndex
//!       "treeSize":  int,     ; size of the tree at the time of proof
//!       "rootHash":  tstr,    ; hex-encoded 32-byte SHA-256
//!       "hashes":    [tstr],  ; audit path, ordered leaf→root; hex
//!       "checkpoint": tstr,   ; optional Rekor signed checkpoint
//!   },
//! }
//! ```

use ciborium::value::Value as CborValue;
use sha2::{Digest, Sha256};

/// Fields the verifier uses from a `rekor-inclusion` evidence entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RekorInclusion {
    pub log_id: String,
    pub log_index: i64,
    pub integrated_time: i64,
    /// Raw body bytes as they arrived on the wire. Rekor serialises
    /// the canonical-JSON entry body as base64, so these bytes ARE
    /// the base64 characters (that is what the RFC 6962 leaf hash
    /// covers).
    pub body: Vec<u8>,
    /// Full inclusion proof, when the entry carried one. Rekor
    /// deployments that queue signing MAY return an entry without
    /// a proof; producers reproduce that by omitting the key.
    pub inclusion_proof: Option<InclusionProof>,
}

impl RekorInclusion {
    /// Backwards-compat accessor kept so callers of the pre-hardening
    /// MVP (which only exposed a boolean) do not silently break.
    pub fn has_inclusion_proof(&self) -> bool {
        self.inclusion_proof.is_some()
    }
}

/// RFC 6962 §2.1 inclusion proof: enough information to reconstruct
/// the Merkle root from a leaf hash + a leaf index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InclusionProof {
    /// Leaf index in the tree at the time the proof was minted.
    /// Rekor requires this equal the outer `logIndex`.
    pub log_index: i64,
    /// Size of the tree at the time the proof was minted.
    pub tree_size: i64,
    /// Expected root, 32-byte SHA-256 rendered as lower-case hex.
    pub root_hash_hex: String,
    /// Audit path, ordered from the leaf-adjacent sibling towards
    /// the root. Hex-encoded 32-byte SHA-256 values.
    pub hashes_hex: Vec<String>,
    /// Optional signed checkpoint (Rekor-operator-signed note). The
    /// MVP records it but does not verify the signature; a
    /// checkpoint-witness verification pass is a further hardening.
    pub checkpoint: Option<String>,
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
    let mut body: Option<Vec<u8>> = None;
    let mut inclusion_proof: Option<InclusionProof> = None;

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
            "body" => match v {
                CborValue::Bytes(b) => body = Some(b),
                CborValue::Text(s) => body = Some(s.into_bytes()),
                other => {
                    return Err(format!("body must be bstr or tstr, got {other:?}"))
                }
            },
            "inclusionProof" => match v {
                CborValue::Map(m) => {
                    inclusion_proof = Some(decode_inclusion_proof(&m)?);
                }
                other => {
                    return Err(format!(
                        "inclusionProof must be a map, got {other:?}"
                    ))
                }
            },
            _ => {}
        }
    }

    let log_id = log_id.ok_or_else(|| "rekor-inclusion missing logID".to_string())?;

    Ok(RekorInclusion {
        log_id,
        log_index: log_index.unwrap_or(0),
        integrated_time: integrated_time.unwrap_or(0),
        body: body.unwrap_or_default(),
        inclusion_proof,
    })
}

fn decode_inclusion_proof(
    entries: &[(CborValue, CborValue)],
) -> Result<InclusionProof, String> {
    let mut log_index: Option<i64> = None;
    let mut tree_size: Option<i64> = None;
    let mut root_hash: Option<String> = None;
    let mut hashes: Vec<String> = Vec::new();
    let mut checkpoint: Option<String> = None;

    for (k, v) in entries {
        let key = match k {
            CborValue::Text(s) => s.as_str(),
            _ => continue,
        };
        match key {
            "logIndex" => log_index = cbor_int_to_i64(v),
            "treeSize" => tree_size = cbor_int_to_i64(v),
            "rootHash" => match v {
                CborValue::Text(s) => root_hash = Some(s.clone()),
                other => {
                    return Err(format!(
                        "inclusionProof.rootHash must be tstr, got {other:?}"
                    ))
                }
            },
            "hashes" => match v {
                CborValue::Array(items) => {
                    for item in items {
                        match item {
                            CborValue::Text(s) => hashes.push(s.clone()),
                            other => {
                                return Err(format!(
                                    "inclusionProof.hashes[] must be tstr, got {other:?}"
                                ))
                            }
                        }
                    }
                }
                other => {
                    return Err(format!(
                        "inclusionProof.hashes must be an array, got {other:?}"
                    ))
                }
            },
            "checkpoint" => {
                if let CborValue::Text(s) = v {
                    checkpoint = Some(s.clone());
                }
            }
            _ => {}
        }
    }

    Ok(InclusionProof {
        log_index: log_index
            .ok_or_else(|| "inclusionProof missing logIndex".to_string())?,
        tree_size: tree_size
            .ok_or_else(|| "inclusionProof missing treeSize".to_string())?,
        root_hash_hex: root_hash
            .ok_or_else(|| "inclusionProof missing rootHash".to_string())?,
        hashes_hex: hashes,
        checkpoint,
    })
}

/// Check whether the parsed inclusion's `log_id` appears in the
/// configured allowlist. Comparison is case-insensitive on the log
/// ID hex — Rekor log IDs are 32-byte SHA-256 fingerprints of the
/// log's public key, conventionally rendered as lower-case hex, but
/// tolerating mixed case avoids operator-config paper cuts.
///
/// The log-ID allowlist is a *transport trust* signal ("this proof
/// was signed by a log we trust"); the cryptographic *inclusion*
/// check is [`verify_inclusion`].
pub fn log_id_allowed(inclusion: &RekorInclusion, allowlist: &[&str]) -> bool {
    let normalised = inclusion.log_id.to_ascii_lowercase();
    allowlist.iter().any(|id| id.eq_ignore_ascii_case(&normalised))
}

/// Verify a Rekor inclusion proof cryptographically per RFC 6962
/// §2.1.1. Reconstructs the Merkle root from `body` + the audit path
/// and compares against `inclusion_proof.root_hash_hex`.
///
/// Preconditions the caller enforces:
/// - The parsed inclusion has a proof (this function is only called
///   when `inclusion_proof` is `Some`).
/// - `log_id` was already checked against the operator allowlist.
///
/// A successful result means the leaf's body ID was really included
/// in a tree whose root hashes to the value the log signed. A
/// hardened verifier would also verify the signed `checkpoint` note
/// against the Rekor operator's public key; that is a further
/// hardening TODO — the root anchor here is the configured trust in
/// the `log_id` allowlist plus this Merkle path.
pub fn verify_inclusion(
    body: &[u8],
    proof: &InclusionProof,
) -> Result<(), String> {
    if proof.tree_size < 1 {
        return Err(format!(
            "inclusionProof.treeSize must be >= 1, got {}",
            proof.tree_size
        ));
    }
    if proof.log_index < 0 || proof.log_index >= proof.tree_size {
        return Err(format!(
            "inclusionProof.logIndex {} out of range [0, {})",
            proof.log_index, proof.tree_size
        ));
    }

    // RFC 6962 §2.1: MTH_leaf(d) = HASH(0x00 || d).
    let mut hash = sha256_prefix(0x00, &[body]);

    // Walk the audit path per RFC 6962 §2.1.1. The two-pointer
    // (fn / sn) reference-implementation formulation handles
    // non-power-of-two tree sizes correctly.
    let mut fn_ = proof.log_index as u64;
    let mut sn = (proof.tree_size - 1) as u64;

    for (i, sibling_hex) in proof.hashes_hex.iter().enumerate() {
        let sibling = hex_decode_32(sibling_hex).map_err(|e| {
            format!("inclusionProof.hashes[{i}] not a valid 32-byte hex: {e}")
        })?;
        if sn == 0 {
            return Err(format!(
                "inclusionProof.hashes has {} entries but tree state exhausted at index {i}",
                proof.hashes_hex.len()
            ));
        }
        if (fn_ & 1) == 1 || fn_ == sn {
            // Current node is a right child (or the rightmost node
            // at its level): hash sibling on the LEFT.
            hash = sha256_prefix(0x01, &[&sibling, &hash]);
            while (fn_ & 1) == 0 {
                fn_ >>= 1;
                sn >>= 1;
                if sn == 0 {
                    break;
                }
            }
        } else {
            // Current node is a left child: hash sibling on the
            // RIGHT.
            hash = sha256_prefix(0x01, &[&hash, &sibling]);
        }
        fn_ >>= 1;
        sn >>= 1;
    }

    if sn != 0 {
        return Err(format!(
            "inclusionProof.hashes exhausted with tree state fn={fn_}, sn={sn}, expected sn=0"
        ));
    }

    let expected = hex_decode_32(&proof.root_hash_hex).map_err(|e| {
        format!("inclusionProof.rootHash not a valid 32-byte hex: {e}")
    })?;
    if hash != expected {
        return Err(format!(
            "reconstructed Merkle root {} does not match inclusionProof.rootHash {}",
            hex_lower(&hash),
            hex_lower(&expected),
        ));
    }

    Ok(())
}

fn cbor_int_to_i64(v: &CborValue) -> Option<i64> {
    match v {
        CborValue::Integer(i) => i64::try_from(*i).ok(),
        _ => None,
    }
}

fn sha256_prefix(prefix: u8, parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update([prefix]);
    for p in parts {
        h.update(p);
    }
    h.finalize().into()
}

fn hex_decode_32(s: &str) -> Result<[u8; 32], String> {
    if s.len() != 64 {
        return Err(format!("expected 64 hex chars, got {}", s.len()));
    }
    let mut out = [0u8; 32];
    for (i, chunk) in s.as_bytes().chunks(2).enumerate() {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(c: u8) -> Result<u8, String> {
    match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        b'A'..=b'F' => Ok(c - b'A' + 10),
        other => Err(format!("non-hex byte: {other:#x}")),
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const CHARS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(CHARS[(b >> 4) as usize] as char);
        s.push(CHARS[(b & 0x0f) as usize] as char);
    }
    s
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
            let ip = CborValue::Map(vec![
                (
                    CborValue::Text("logIndex".to_string()),
                    CborValue::Integer(42i64.into()),
                ),
                (
                    CborValue::Text("treeSize".to_string()),
                    CborValue::Integer(100i64.into()),
                ),
                (
                    CborValue::Text("rootHash".to_string()),
                    CborValue::Text("deadbeef".repeat(8)),
                ),
                (
                    CborValue::Text("hashes".to_string()),
                    CborValue::Array(vec![]),
                ),
            ]);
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
        assert_eq!(out.body, b"body");
        let proof = out.inclusion_proof.as_ref().expect("proof present");
        assert_eq!(proof.log_index, 42);
        assert_eq!(proof.tree_size, 100);
        assert_eq!(proof.hashes_hex.len(), 0);
    }

    #[test]
    fn decodes_without_inclusion_proof() {
        let bytes = encode(&sample_map(false));
        let out = decode(&bytes).expect("decode");
        assert!(out.inclusion_proof.is_none());
        assert!(!out.has_inclusion_proof());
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
            body: Vec::new(),
            inclusion_proof: None,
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
            body: Vec::new(),
            inclusion_proof: None,
        };
        assert!(!log_id_allowed(&inc, &[]));
    }

    // ─── Merkle-proof verification tests ────────────────────────
    //
    // Small hand-built trees exercise every branch of the two-pointer
    // walk. Each test synthesises the tree from raw leaf bytes and
    // computes the root by an independent path, so we're testing the
    // verifier against ground truth rather than a fixture generated
    // by the verifier itself.

    fn leaf_hash(body: &[u8]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update([0x00]);
        h.update(body);
        h.finalize().into()
    }

    fn node_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update([0x01]);
        h.update(left);
        h.update(right);
        h.finalize().into()
    }

    #[test]
    fn verify_inclusion_size_one_tree() {
        // Single-leaf tree: root == leaf hash, empty audit path.
        let body = b"only leaf";
        let root = leaf_hash(body);
        let proof = InclusionProof {
            log_index: 0,
            tree_size: 1,
            root_hash_hex: hex_lower(&root),
            hashes_hex: Vec::new(),
            checkpoint: None,
        };
        verify_inclusion(body, &proof).expect("single-leaf verifies");
    }

    #[test]
    fn verify_inclusion_size_two_tree_left_leaf() {
        // Two leaves: root = HASH(0x01 || L(0) || L(1)); audit path
        // for index 0 is [L(1)].
        let b0 = b"leaf 0";
        let b1 = b"leaf 1";
        let l0 = leaf_hash(b0);
        let l1 = leaf_hash(b1);
        let root = node_hash(&l0, &l1);
        let proof = InclusionProof {
            log_index: 0,
            tree_size: 2,
            root_hash_hex: hex_lower(&root),
            hashes_hex: vec![hex_lower(&l1)],
            checkpoint: None,
        };
        verify_inclusion(b0, &proof).expect("left leaf verifies");
    }

    #[test]
    fn verify_inclusion_size_two_tree_right_leaf() {
        // Audit path for index 1 is [L(0)].
        let b0 = b"leaf 0";
        let b1 = b"leaf 1";
        let l0 = leaf_hash(b0);
        let l1 = leaf_hash(b1);
        let root = node_hash(&l0, &l1);
        let proof = InclusionProof {
            log_index: 1,
            tree_size: 2,
            root_hash_hex: hex_lower(&root),
            hashes_hex: vec![hex_lower(&l0)],
            checkpoint: None,
        };
        verify_inclusion(b1, &proof).expect("right leaf verifies");
    }

    #[test]
    fn verify_inclusion_size_four_tree_all_positions() {
        // Full balanced tree of 4 leaves:
        //         R = N01 . N23
        //        / \
        //     N01   N23
        //     / \   / \
        //    L0 L1 L2 L3
        //
        // Audit path for each index:
        //   0: [L1, N23]
        //   1: [L0, N23]
        //   2: [L3, N01]
        //   3: [L2, N01]
        let bs = [b"x0", b"x1", b"x2", b"x3"];
        let leaves: Vec<[u8; 32]> = bs.iter().map(|b| leaf_hash(*b)).collect();
        let n01 = node_hash(&leaves[0], &leaves[1]);
        let n23 = node_hash(&leaves[2], &leaves[3]);
        let root = node_hash(&n01, &n23);

        let paths: Vec<Vec<String>> = vec![
            vec![hex_lower(&leaves[1]), hex_lower(&n23)],
            vec![hex_lower(&leaves[0]), hex_lower(&n23)],
            vec![hex_lower(&leaves[3]), hex_lower(&n01)],
            vec![hex_lower(&leaves[2]), hex_lower(&n01)],
        ];

        for (i, path) in paths.into_iter().enumerate() {
            let proof = InclusionProof {
                log_index: i as i64,
                tree_size: 4,
                root_hash_hex: hex_lower(&root),
                hashes_hex: path,
                checkpoint: None,
            };
            verify_inclusion(bs[i], &proof).expect(&format!("leaf {i} verifies"));
        }
    }

    #[test]
    fn verify_inclusion_unbalanced_tree() {
        // RFC 6962 handles non-power-of-two tree sizes by promoting
        // odd-out subtrees. Tree size 3 layout:
        //         R = N01 . L2
        //        / \
        //     N01   L2
        //     / \
        //    L0 L1
        //
        // Audit path for index 2 (the odd-out leaf) is [N01].
        let bs = [b"y0", b"y1", b"y2"];
        let leaves: Vec<[u8; 32]> = bs.iter().map(|b| leaf_hash(*b)).collect();
        let n01 = node_hash(&leaves[0], &leaves[1]);
        let root = node_hash(&n01, &leaves[2]);

        let proof_leaf_2 = InclusionProof {
            log_index: 2,
            tree_size: 3,
            root_hash_hex: hex_lower(&root),
            hashes_hex: vec![hex_lower(&n01)],
            checkpoint: None,
        };
        verify_inclusion(bs[2], &proof_leaf_2)
            .expect("odd-out leaf verifies");

        // Audit path for index 0 is [L1, L2] (the odd-out leaf L2
        // is directly the right sibling at the top level).
        let proof_leaf_0 = InclusionProof {
            log_index: 0,
            tree_size: 3,
            root_hash_hex: hex_lower(&root),
            hashes_hex: vec![hex_lower(&leaves[1]), hex_lower(&leaves[2])],
            checkpoint: None,
        };
        verify_inclusion(bs[0], &proof_leaf_0)
            .expect("balanced left leaf verifies in unbalanced tree");
    }

    #[test]
    fn verify_inclusion_rejects_tampered_body() {
        let b0 = b"leaf 0";
        let b1 = b"leaf 1";
        let l0 = leaf_hash(b0);
        let l1 = leaf_hash(b1);
        let root = node_hash(&l0, &l1);
        let proof = InclusionProof {
            log_index: 0,
            tree_size: 2,
            root_hash_hex: hex_lower(&root),
            hashes_hex: vec![hex_lower(&l1)],
            checkpoint: None,
        };
        let err = verify_inclusion(b"tampered", &proof).expect_err("must fail");
        assert!(err.contains("does not match"), "unexpected error: {err}");
    }

    #[test]
    fn verify_inclusion_rejects_tampered_root() {
        let b0 = b"leaf 0";
        let b1 = b"leaf 1";
        let l0 = leaf_hash(b0);
        let l1 = leaf_hash(b1);
        let proof = InclusionProof {
            log_index: 0,
            tree_size: 2,
            root_hash_hex: "00".repeat(32),
            hashes_hex: vec![hex_lower(&l1)],
            checkpoint: None,
        };
        let _ = l0;
        let err = verify_inclusion(b0, &proof).expect_err("must fail");
        assert!(err.contains("does not match"), "unexpected error: {err}");
    }

    #[test]
    fn verify_inclusion_rejects_wrong_sibling() {
        let b0 = b"leaf 0";
        let b1 = b"leaf 1";
        let l0 = leaf_hash(b0);
        let l1 = leaf_hash(b1);
        let root = node_hash(&l0, &l1);
        let proof = InclusionProof {
            log_index: 0,
            tree_size: 2,
            root_hash_hex: hex_lower(&root),
            hashes_hex: vec!["11".repeat(32)],
            checkpoint: None,
        };
        let err = verify_inclusion(b0, &proof).expect_err("must fail");
        assert!(err.contains("does not match"), "unexpected error: {err}");
    }

    #[test]
    fn verify_inclusion_rejects_out_of_range_index() {
        let proof = InclusionProof {
            log_index: 5,
            tree_size: 2,
            root_hash_hex: "aa".repeat(32),
            hashes_hex: vec![],
            checkpoint: None,
        };
        let err = verify_inclusion(b"x", &proof).expect_err("must fail");
        assert!(err.contains("out of range"), "unexpected error: {err}");
    }

    #[test]
    fn verify_inclusion_rejects_zero_tree_size() {
        let proof = InclusionProof {
            log_index: 0,
            tree_size: 0,
            root_hash_hex: "aa".repeat(32),
            hashes_hex: vec![],
            checkpoint: None,
        };
        let err = verify_inclusion(b"x", &proof).expect_err("must fail");
        assert!(err.contains("treeSize"), "unexpected error: {err}");
    }

    #[test]
    fn verify_inclusion_rejects_wrong_hex_length() {
        // Tree size 1 skips the audit-path walk entirely, so the
        // failure surfaces cleanly at the rootHash hex-decode step.
        let proof = InclusionProof {
            log_index: 0,
            tree_size: 1,
            root_hash_hex: "aa".to_string(), // way too short
            hashes_hex: vec![],
            checkpoint: None,
        };
        let err = verify_inclusion(b"x", &proof).expect_err("must fail");
        assert!(err.contains("64 hex chars"), "unexpected: {err}");
    }

    #[test]
    fn verify_inclusion_rejects_wrong_audit_path_hex_length() {
        // A non-empty audit path with a bad hex entry surfaces via
        // the hashes[i] decode error rather than the root check.
        let proof = InclusionProof {
            log_index: 0,
            tree_size: 2,
            root_hash_hex: "bb".repeat(32),
            hashes_hex: vec!["cc".to_string()], // way too short
            checkpoint: None,
        };
        let err = verify_inclusion(b"x", &proof).expect_err("must fail");
        assert!(err.contains("hashes[0]"), "unexpected: {err}");
    }
}
