//! FortuneCookie **evidence receipts, decision attestations, and
//! the orchestration bridges** that land FC-0033 §17 / §18 and
//! close the FC-0033 §16 boundary between resolver primitives and
//! FC-0029 orchestration.
//!
//! This crate is the concrete answer to "what did the evaluator
//! do?" as opposed to "what may the evaluator do?" (capability)
//! and "what was observed?" (evidence). It builds on
//! [`fc_evidence_bound`] (Slice 1) and
//! [`security_model_iam`] (Slice 3) but stays deliberately small
//! — no I/O, no wasmtime, no async runtime, no cryptography
//! beyond a SHA-256 digest that constrains a receipt to the
//! bytes it names.
//!
//! ## What Slice 5 lands
//!
//! - [`EvidenceReceipt`] (FC-0033 §17) — one per successful
//!   [`fc_evidence_bound::Resolution::Resolved`] outcome. Carries
//!   the [`fc_evidence_bound::SourceId`], the resolved
//!   [`fc_evidence_bound::Revision`], and stable SHA-256 digests
//!   of the query arguments and evidence value. Digesting rather
//!   than embedding the value serves the §17 sensitivity concern:
//!   the auditor sees *what* was resolved without the receipt
//!   carrying the value itself.
//! - [`DecisionAttestation`] (FC-0033 §18) — an audit artifact
//!   binding a decision to the receipts that produced it. A
//!   future revision may sign it; today it is a plain record.
//! - [`AttestedDecision`] — a self-contained decision shape so
//!   the attestation does not require pulling
//!   [`security_model_iam::Decision`] into every reader; a
//!   [`From`] impl converts.
//! - The [`fc_evidence_bound::UnavailableReason`] →
//!   [`security_model_iam::IndeterminateReason`] bridge that
//!   Slice 3 deferred: given an unresolvable evidence request,
//!   the caller can now produce a fully-shaped `IndeterminateReason`
//!   in one call and let the FC-0031 evaluator return
//!   `Decision::Indeterminate { reason }` without inventing its
//!   own text.
//!
//! ## What Slice 5 does NOT do
//!
//! FC-0033 §16 pins that the *authorization primitive* MUST NOT
//! choose the retry strategy — that belongs to orchestration
//! (FC-0029). This crate therefore stops at "here is the
//! evidence, here is the decision, here is the reason it was
//! Indeterminate." How a deployment turns that into
//! `wait / poll / enqueue / subscribe / request human action /
//! timeout` is left to the FC-0029 machinery a consumer wires in.
//! [`RetryHint`] is the smallest possible policy shape a
//! consumer can use to make that decision — it is offered as
//! guidance, not enforcement.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

use fc_evidence_bound::{
    Evidence, EvidenceQuery, Resolution, Revision, SourceId, UnavailableReason,
};
use security_model_iam::{Decision, IndeterminateReason};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// Re-export the crates this one composes so callers can name
// `EvidenceReceipt` and `IndeterminateReason` without a second
// direct dep.
pub use fc_evidence_bound;
pub use security_model_iam;

/// SHA-256 digest length in bytes.
pub const DIGEST_LEN: usize = 32;

/// A SHA-256 digest, held as a fixed-size byte array so the
/// receipt shape is easy to serialise and cheap to compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Digest256(#[serde(with = "digest_serde")] pub [u8; DIGEST_LEN]);

impl Digest256 {
    /// Hash raw bytes with SHA-256.
    pub fn of(bytes: &[u8]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let out = hasher.finalize();
        let mut buf = [0u8; DIGEST_LEN];
        buf.copy_from_slice(&out);
        Self(buf)
    }

    /// Hash the canonical bytes of a query — namespace,
    /// name, and argument bytes joined by `0x1F` separators so
    /// two queries whose fields concatenate to the same byte
    /// sequence still digest differently.
    pub fn of_query(query: &EvidenceQuery) -> Self {
        let mut buf =
            Vec::with_capacity(query.namespace.len() + query.name.len() + query.arguments.len() + 2);
        buf.extend_from_slice(query.namespace.as_bytes());
        buf.push(0x1F);
        buf.extend_from_slice(query.name.as_bytes());
        buf.push(0x1F);
        buf.extend_from_slice(&query.arguments);
        Self::of(&buf)
    }

    /// Hash the value bytes of an [`Evidence`]. The revision
    /// (which contains its own opaque token) is NOT included —
    /// callers assert on the value contents specifically.
    pub fn of_evidence_value(evidence: &Evidence) -> Self {
        Self::of(&evidence.value)
    }
}

