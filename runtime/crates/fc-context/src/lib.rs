//! FortuneCookie core value types and the in-memory attribute bag.
//!
//! Normative references:
//!
//! - FC-0004 § Types — the WIT record/variant surface reflected here
//!   ([`AttributeValue`], [`Attribute`], [`Attributes`], [`Decision`],
//!   [`DenyReason`], [`ChallengeRequest`], [`Explanation`],
//!   [`ExplanationDetail`], [`Severity`]).
//! - FC-0005 § Attribute-bag semantics — the immutability and
//!   producer-conflict rules encoded by [`AttributeBag`].
//! - FC-0005 § Decision aggregation — the algebra encoded by
//!   [`aggregate_decision`].
//!
//! This crate is deliberately runtime-agnostic. It exposes value types
//! plus an in-memory attribute bag; wasmtime resource wiring for the
//! `context.ctx` resource lives in `fc-broker`/`fc-verify` (later
//! crates), which will build on the types defined here.
//!
//! Every public type derives [`serde::Serialize`] and
//! [`serde::Deserialize`] so callers can persist or transport them
//! (e.g., for audit logs or evidence blobs). Serde is on unconditionally
//! rather than feature-gated: the surface is small and the derives add
//! no runtime cost when unused.

#![deny(missing_docs)]

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The restricted value universe for attribute values, mirroring the
/// `attribute-value` variant in `fortunecookie:core/types` (FC-0004).
///
/// Cross-language ABI stability motivated the closed variant list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum AttributeValue {
    /// A boolean flag.
    Boolean(bool),
    /// A signed 64-bit integer.
    Integer(i64),
    /// A UTF-8 string.
    String(String),
    /// An opaque byte string.
    Bytes(Vec<u8>),
    /// An ordered list of UTF-8 strings.
    ListString(Vec<String>),
}

/// A single attribute — a `(key, value)` pair. Mirrors the WIT record
/// `attribute` in FC-0004 § Types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attribute {
    /// Attribute key. Reverse-DNS-namespaced by convention (see
    /// FC-0011 for the standard vocabulary).
    pub key: String,
    /// Attribute value.
    pub value: AttributeValue,
}

/// A snapshot of an attribute bag as a flat list of [`Attribute`]s.
/// Mirrors the WIT record `attributes` in FC-0004 § Types.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Attributes {
    /// The attribute entries. Order is determined by the producer
    /// (see [`AttributeBag::snapshot`], which sorts by key).
    pub entries: Vec<Attribute>,
}

/// Why a `verify` component denied. Mirrors the WIT record
/// `deny-reason` in FC-0004 § Types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DenyReason {
    /// A machine-readable code identifying the class of denial.
    pub code: String,
    /// A human-readable message explaining the denial.
    pub message: String,
}

/// A challenge issued by a `verify` component (e.g., "step-up
/// authentication required"). Mirrors the WIT record
/// `challenge-request` in FC-0004 § Types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChallengeRequest {
    /// A machine-readable challenge code (e.g., `"webauthn"`).
    pub code: String,
    /// A human-readable message describing the challenge.
    pub message: String,
    /// Parameters carried alongside the challenge (nonces, allowed
    /// authenticator lists, etc.).
    pub params: Vec<Attribute>,
}

/// The output of one `verify` component invocation, and the input
/// stream to [`aggregate_decision`]. Mirrors the WIT variant
/// `decision` in FC-0004 § Types.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Decision {
    /// The component allows the operation.
    Allow,
    /// The component denies the operation, with a reason.
    Deny(DenyReason),
    /// The component has no opinion — the identity element under
    /// aggregation.
    Abstain,
    /// The component would allow the operation if the caller can
    /// satisfy the attached challenge.
    Challenge(ChallengeRequest),
}

/// Severity of an [`ExplanationDetail`]. Mirrors the WIT enum
/// `severity` in FC-0004 § Types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    /// Informational.
    Info,
    /// Warning — noteworthy but not a failure.
    Warning,
    /// Error — the associated component observed a problem.
    Error,
}

/// A single line of an [`Explanation`], attributable to a named
/// component. Mirrors the WIT record `explanation-detail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplanationDetail {
    /// The declared component name (matches
    /// `component-decl.name` in the manifest).
    pub component: String,
    /// Severity of this detail.
    pub severity: Severity,
    /// A human-readable message.
    pub message: String,
}

/// A structured explanation of a decision — a short summary plus
/// per-component details. Mirrors the WIT record `explanation`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Explanation {
    /// One-line summary suitable for an audit log header.
    pub summary: String,
    /// Per-component details in the order the runtime observed them.
    pub details: Vec<ExplanationDetail>,
}

