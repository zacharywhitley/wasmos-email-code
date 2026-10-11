//! Two-pass canonical CBOR encoder.
//!
//! [`canonicalize`] is the entry point every caller uses.
//! [`canonicalize_value`] exposes the intermediate normalized
//! [`ciborium::Value`] for callers doing multi-graph work that
//! wants to inspect the pre-encoding shape.

use ciborium::Value;
use serde::{de::DeserializeOwned, Serialize};

/// Failure modes for canonical encoding + decoding.
#[derive(Debug)]
#[non_exhaustive]
pub enum CanonicalError {
    /// The serde surface being encoded produced a type ciborium
    /// couldn't convert.  Wraps the ciborium error verbatim.
    Serialize(ciborium::value::Error),
    /// Post-normalization re-encoding failed.  Wraps the
    /// ciborium error verbatim.
    ReEncode(ciborium::ser::Error<std::io::Error>),
    /// The bytes handed to [`decode`] weren't well-formed CBOR
    /// or didn't shape-match the target type.
    Decode(ciborium::de::Error<std::io::Error>),
}

impl core::fmt::Display for CanonicalError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            CanonicalError::Serialize(e) => write!(f, "serialize to CBOR value failed: {e}"),
            CanonicalError::ReEncode(e) => write!(f, "re-encode of canonical value failed: {e}"),
            CanonicalError::Decode(e) => write!(f, "decode of canonical bytes failed: {e}"),
        }
    }
}

impl std::error::Error for CanonicalError {}

/// Serialize `value` to canonical CBOR bytes.
///
/// The result is byte-stable across:
///
/// - Field declaration order in the source struct.
/// - Map insertion order in a `HashMap` / `BTreeMap`.
/// - Whitespace / formatting variations in the original
///   manifest.
///
/// Two graphs whose in-memory contents agree hash to the same
/// bytes; two graphs that differ produce different bytes.
pub fn canonicalize<T: Serialize>(value: &T) -> Result<Vec<u8>, CanonicalError> {
    let raw = Value::serialized(value).map_err(CanonicalError::Serialize)?;
    let canonical = canonicalize_value(raw);
    let mut out = Vec::with_capacity(128);
    ciborium::ser::into_writer(&canonical, &mut out).map_err(CanonicalError::ReEncode)?;
    Ok(out)
}

/// Decode canonical CBOR bytes back into a value of type `T`.
///
/// The bytes MUST be a valid canonical CBOR encoding — either
/// produced by [`canonicalize`] or by another encoder emitting
/// RFC 8949 §4.2.1 canonical form.  Non-canonical CBOR (e.g.
/// indefinite-length encoding) may still decode; the resulting
/// value is correct but downstream `canonicalize` on the decoded
/// value normalizes.
///
/// This closes the round-trip loop: for every graph `g`,
/// `decode(canonicalize(&g))?` produces a value equal to `g`.
pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, CanonicalError> {
    ciborium::de::from_reader(bytes).map_err(CanonicalError::Decode)
}

/// Recursively normalize a [`Value`] tree so every map's entries
/// are in RFC 8949 §4.2.1 Length-First canonical key order.
///
/// Length-First rule: shorter encoded key comes first; ties
/// broken by lexicographic byte order.  Applied recursively so
/// nested maps also normalize.
pub fn canonicalize_value(value: Value) -> Value {
    match value {
        Value::Map(entries) => {
            let mut normalized: Vec<(Value, Value)> = entries
                .into_iter()
                .map(|(k, v)| (canonicalize_value(k), canonicalize_value(v)))
                .collect();
            normalized.sort_by(|a, b| key_order(&a.0, &b.0));
            Value::Map(normalized)
        }
        Value::Array(items) => {
            Value::Array(items.into_iter().map(canonicalize_value).collect())
        }
        Value::Tag(tag, inner) => Value::Tag(tag, Box::new(canonicalize_value(*inner))),
        other => other,
    }
}