mod digest_serde {
    //! Serialize/deserialize a `[u8; 32]` as a hex string so a
    //! JSON receipt reads well in logs. Byte arrays serialise
    //! by default as `[N, N, N, ...]` which is noisy; the hex
    //! form is one 64-character string.
    use serde::{
        de::{Error as DeError, Visitor},
        Deserializer, Serializer,
    };
    use std::fmt;

    pub fn serialize<S: Serializer>(bytes: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        let mut out = String::with_capacity(64);
        for b in bytes {
            use std::fmt::Write;
            write!(&mut out, "{b:02x}").expect("writing to a String cannot fail");
        }
        s.serialize_str(&out)
    }

    struct HexVisitor;
    impl<'de> Visitor<'de> for HexVisitor {
        type Value = [u8; 32];
        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a 64-character lowercase hex string encoding 32 bytes")
        }
        fn visit_str<E: DeError>(self, v: &str) -> Result<Self::Value, E> {
            if v.len() != 64 {
                return Err(E::custom(format!(
                    "expected 64 hex chars, got {}",
                    v.len()
                )));
            }
            let mut out = [0u8; 32];
            for (i, byte) in out.iter_mut().enumerate() {
                let hi = hex_nibble(v.as_bytes()[2 * i])
                    .ok_or_else(|| E::custom("non-hex char"))?;
                let lo = hex_nibble(v.as_bytes()[2 * i + 1])
                    .ok_or_else(|| E::custom("non-hex char"))?;
                *byte = (hi << 4) | lo;
            }
            Ok(out)
        }
    }

    fn hex_nibble(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(10 + b - b'a'),
            b'A'..=b'F' => Some(10 + b - b'A'),
            _ => None,
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        d.deserialize_str(HexVisitor)
    }
}

// ─── EvidenceReceipt (FC-0033 §17) ───────────────────────────────────────

/// FC-0033 §17 — the auditable record of one resolution.
///
/// A receipt is produced by [`Self::from_resolution`] from a
/// query and the [`Evidence`] the resolver returned. The
/// receipt does NOT carry the resolved value in the clear — a
/// SHA-256 digest is sufficient for "what was seen" audit and
/// avoids retaining sensitive attributes when a deployment does
/// not need them (§17).
///
/// When a caller does need the value in the clear (for example a
/// human-approval flow), it can carry the value alongside the
/// receipt out-of-band; the receipt still asserts that the value
/// was the one digested.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceReceipt {
    /// The source that answered.
    pub source: SourceId,
    /// The revision the source answered at, or `None` when the
    /// resolved evidence was itself unversioned (§20).
    pub revision: Option<Revision>,
    /// SHA-256 of `namespace | 0x1F | name | 0x1F | arguments`.
    pub query_digest: Digest256,
    /// SHA-256 of the resolved value bytes.
    pub value_digest: Digest256,
    /// Wall-clock time the receipt was produced (POSIX
    /// seconds). `None` when the caller does not know or does
    /// not want to disclose the time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evaluated_at: Option<i64>,
}

impl EvidenceReceipt {
    /// Build a receipt from a query + the [`Evidence`] a
    /// resolver returned. `evaluated_at` is left `None`; a
    /// caller with a wall-clock can stamp it via
    /// [`Self::with_evaluated_at`].
    ///
    /// The `source` is taken from the evidence's revision when
    /// versioned; when the evidence is unversioned (§20), the
    /// source is derived from the query's namespace + name so
    /// the receipt still names *what* was asked.
    pub fn from_resolution(query: &EvidenceQuery, evidence: &Evidence) -> Self {
        let source = evidence
            .revision
            .as_ref()
            .map(|r| r.source.clone())
            .unwrap_or_else(|| SourceId::new(query.namespace.clone(), query.name.clone()));
        Self {
            source,
            revision: evidence.revision.clone(),
            query_digest: Digest256::of_query(query),
            value_digest: Digest256::of_evidence_value(evidence),
            evaluated_at: None,
        }
    }

    /// Stamp the receipt with a wall-clock time.
    pub fn with_evaluated_at(mut self, at: i64) -> Self {
        self.evaluated_at = Some(at);
        self
    }
}

// ─── DecisionAttestation (FC-0033 §18) ───────────────────────────────────

/// A self-contained mirror of [`security_model_iam::Decision`]
/// suitable for embedding in [`DecisionAttestation`].
///
/// Kept small and independent of the FC-0031 crate so a reader
/// of an attestation does not need to link
/// `security-model-iam` to consume the outcome. Both directions
/// of the conversion are provided so callers can flow between
/// the enriched IAM decision (with a structured
/// [`IndeterminateReason`]) and the audit-facing string form
/// without loss for `Allow` / `Deny`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttestedDecision {
    /// The evaluator returned Allow.
    Allow,
    /// The evaluator returned Deny.
    Deny,
    /// The evaluator returned Indeterminate. The `detail`
    /// string is the flattened reason (`source: detail` for
    /// `EvidenceUnavailable`, or the raw `EvaluationError`
    /// message) — sufficient for a JSON-facing consumer.
    Indeterminate {
        /// One-line diagnosis suitable for logs / audit rows.
        detail: String,
    },
}