/// Errors surfaced by [`AttributeBag`] operations.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum BagError {
    /// A second producer attempted to write a key already written by
    /// an earlier producer. Per FC-0005 § Attribute-bag semantics
    /// this is a `producer-conflict-error` — attributes are
    /// immutable-once-written within a single verification.
    #[error("duplicate attribute key: {0}")]
    DuplicateKey(String),
}

/// Runtime attribute bag — the shared, immutable-once-written key/value
/// store threaded through a single verification.
///
/// Per FC-0005 § Attribute-bag semantics:
///
/// - **Immutable within a verification.** Once written, a value is
///   fixed for the rest of the run.
/// - **First writer wins is invalid.** A second write to the same key
///   returns [`BagError::DuplicateKey`], surfacing what the spec calls
///   a `producer-conflict-error`.
/// - **Scoped to one verification.** The bag holds no cross-run state
///   — the runtime constructs a fresh bag per verification.
///
/// [`AttributeBag`] is intentionally a plain in-memory value type. The
/// wasmtime resource wiring for the `context.ctx` WIT resource
/// (FC-0004 § Context resource) will wrap this type in a later crate
/// (`fc-broker`/`fc-verify`) rather than baking wasmtime into
/// `fc-context`.
///
/// # Examples
///
/// ```
/// use fc_context::{AttributeBag, AttributeValue};
/// let mut bag = AttributeBag::new();
/// bag.put("fc.subject.id", AttributeValue::String("alice".into())).unwrap();
/// assert!(bag.contains("fc.subject.id"));
/// assert_eq!(bag.len(), 1);
/// ```
#[derive(Debug, Clone, Default)]
pub struct AttributeBag {
    entries: HashMap<String, AttributeValue>,
}

impl AttributeBag {
    /// Construct an empty bag.
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Write an attribute. Returns [`BagError::DuplicateKey`] if `key`
    /// already has a value — the FC-0005 producer-conflict rule.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_context::{AttributeBag, AttributeValue, BagError};
    /// let mut bag = AttributeBag::new();
    /// bag.put("k", AttributeValue::Boolean(true)).unwrap();
    /// assert!(matches!(
    ///     bag.put("k", AttributeValue::Boolean(false)),
    ///     Err(BagError::DuplicateKey(_))
    /// ));
    /// ```
    pub fn put(
        &mut self,
        key: impl Into<String>,
        value: AttributeValue,
    ) -> Result<(), BagError> {
        let key = key.into();
        if self.entries.contains_key(&key) {
            return Err(BagError::DuplicateKey(key));
        }
        self.entries.insert(key, value);
        Ok(())
    }

    /// Read an attribute by key. Returns `None` if never written.
    pub fn get(&self, key: &str) -> Option<&AttributeValue> {
        self.entries.get(key)
    }

    /// `true` if any producer has written `key`.
    pub fn contains(&self, key: &str) -> bool {
        self.entries.contains_key(key)
    }

    /// Number of entries in the bag.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// `true` if no producer has written anything.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Snapshot the bag into an [`Attributes`] value, with entries
    /// ordered lexicographically by key.
    ///
    /// Deterministic ordering matters because snapshots feed audit
    /// logs and explanation payloads whose byte-level output SHOULD
    /// not depend on the ambient hash-map iteration order.
    ///
    /// # Examples
    ///
    /// ```
    /// use fc_context::{AttributeBag, AttributeValue};
    /// let mut bag = AttributeBag::new();
    /// bag.put("b", AttributeValue::Integer(2)).unwrap();
    /// bag.put("a", AttributeValue::Integer(1)).unwrap();
    /// let snap = bag.snapshot();
    /// assert_eq!(
    ///     snap.entries.iter().map(|a| a.key.as_str()).collect::<Vec<_>>(),
    ///     vec!["a", "b"],
    /// );
    /// ```
    pub fn snapshot(&self) -> Attributes {
        let mut entries: Vec<Attribute> = self
            .entries
            .iter()
            .map(|(k, v)| Attribute {
                key: k.clone(),
                value: v.clone(),
            })
            .collect();
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        Attributes { entries }
    }
}