/// RFC 8949 §4.2.1 canonical key ordering.
///
/// Serializes each key to CBOR bytes and compares length-first,
/// then lexicographic.  Two keys serializing to identical bytes
/// are equal, preserving insertion order.
fn key_order(a: &Value, b: &Value) -> std::cmp::Ordering {
    let a_bytes = encode_key(a);
    let b_bytes = encode_key(b);
    match a_bytes.len().cmp(&b_bytes.len()) {
        std::cmp::Ordering::Equal => a_bytes.cmp(&b_bytes),
        other => other,
    }
}

fn encode_key(value: &Value) -> Vec<u8> {
    let mut buf = Vec::with_capacity(32);
    // Best-effort: any failure here means we can't compare keys,
    // which is a programmer error (ciborium serialize can only
    // fail on IO errors and our writer is a Vec).  Fall back to
    // an empty buffer so the sort still runs deterministically.
    let _ = ciborium::ser::into_writer(value, &mut buf);
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    #[derive(Serialize)]
    struct Alphabetical {
        alpha: u32,
        beta: u32,
        gamma: u32,
    }

    #[derive(Serialize)]
    struct ReversedFields {
        gamma: u32,
        beta: u32,
        alpha: u32,
    }

    #[test]
    fn field_declaration_order_does_not_change_canonical_bytes() {
        let a = Alphabetical { alpha: 1, beta: 2, gamma: 3 };
        let b = ReversedFields { alpha: 1, beta: 2, gamma: 3 };
        let a_bytes = canonicalize(&a).unwrap();
        let b_bytes = canonicalize(&b).unwrap();
        assert_eq!(a_bytes, b_bytes);
    }

    #[test]
    fn different_content_produces_different_bytes() {
        let a = Alphabetical { alpha: 1, beta: 2, gamma: 3 };
        let b = Alphabetical { alpha: 1, beta: 2, gamma: 4 };
        assert_ne!(canonicalize(&a).unwrap(), canonicalize(&b).unwrap());
    }

    #[test]
    fn nested_map_keys_are_normalized_recursively() {
        use std::collections::BTreeMap;
        // Two shapes where outer + inner map insertion orders
        // differ, but content agrees — should hash-equal.
        #[derive(Serialize)]
        struct Wrap {
            inner: BTreeMap<String, u32>,
            note: String,
        }
        let mut a_inner = BTreeMap::new();
        a_inner.insert("zebra".into(), 26u32);
        a_inner.insert("alpha".into(), 1u32);
        let a = Wrap { inner: a_inner, note: "hi".into() };

        // Reversed inner insertion + declaration.
        #[derive(Serialize)]
        struct WrapB {
            note: String,
            inner: BTreeMap<String, u32>,
        }
        let mut b_inner = BTreeMap::new();
        b_inner.insert("alpha".into(), 1u32);
        b_inner.insert("zebra".into(), 26u32);
        let b = WrapB { note: "hi".into(), inner: b_inner };

        assert_eq!(canonicalize(&a).unwrap(), canonicalize(&b).unwrap());
    }

    #[test]
    fn empty_map_encodes_to_stable_bytes() {
        #[derive(Serialize)]
        struct Empty {}
        let bytes = canonicalize(&Empty {}).unwrap();
        // A single-byte map header (0xa0 = definite-length map,
        // 0 entries) is what canonical CBOR should produce.
        assert_eq!(bytes, vec![0xa0]);
    }

    #[test]
    fn nested_arrays_are_preserved_but_not_reordered() {
        // Array order is meaningful and MUST NOT be sorted —
        // only map keys are normalized.
        let ordered = vec![3u32, 1u32, 2u32];
        let reversed = vec![2u32, 1u32, 3u32];
        assert_ne!(
            canonicalize(&ordered).unwrap(),
            canonicalize(&reversed).unwrap(),
            "array order is semantic — canonicalize must preserve it",
        );
    }

    // Stale: `cognition_pipeline_validate::{Edge, Node, PipelineGraph}`
    // was removed when the pipeline model refactored to TypedPlan
    // (wraps wasmos-compose PlanV1 + side-table hashmaps).
    // Rewrite pending: exercise canonicalize/decode round-trip
    // against a real TypedPlan built from a small PlanV1 fixture.
    #[cfg(any())]
    #[test]
    fn real_pipeline_graph_round_trips() {
        use cognition_pipeline_diagnostics::PortRef;
        use cognition_pipeline_types::{EdgeMode, TypeTag};
        use cognition_pipeline_validate::{Edge, Node, PipelineGraph};

        let image = TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", "image");
        let graph = PipelineGraph {
            execution_mode: Default::default(),
            granted_capabilities: Vec::new(),
            determinism: Default::default(),
            trust_floor: Default::default(),
            nodes: vec![
                Node { id: "src".into(), component: "cognition:decode".into(), lifecycle: Default::default(), determinism: Default::default(), hint: Default::default() },
                Node { id: "dst".into(), component: "cognition:sink".into(), lifecycle: Default::default(), determinism: Default::default(), hint: Default::default() },
            ],
            edges: vec![Edge {
                source: PortRef::new("src", "out", image.clone()),
                target: PortRef::new("dst", "in", image),
                mode: EdgeMode::Value,
                queue: None,
            }],
        };
        let bytes = canonicalize(&graph).expect("must canonicalize a real graph");
        assert!(!bytes.is_empty());

        // Building the same graph twice → identical bytes.
        let image_b = TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", "image");
        let graph_b = PipelineGraph {
            execution_mode: Default::default(),
            granted_capabilities: Vec::new(),
            determinism: Default::default(),
            trust_floor: Default::default(),
            nodes: vec![
                Node { id: "src".into(), component: "cognition:decode".into(), lifecycle: Default::default(), determinism: Default::default(), hint: Default::default() },
                Node { id: "dst".into(), component: "cognition:sink".into(), lifecycle: Default::default(), determinism: Default::default(), hint: Default::default() },
            ],
            edges: vec![Edge {
                source: PortRef::new("src", "out", image_b.clone()),
                target: PortRef::new("dst", "in", image_b),
                mode: EdgeMode::Value,
                queue: None,
            }],
        };
        assert_eq!(bytes, canonicalize(&graph_b).unwrap());
    }

    #[test]
    fn decode_round_trips_primitive_value() {
        #[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
        struct Simple {
            name: String,
            count: u32,
            tags: Vec<String>,
        }
        let original = Simple {
            name: "alpha".into(),
            count: 42,
            tags: vec!["a".into(), "b".into()],
        };
        let bytes = canonicalize(&original).unwrap();
        let round_tripped: Simple = decode(&bytes).unwrap();
        assert_eq!(original, round_tripped);
    }

    // Stale — same reason as `real_pipeline_graph_round_trips` above.
    #[cfg(any())]
    #[test]
    fn decode_round_trips_pipeline_graph() {
        use cognition_pipeline_diagnostics::PortRef;
        use cognition_pipeline_types::{EdgeMode, QueueConfig, QueuePolicy, TypeTag};
        use cognition_pipeline_validate::{Edge, Node, PipelineGraph};

        let image = TypeTag::new("tegmentum:cognition-vision@1.0.0", "types", "image");
        let graph = PipelineGraph {
            execution_mode: Default::default(),
            granted_capabilities: Vec::new(),
            determinism: Default::default(),
            trust_floor: Default::default(),
            nodes: vec![
                Node { id: "src".into(), component: "cognition:decode".into(), lifecycle: Default::default(), determinism: Default::default(), hint: Default::default() },
                Node { id: "dst".into(), component: "cognition:sink".into(), lifecycle: Default::default(), determinism: Default::default(), hint: Default::default() },
            ],
            edges: vec![Edge {
                source: PortRef::new("src", "out", image.clone()),
                target: PortRef::new("dst", "in", image),
                mode: EdgeMode::Stream,
                queue: Some(QueueConfig { capacity: 4, policy: QueuePolicy::LatestOnly }),
            }],
        };
        let bytes = canonicalize(&graph).unwrap();
        let round_tripped: PipelineGraph = decode(&bytes).unwrap();
        assert_eq!(graph, round_tripped);

        // Idempotence: encoding the decoded graph yields
        // identical bytes.
        let re_encoded = canonicalize(&round_tripped).unwrap();
        assert_eq!(bytes, re_encoded);
    }

    #[test]
    fn decode_rejects_garbage() {
        let result: Result<u32, _> = decode(&[0xff, 0xff, 0xff]);
        assert!(result.is_err());
    }
}