impl From<Decision> for AttestedDecision {
    fn from(d: Decision) -> Self {
        match d {
            Decision::Allow => AttestedDecision::Allow,
            Decision::Deny => AttestedDecision::Deny,
            Decision::Indeterminate { reason } => AttestedDecision::Indeterminate {
                detail: match reason {
                    IndeterminateReason::EvidenceUnavailable {
                        source, detail, ..
                    } => format!("evidence from `{source}` unavailable: {detail}"),
                    IndeterminateReason::EvaluationError { detail } => {
                        format!("evaluation error: {detail}")
                    }
                },
            },
        }
    }
}

/// FC-0033 §18 — an audit artifact binding an outcome to the
/// evidence that produced it.
///
/// > Capability says what MAY authorize.
/// > Evidence says what was observed.
/// > Decision says what happened.
/// > Attestation proves how the decision was reached.
///
/// A future revision may sign this structure (§18 leaves that
/// open); today it is a plain record so callers can produce it,
/// serialise it into an audit trail, and inspect it later
/// without pulling any signing infrastructure into the
/// decision path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionAttestation {
    /// The FortuneCookie whose grant produced this decision, if
    /// known. Opaque bytes — the cookie id is the SHA-256 of
    /// the manifest (FC-0003).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fortune_cookie_id: Option<Vec<u8>>,
    /// The signed policy components that participated in the
    /// evaluation, addressed by content hash. Empty when no
    /// component-hash context is available.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policy_component_ids: Vec<Vec<u8>>,
    /// The receipts collected during the evaluation, in the
    /// order the evaluator consulted them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_receipts: Vec<EvidenceReceipt>,
    /// The evaluator's outcome.
    pub decision: AttestedDecision,
    /// Wall-clock time the evaluation completed (POSIX seconds).
    pub evaluated_at: i64,
}

// ─── Bridge: fc_evidence_bound → security_model_iam ──────────────────────

/// Convert a resolver's [`UnavailableReason`] into an FC-0031
/// [`IndeterminateReason`] the evaluator can carry through the
/// Slice 3 Kleene combinators.
///
/// The mapping is:
///
/// | `UnavailableReason` variant            | `IndeterminateReason`                                                                                                                                    |
/// |----------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------|
/// | `SourceUnavailable`                    | `EvidenceUnavailable { source: "?", detail: "source unavailable", observed_revision: None }`                                                              |
/// | `InsufficientFreshness { observed }`   | `EvidenceUnavailable { source: observed.source (or "?"), detail: "insufficient freshness", observed_revision: observed.token }`                          |
/// | `UnsupportedConsistency`               | `EvidenceUnavailable { source: "?", detail: "source does not support the requested consistency mode", observed_revision: None }`                         |
/// | `Timeout`                              | `EvidenceUnavailable { source: "?", detail: "resolver timed out", observed_revision: None }`                                                             |
/// | `InvalidRequest`                       | `EvaluationError { detail: "invalid evidence request" }` — this variant is caller error, not a freshness problem, so it lands under EvaluationError.     |
///
/// The `source` field defaults to `"?"` when the resolver did
/// not disclose which source failed. Callers who know the
/// `SourceId` at hand (typically because they issued the query)
/// should prefer [`indeterminate_from_unavailable_for_source`]
/// so the reason names the actual source rather than `"?"`.
pub fn indeterminate_from_unavailable(reason: UnavailableReason) -> IndeterminateReason {
    match reason {
        UnavailableReason::SourceUnavailable => IndeterminateReason::EvidenceUnavailable {
            source: "?".into(),
            detail: "source unavailable".into(),
            observed_revision: None,
        },
        UnavailableReason::InsufficientFreshness { observed } => {
            let (source, observed_revision) = match observed {
                Some(rev) => (render_source(&rev.source), Some(rev.token)),
                None => ("?".into(), None),
            };
            IndeterminateReason::EvidenceUnavailable {
                source,
                detail: "insufficient freshness".into(),
                observed_revision,
            }
        }
        UnavailableReason::UnsupportedConsistency => IndeterminateReason::EvidenceUnavailable {
            source: "?".into(),
            detail: "source does not support the requested consistency mode".into(),
            observed_revision: None,
        },
        UnavailableReason::Timeout => IndeterminateReason::EvidenceUnavailable {
            source: "?".into(),
            detail: "resolver timed out".into(),
            observed_revision: None,
        },
        UnavailableReason::InvalidRequest => IndeterminateReason::EvaluationError {
            detail: "invalid evidence request".into(),
        },
    }
}