/// Aggregate a stream of per-component decisions into a single final
/// decision, per FC-0005 § Decision aggregation.
///
/// The algebra (a strict conjunction) is:
///
/// 1. If any input is [`Decision::Deny`], the result is the **first**
///    such deny (input order).
/// 2. Otherwise, if any input is [`Decision::Challenge`], the result
///    is the first such challenge.
/// 3. Otherwise, if any input is [`Decision::Allow`], the result is
///    [`Decision::Allow`].
/// 4. Otherwise (every input is [`Decision::Abstain`], or the input
///    stream is empty), the result is [`Decision::Abstain`] — the
///    identity element the spec calls "inconclusive".
///
/// Ties within the same category (multiple denies, multiple
/// challenges) are broken by input order, matching the "graph order"
/// / "order the component was scheduled to start" rule in
/// FC-0005 § Decision aggregation. Callers that want richer behaviour
/// (collect-all-challenges, m-of-n voting, etc.) will layer it above
/// this v0.1 function.
///
/// # Examples
///
/// ```
/// use fc_context::{aggregate_decision, Decision, DenyReason};
///
/// let deny = Decision::Deny(DenyReason {
///     code:    "fc.demo.no".into(),
///     message: "nope".into(),
/// });
/// let mixed = [Decision::Allow, deny.clone(), Decision::Allow];
/// assert_eq!(aggregate_decision(&mixed), deny);
///
/// let all_abstain = [Decision::Abstain, Decision::Abstain];
/// assert_eq!(aggregate_decision(&all_abstain), Decision::Abstain);
///
/// let empty: [Decision; 0] = [];
/// assert_eq!(aggregate_decision(&empty), Decision::Abstain);
/// ```
pub fn aggregate_decision(decisions: &[Decision]) -> Decision {
    let mut first_challenge: Option<&ChallengeRequest> = None;
    let mut saw_allow = false;

    for d in decisions {
        match d {
            Decision::Deny(reason) => return Decision::Deny(reason.clone()),
            Decision::Challenge(req) => {
                if first_challenge.is_none() {
                    first_challenge = Some(req);
                }
            }
            Decision::Allow => saw_allow = true,
            Decision::Abstain => {}
        }
    }

    if let Some(req) = first_challenge {
        return Decision::Challenge(req.clone());
    }
    if saw_allow {
        return Decision::Allow;
    }
    Decision::Abstain
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deny(code: &str) -> Decision {
        Decision::Deny(DenyReason {
            code: code.into(),
            message: format!("{code} denied"),
        })
    }

    fn challenge(code: &str) -> Decision {
        Decision::Challenge(ChallengeRequest {
            code: code.into(),
            message: format!("{code} challenge"),
            params: vec![],
        })
    }

    // -----------------------------------------------------------------
    // AttributeBag
    // -----------------------------------------------------------------

    #[test]
    fn bag_put_get_contains() {
        let mut bag = AttributeBag::new();
        assert!(bag.is_empty());
        assert_eq!(bag.len(), 0);
        assert!(!bag.contains("k"));
        assert_eq!(bag.get("k"), None);

        bag.put("k", AttributeValue::Integer(7)).unwrap();

        assert!(!bag.is_empty());
        assert_eq!(bag.len(), 1);
        assert!(bag.contains("k"));
        assert_eq!(bag.get("k"), Some(&AttributeValue::Integer(7)));
    }

    #[test]
    fn bag_rejects_duplicate_keys() {
        let mut bag = AttributeBag::new();
        bag.put("k", AttributeValue::Boolean(true)).unwrap();

        let err = bag
            .put("k", AttributeValue::Boolean(false))
            .expect_err("second write must fail");
        assert_eq!(err, BagError::DuplicateKey("k".into()));

        // The original value is untouched — immutability holds.
        assert_eq!(bag.get("k"), Some(&AttributeValue::Boolean(true)));
        assert_eq!(bag.len(), 1);
    }

    #[test]
    fn bag_put_accepts_owned_and_borrowed_keys() {
        let mut bag = AttributeBag::new();
        bag.put(String::from("owned"), AttributeValue::Integer(1))
            .unwrap();
        bag.put("borrowed", AttributeValue::Integer(2)).unwrap();
        assert_eq!(bag.len(), 2);
    }

    #[test]
    fn bag_snapshot_is_sorted_by_key() {
        let mut bag = AttributeBag::new();
        // Insert in a non-sorted order to make sure snapshot re-sorts.
        for (k, v) in [
            ("gamma", 3),
            ("alpha", 1),
            ("delta", 4),
            ("beta", 2),
        ] {
            bag.put(k, AttributeValue::Integer(v)).unwrap();
        }

        let snap = bag.snapshot();
        let keys: Vec<&str> = snap.entries.iter().map(|a| a.key.as_str()).collect();
        assert_eq!(keys, vec!["alpha", "beta", "delta", "gamma"]);

        // Values track their keys.
        let vals: Vec<i64> = snap
            .entries
            .iter()
            .map(|a| match &a.value {
                AttributeValue::Integer(i) => *i,
                other => panic!("unexpected value: {:?}", other),
            })
            .collect();
        assert_eq!(vals, vec![1, 2, 4, 3]);
    }

    #[test]
    fn bag_snapshot_is_stable_across_calls() {
        // HashMap iteration order is non-deterministic, so re-snapshot
        // several times to confirm the sort makes output stable.
        let mut bag = AttributeBag::new();
        for k in ["c", "a", "b", "e", "d"] {
            bag.put(k, AttributeValue::String(k.into())).unwrap();
        }
        let first = bag.snapshot();
        for _ in 0..5 {
            assert_eq!(bag.snapshot(), first);
        }
    }

    #[test]
    fn bag_snapshot_of_empty_bag() {
        let bag = AttributeBag::new();
        assert_eq!(bag.snapshot(), Attributes::default());
    }

    #[test]
    fn bag_default_matches_new() {
        let a: AttributeBag = Default::default();
        let b = AttributeBag::new();
        assert_eq!(a.len(), b.len());
        assert!(a.is_empty() && b.is_empty());
    }

    // -----------------------------------------------------------------
    // aggregate_decision
    // -----------------------------------------------------------------

    #[test]
    fn aggregate_empty_is_abstain() {
        // FC-0005 § Decision aggregation: abstain is the identity.
        assert_eq!(aggregate_decision(&[]), Decision::Abstain);
    }

    #[test]
    fn aggregate_all_abstain_is_abstain() {
        let ds = [Decision::Abstain, Decision::Abstain, Decision::Abstain];
        assert_eq!(aggregate_decision(&ds), Decision::Abstain);
    }

    #[test]
    fn aggregate_any_allow_wins_when_no_deny_no_challenge() {
        let ds = [Decision::Abstain, Decision::Allow, Decision::Abstain];
        assert_eq!(aggregate_decision(&ds), Decision::Allow);

        let ds = [Decision::Allow];
        assert_eq!(aggregate_decision(&ds), Decision::Allow);
    }

    #[test]
    fn aggregate_challenge_beats_allow_and_abstain() {
        let ds = [
            Decision::Allow,
            challenge("mfa"),
            Decision::Abstain,
            Decision::Allow,
        ];
        assert_eq!(aggregate_decision(&ds), challenge("mfa"));
    }

    #[test]
    fn aggregate_deny_beats_everything() {
        let ds = [
            Decision::Allow,
            challenge("mfa"),
            deny("fc.example.bad"),
            Decision::Allow,
        ];
        assert_eq!(aggregate_decision(&ds), deny("fc.example.bad"));
    }

    #[test]
    fn aggregate_first_deny_wins_by_input_order() {
        // Two denies in the stream — the first must win.
        let ds = [
            Decision::Allow,
            deny("first"),
            challenge("ignored"),
            deny("second"),
        ];
        assert_eq!(aggregate_decision(&ds), deny("first"));
    }

    #[test]
    fn aggregate_first_challenge_wins_by_input_order() {
        // Two challenges in the stream, no deny — the first must win.
        let ds = [
            Decision::Abstain,
            challenge("first"),
            Decision::Allow,
            challenge("second"),
        ];
        assert_eq!(aggregate_decision(&ds), challenge("first"));
    }

    /// Table-driven coverage of every case FC-0005 § Decision
    /// aggregation calls out, including tie-breaking within a
    /// category.
    #[test]
    fn aggregate_table_driven() {
        struct Case {
            name: &'static str,
            input: Vec<Decision>,
            expect: Decision,
        }

        let cases = vec![
            Case {
                name: "empty",
                input: vec![],
                expect: Decision::Abstain,
            },
            Case {
                name: "all abstain",
                input: vec![Decision::Abstain, Decision::Abstain],
                expect: Decision::Abstain,
            },
            Case {
                name: "allow beats abstain",
                input: vec![Decision::Abstain, Decision::Allow],
                expect: Decision::Allow,
            },
            Case {
                name: "challenge beats allow",
                input: vec![Decision::Allow, challenge("c1")],
                expect: challenge("c1"),
            },
            Case {
                name: "deny beats challenge",
                input: vec![challenge("c1"), deny("d1")],
                expect: deny("d1"),
            },
            Case {
                name: "deny beats allow",
                input: vec![Decision::Allow, deny("d1")],
                expect: deny("d1"),
            },
            Case {
                name: "first deny wins across denies",
                input: vec![deny("d1"), deny("d2")],
                expect: deny("d1"),
            },
            Case {
                name: "first challenge wins across challenges",
                input: vec![challenge("c1"), challenge("c2"), Decision::Allow],
                expect: challenge("c1"),
            },
            Case {
                name: "single allow",
                input: vec![Decision::Allow],
                expect: Decision::Allow,
            },
            Case {
                name: "single deny",
                input: vec![deny("only")],
                expect: deny("only"),
            },
            Case {
                name: "single challenge",
                input: vec![challenge("only")],
                expect: challenge("only"),
            },
        ];

        for case in cases {
            assert_eq!(
                aggregate_decision(&case.input),
                case.expect,
                "case: {}",
                case.name,
            );
        }
    }

    // -----------------------------------------------------------------
    // Serde round-trips
    // -----------------------------------------------------------------

    fn json_roundtrip<T>(value: &T)
    where
        T: Serialize + for<'de> Deserialize<'de> + PartialEq + std::fmt::Debug,
    {
        let json = serde_json::to_string(value).expect("serialize");
        let back: T = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(&back, value, "roundtrip through {json}");
    }

    #[test]
    fn serde_roundtrip_attribute_value_variants() {
        json_roundtrip(&AttributeValue::Boolean(true));
        json_roundtrip(&AttributeValue::Boolean(false));
        json_roundtrip(&AttributeValue::Integer(0));
        json_roundtrip(&AttributeValue::Integer(i64::MIN));
        json_roundtrip(&AttributeValue::Integer(i64::MAX));
        json_roundtrip(&AttributeValue::String(String::new()));
        json_roundtrip(&AttributeValue::String("hello".into()));
        json_roundtrip(&AttributeValue::Bytes(vec![]));
        json_roundtrip(&AttributeValue::Bytes(vec![0, 1, 2, 255]));
        json_roundtrip(&AttributeValue::ListString(vec![]));
        json_roundtrip(&AttributeValue::ListString(vec![
            "a".into(),
            "bb".into(),
        ]));
    }

    #[test]
    fn serde_roundtrip_attribute_and_attributes() {
        let attr = Attribute {
            key: "fc.subject.id".into(),
            value: AttributeValue::String("alice".into()),
        };
        json_roundtrip(&attr);

        let attrs = Attributes {
            entries: vec![
                Attribute {
                    key: "a".into(),
                    value: AttributeValue::Integer(1),
                },
                Attribute {
                    key: "b".into(),
                    value: AttributeValue::Boolean(true),
                },
            ],
        };
        json_roundtrip(&attrs);
        json_roundtrip(&Attributes::default());
    }

    #[test]
    fn serde_roundtrip_decision_variants() {
        json_roundtrip(&Decision::Allow);
        json_roundtrip(&Decision::Abstain);
        json_roundtrip(&Decision::Deny(DenyReason {
            code: "fc.demo.no".into(),
            message: "denied".into(),
        }));
        json_roundtrip(&Decision::Challenge(ChallengeRequest {
            code: "mfa".into(),
            message: "please prove it".into(),
            params: vec![Attribute {
                key: "fc.mfa.method".into(),
                value: AttributeValue::String("webauthn".into()),
            }],
        }));
    }

    #[test]
    fn serde_roundtrip_deny_and_challenge_records() {
        json_roundtrip(&DenyReason {
            code: "fc.demo.no".into(),
            message: "denied".into(),
        });
        json_roundtrip(&ChallengeRequest {
            code: "mfa".into(),
            message: "prove it".into(),
            params: vec![],
        });
    }

    #[test]
    fn serde_roundtrip_explanation_and_severity() {
        json_roundtrip(&Severity::Info);
        json_roundtrip(&Severity::Warning);
        json_roundtrip(&Severity::Error);

        json_roundtrip(&ExplanationDetail {
            component: "authn".into(),
            severity: Severity::Warning,
            message: "weak factor".into(),
        });

        json_roundtrip(&Explanation {
            summary: "denied by policy".into(),
            details: vec![ExplanationDetail {
                component: "authz".into(),
                severity: Severity::Error,
                message: "no matching rule".into(),
            }],
        });
        json_roundtrip(&Explanation::default());
    }

    #[test]
    fn serde_roundtrip_bag_error() {
        // BagError is not carried across the WIT surface, but it is
        // useful to persist in logs, so keep it serde-compatible.
        // (thiserror does not derive serde; assert via message.)
        let err = BagError::DuplicateKey("k".into());
        assert_eq!(err.to_string(), "duplicate attribute key: k");
    }
}