/// Variant of [`indeterminate_from_unavailable`] that stamps
/// the caller-supplied `source` when the resolver did not
/// disclose one. Useful when a caller *knows* which source it
/// queried (which is always the case at the FC-0031 evaluator
/// boundary).
pub fn indeterminate_from_unavailable_for_source(
    reason: UnavailableReason,
    source: &SourceId,
) -> IndeterminateReason {
    let inflated = indeterminate_from_unavailable(reason);
    match inflated {
        IndeterminateReason::EvidenceUnavailable {
            source: existing,
            detail,
            observed_revision,
        } => IndeterminateReason::EvidenceUnavailable {
            source: if existing == "?" {
                render_source(source)
            } else {
                existing
            },
            detail,
            observed_revision,
        },
        other => other,
    }
}

fn render_source(source: &SourceId) -> String {
    format!("{}:{}", source.namespace, source.name)
}

// ─── Orchestration hint (FC-0033 §16, guidance only) ─────────────────────

/// A minimal shape for the retry-vs-fail decision the FC-0029
/// orchestration layer would make when it sees an
/// `INDETERMINATE`. FC-0033 §16 pins that the resolver primitive
/// MUST NOT choose the strategy; this type is offered as
/// *guidance* — a consumer that wires in the FC-0029 machinery
/// can build a fuller `wait / poll / enqueue / subscribe` set
/// on top of it.
///
/// A caller decides what to return based on the
/// [`IndeterminateReason`]:
///
/// - `EvidenceUnavailable` with an `observed_revision` → typically
///   [`RetryHint::PollUntilFresh`] — the source is behind but
///   catching up.
/// - `EvidenceUnavailable` without an observed revision → usually
///   [`RetryHint::PollWithBackoff`] — we do not know how far
///   behind the source is.
/// - `EvaluationError` → [`RetryHint::Fail`] — retrying does not
///   help.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RetryHint {
    /// The source is behind by a known amount; a caller can
    /// poll until its head advances to the required bound.
    PollUntilFresh,
    /// The failure gives no signal about progress; a caller
    /// SHOULD back off exponentially.
    PollWithBackoff,
    /// The failure is not a freshness problem; retrying does
    /// not help.
    Fail,
}

/// Convert an [`IndeterminateReason`] into a [`RetryHint`] a
/// consumer can act on. FC-0033 §16 defers the actual retry
/// strategy to orchestration; this helper only encodes the
/// obvious mapping.
pub fn retry_hint_for(reason: &IndeterminateReason) -> RetryHint {
    match reason {
        IndeterminateReason::EvidenceUnavailable {
            observed_revision: Some(_),
            ..
        } => RetryHint::PollUntilFresh,
        IndeterminateReason::EvidenceUnavailable {
            observed_revision: None,
            ..
        } => RetryHint::PollWithBackoff,
        IndeterminateReason::EvaluationError { .. } => RetryHint::Fail,
    }
}

/// Sugar over [`retry_hint_for`] that walks a
/// [`Decision::Indeterminate`] straight through.
///
/// Returns:
/// - `None` for `Allow` / `Deny` — those are terminal outcomes;
///   orchestration has nothing to do.
/// - `Some(hint)` for `Indeterminate`.
pub fn retry_hint_for_decision(decision: &Decision) -> Option<RetryHint> {
    match decision {
        Decision::Indeterminate { reason } => Some(retry_hint_for(reason)),
        _ => None,
    }
}

// ─── Successful-resolution helper ────────────────────────────────────────

/// Convenience: given a query + resolution, produce a receipt
/// on the `Resolved` branch, or an
/// [`IndeterminateReason`] on the `Unavailable` branch, using
/// the caller-supplied source id.
///
/// Callers that consume many resolutions in a row (a policy
/// evaluator walking predicates) can use this to fold each one
/// into an audit tail + a per-node reason without a match
/// ladder at every site.
pub fn receipt_or_reason(
    query: &EvidenceQuery,
    source_hint: &SourceId,
    resolution: Resolution,
) -> Result<EvidenceReceipt, IndeterminateReason> {
    match resolution {
        Resolution::Resolved(evidence) => Ok(EvidenceReceipt::from_resolution(query, &evidence)),
        Resolution::Unavailable(reason) => {
            Err(indeterminate_from_unavailable_for_source(reason, source_hint))
        }
    }
}

pub mod hooks;

pub use hooks::{
    decode_ascii_bool, principal_only, with_key_value_args, ArgumentEncoder, DecodeError,
    EvidenceRuleHooks, PredicateBinding, ValueDecoder,
};

#[cfg(test)]
mod tests;
