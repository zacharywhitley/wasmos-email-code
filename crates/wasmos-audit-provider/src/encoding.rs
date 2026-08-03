//! Canonical CBOR encoding of the ADR-0016 audit envelope.
//!
//! Ported inline from `crates/wasmos-audit/src/canonical.rs`. The two
//! implementations MUST produce byte-identical output — this is the
//! load-bearing invariant that lets a verifier decode a sealed
//! record without caring which path (native `SecureLogSink` or this
//! wasm-guest provider) produced it. The
//! [`tests::matches_native_canonical_shape`] golden-hex test in this
//! file mirrors the fixtures under
//! `crates/wasmos-audit/src/canonical.rs::tests`; any drift trips
//! them both.
//!
//! # Deliberate non-reuse of the `wasmos-audit` crate
//!
//! The native crate offers `encode_payload(&AuditEvent, ...)` but
//! its `AuditEvent`/`Outcome`/`Field` types pull `serde`, `log`, and
//! a `Send + Sync` sink trait hierarchy the cdylib does not need.
//! Porting the ~150 lines of encoding logic in place keeps the
//! wasm-guest lean; the golden-hex test defends against drift.
//!
//! # Envelope shape (ADR-0016)
//!
//! ```text
//! {
//!   "event":         <event as CBOR map>,
//!   "invocation-id": <text, runtime-injected>,
//!   "capability-id": <text, runtime-injected, present iff scoped grant>,
//!   "schema":        1,
//! }
//! ```
//!
//! Envelope keys sort as: `event` (0x65…), `schema` (0x66…),
//! `capability-id` (0x6d 63…), `invocation-id` (0x6d 69…).
//!
//! # Event map shape
//!
//! ```text
//! {
//!   "kind":     <text>,
//!   "action":   <text>,
//!   "fields":   <array of {"key": text, "value": text} maps>,
//!   "outcome":  <text: "success" | "failure" | "denied">,
//!   "subject":  <text, elided if None>,
//!   "resource": <text, elided if None>,
//! }
//! ```
//!
//! Event keys sort as: `kind` (0x64…), `action` (0x66 61…),
//! `fields` (0x66 66…), `outcome` (0x67 6f…), `subject` (0x67 73…),
//! `resource` (0x68…).

use ciborium::value::Value;

/// Payload-encoding tag stamped into the `secure-log:log` entry
/// alongside the canonical bytes. A schema bump (adding /
/// removing / renaming a field) requires a fresh tag — verifiers
/// dispatch decoding on this tag, and existing records must remain
/// decodable under their original tag. Frozen at v1. Must match
/// [`wasmos_audit::PAYLOAD_ENCODING_TAG`] byte-for-byte.
pub const PAYLOAD_ENCODING_TAG: &str = "wasmos-audit-cbor-v1";

/// Envelope schema version. Same integer that appears at the
/// `"schema"` key in the encoded payload.
pub const ENVELOPE_SCHEMA_VERSION: u64 = 1;

/// Whether the recorded action completed, was attempted-and-failed,
/// or was rejected by policy. Mirrors the WIT
/// `wasmos:audit/types.outcome` variant. Encoded as its lowercase
/// kebab-case name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Action completed as intended.
    Success,
    /// Action was attempted but did not complete.
    Failure,
    /// Action was rejected by authorization / policy.
    Denied,
}

/// One structured field on an [`AuditEvent`]. Mirrors the WIT
/// `wasmos:audit/types.field` record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// Field key. Convention: lowercase kebab-case, stable across
    /// emitters.
    pub key: String,
    /// Field value. String in v0.1.
    pub value: String,
}

/// A guest-supplied audit event. Mirrors the WIT
/// `wasmos:audit/types.event` record. The wasm-guest `append`
/// impl (see [`crate`] docs) constructs one of these from the
/// wit-bindgen-generated event type before handing it here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    /// Dotted namespace identifying the event category.
    pub kind: String,
    /// Imperative verb phrase describing the attempted action.
    pub action: String,
    /// Whether the action completed, failed, or was denied.
    pub outcome: Outcome,
    /// Application-level principal, if meaningful.
    pub subject: Option<String>,
    /// What the action was performed on, if meaningful.
    pub resource: Option<String>,
    /// Structured context.
    pub fields: Vec<Field>,
}

/// Encode one audit event + its runtime-injected context into
/// canonical CBOR bytes per ADR-0016.
///
/// # Panics
///
/// Does not panic on valid input. `ciborium` cannot fail when
/// writing to a `Vec<u8>`, and the shape we construct is entirely
/// under our control.
#[must_use]
pub fn encode_payload(
    event: &AuditEvent,
    invocation_id: &str,
    capability_id: Option<&str>,
) -> Vec<u8> {
    let envelope = build_envelope(event, invocation_id, capability_id);
    let mut buf = Vec::with_capacity(256);
    ciborium::ser::into_writer(&envelope, &mut buf)
        .expect("cbor encoding of the audit envelope cannot fail on Vec writer");
    buf
}

fn build_envelope(
    event: &AuditEvent,
    invocation_id: &str,
    capability_id: Option<&str>,
) -> Value {
    // Envelope key sort order:
    //   "event"          — 0x65 65 76 65 6e 74
    //   "schema"         — 0x66 73 63 68 65 6d 61
    //   "capability-id"  — 0x6d 63 61 …  (only if Some)
    //   "invocation-id"  — 0x6d 69 6e …
    let mut entries: Vec<(Value, Value)> = Vec::with_capacity(4);
    entries.push((Value::Text("event".into()), build_event(event)));
    entries.push((
        Value::Text("schema".into()),
        Value::Integer(ENVELOPE_SCHEMA_VERSION.into()),
    ));
    if let Some(cap) = capability_id {
        entries.push((
            Value::Text("capability-id".into()),
            Value::Text(cap.to_string()),
        ));
    }
    entries.push((
        Value::Text("invocation-id".into()),
        Value::Text(invocation_id.to_string()),
    ));
    Value::Map(entries)
}

fn build_event(event: &AuditEvent) -> Value {
    // Event key sort order:
    //   "kind"     — 0x64 …
    //   "action"   — 0x66 61 …
    //   "fields"   — 0x66 66 …
    //   "outcome"  — 0x67 6f …
    //   "subject"  — 0x67 73 …   (only if Some)
    //   "resource" — 0x68 …      (only if Some)
    let mut entries: Vec<(Value, Value)> = Vec::with_capacity(6);
    entries.push((Value::Text("kind".into()), Value::Text(event.kind.clone())));
    entries.push((
        Value::Text("action".into()),
        Value::Text(event.action.clone()),
    ));
    entries.push((Value::Text("fields".into()), build_fields(&event.fields)));
    entries.push((
        Value::Text("outcome".into()),
        Value::Text(outcome_str(event.outcome).into()),
    ));
    if let Some(subject) = &event.subject {
        entries.push((
            Value::Text("subject".into()),
            Value::Text(subject.clone()),
        ));
    }
    if let Some(resource) = &event.resource {
        entries.push((
            Value::Text("resource".into()),
            Value::Text(resource.clone()),
        ));
    }
    Value::Map(entries)
}

fn build_fields(fields: &[Field]) -> Value {
    let items: Vec<Value> = fields
        .iter()
        .map(|f| {
            // Field key sort order: "key" (0x63…) < "value" (0x65…).
            Value::Map(vec![
                (Value::Text("key".into()), Value::Text(f.key.clone())),
                (Value::Text("value".into()), Value::Text(f.value.clone())),
            ])
        })
        .collect();
    Value::Array(items)
}

/// Stable lowercase kebab-case name of an [`Outcome`]. Frozen —
/// changing any of these is a schema bump.
const fn outcome_str(o: Outcome) -> &'static str {
    match o {
        Outcome::Success => "success",
        Outcome::Failure => "failure",
        Outcome::Denied => "denied",
    }
}

// ---------------------------------------------------------------------
// Tests — mirror the fixtures under
// crates/wasmos-audit/src/canonical.rs::tests to prevent drift.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    /// Golden 1 — minimal event, no optional fields, no capability-id.
    /// Byte-for-byte the same fixture as
    /// `wasmos_audit::canonical::tests::golden_1_shape_matches_hand_computed`.
    #[test]
    fn golden_1_matches_wasmos_audit_native_encoder() {
        let event = AuditEvent {
            kind: "test.kind".into(),
            action: "test".into(),
            outcome: Outcome::Success,
            subject: None,
            resource: None,
            fields: Vec::new(),
        };
        let actual = encode_payload(&event, "", None);

        let mut expected: Vec<u8> = Vec::new();
        // Envelope map header: 3 entries → 0xa3.
        expected.push(0xa3);
        // "event" text(5).
        expected.push(0x65);
        expected.extend_from_slice(b"event");
        //   event map header: 4 entries → 0xa4.
        expected.push(0xa4);
        //     "kind" text(4) + "test.kind" text(9).
        expected.push(0x64);
        expected.extend_from_slice(b"kind");
        expected.push(0x69);
        expected.extend_from_slice(b"test.kind");
        //     "action" text(6) + "test" text(4).
        expected.push(0x66);
        expected.extend_from_slice(b"action");
        expected.push(0x64);
        expected.extend_from_slice(b"test");
        //     "fields" text(6) + array(0).
        expected.push(0x66);
        expected.extend_from_slice(b"fields");
        expected.push(0x80);
        //     "outcome" text(7) + "success" text(7).
        expected.push(0x67);
        expected.extend_from_slice(b"outcome");
        expected.push(0x67);
        expected.extend_from_slice(b"success");
        // "schema" text(6) + 1 (shortest form: 0x01).
        expected.push(0x66);
        expected.extend_from_slice(b"schema");
        expected.push(0x01);
        // "invocation-id" text(13) + "" text(0).
        expected.push(0x6d);
        expected.extend_from_slice(b"invocation-id");
        expected.push(0x60);

        assert_eq!(
            hex(&actual),
            hex(&expected),
            "golden-1 drifted from wasmos-audit native encoder — either \
             this file's port or the native canonical.rs regressed. Both \
             MUST produce the same bytes so verifiers dispatch on the same \
             wasmos-audit-cbor-v1 tag."
        );
    }

    /// Golden 2 — populated event (subject + resource + fields) plus
    /// a scoped-grant capability-id. Mirrors
    /// `wasmos_audit::canonical::tests::golden_2_full_event_with_capability`.
    #[test]
    fn golden_2_matches_wasmos_audit_native_encoder() {
        let event = AuditEvent {
            kind: "wasmos.chronos.job.create".into(),
            action: "create-job".into(),
            outcome: Outcome::Denied,
            subject: Some("user:alice".into()),
            resource: Some("job:acme/nightly".into()),
            fields: vec![
                Field {
                    key: "job-id".into(),
                    value: "0193abc".into(),
                },
                Field {
                    key: "namespace".into(),
                    value: "acme".into(),
                },
            ],
        };
        let actual = encode_payload(&event, "inv-42", Some("cap-7"));

        let mut expected: Vec<u8> = Vec::new();
        // Envelope map: 4 entries → 0xa4.
        expected.push(0xa4);
        expected.push(0x65);
        expected.extend_from_slice(b"event");
        //   event map: 6 entries → 0xa6.
        expected.push(0xa6);
        //     "kind" text(4) + "wasmos.chronos.job.create" text(25).
        expected.push(0x64);
        expected.extend_from_slice(b"kind");
        expected.push(0x78);
        expected.push(0x19);
        expected.extend_from_slice(b"wasmos.chronos.job.create");
        //     "action" text(6) + "create-job" text(10).
        expected.push(0x66);
        expected.extend_from_slice(b"action");
        expected.push(0x6a);
        expected.extend_from_slice(b"create-job");
        //     "fields" text(6) + array(2).
        expected.push(0x66);
        expected.extend_from_slice(b"fields");
        expected.push(0x82);
        //       {"key":"job-id","value":"0193abc"} — map(2).
        expected.push(0xa2);
        expected.push(0x63);
        expected.extend_from_slice(b"key");
        expected.push(0x66);
        expected.extend_from_slice(b"job-id");
        expected.push(0x65);
        expected.extend_from_slice(b"value");
        expected.push(0x67);
        expected.extend_from_slice(b"0193abc");
        //       {"key":"namespace","value":"acme"} — map(2).
        expected.push(0xa2);
        expected.push(0x63);
        expected.extend_from_slice(b"key");
        expected.push(0x69);
        expected.extend_from_slice(b"namespace");
        expected.push(0x65);
        expected.extend_from_slice(b"value");
        expected.push(0x64);
        expected.extend_from_slice(b"acme");
        //     "outcome" text(7) + "denied" text(6).
        expected.push(0x67);
        expected.extend_from_slice(b"outcome");
        expected.push(0x66);
        expected.extend_from_slice(b"denied");
        //     "subject" text(7) + "user:alice" text(10).
        expected.push(0x67);
        expected.extend_from_slice(b"subject");
        expected.push(0x6a);
        expected.extend_from_slice(b"user:alice");
        //     "resource" text(8) + "job:acme/nightly" text(16).
        expected.push(0x68);
        expected.extend_from_slice(b"resource");
        expected.push(0x70);
        expected.extend_from_slice(b"job:acme/nightly");
        // "schema" text(6) + 1.
        expected.push(0x66);
        expected.extend_from_slice(b"schema");
        expected.push(0x01);
        // "capability-id" text(13) + "cap-7" text(5).
        expected.push(0x6d);
        expected.extend_from_slice(b"capability-id");
        expected.push(0x65);
        expected.extend_from_slice(b"cap-7");
        // "invocation-id" text(13) + "inv-42" text(6).
        expected.push(0x6d);
        expected.extend_from_slice(b"invocation-id");
        expected.push(0x66);
        expected.extend_from_slice(b"inv-42");

        assert_eq!(
            hex(&actual),
            hex(&expected),
            "golden-2 drifted from wasmos-audit native encoder"
        );
    }

    #[test]
    fn encoding_is_deterministic() {
        let event = AuditEvent {
            kind: "k".into(),
            action: "a".into(),
            outcome: Outcome::Failure,
            subject: Some("s".into()),
            resource: None,
            fields: vec![Field {
                key: "f1".into(),
                value: "v1".into(),
            }],
        };
        let a = encode_payload(&event, "inv", Some("cap"));
        let b = encode_payload(&event, "inv", Some("cap"));
        assert_eq!(a, b, "canonical encoding must be deterministic");
    }

    #[test]
    fn optional_fields_elide_not_null() {
        let event = AuditEvent {
            kind: "k".into(),
            action: "a".into(),
            outcome: Outcome::Success,
            subject: None,
            resource: None,
            fields: Vec::new(),
        };
        let bytes = encode_payload(&event, "inv", None);
        assert!(
            !bytes.contains(&0xf6),
            "encoded bytes must not contain a CBOR null (0xf6) for elided optionals",
        );
        assert!(
            !bytes.windows(7).any(|w| w == b"subject"),
            "elided subject leaked its key into the bytes"
        );
        assert!(
            !bytes.windows(8).any(|w| w == b"resource"),
            "elided resource leaked its key into the bytes"
        );
        assert!(
            !bytes.windows(13).any(|w| w == b"capability-id"),
            "elided capability-id leaked its key into the bytes"
        );
    }

    #[test]
    fn schema_integer_uses_shortest_form() {
        let event = AuditEvent {
            kind: "k".into(),
            action: "a".into(),
            outcome: Outcome::Success,
            subject: None,
            resource: None,
            fields: Vec::new(),
        };
        let bytes = encode_payload(&event, "inv", None);
        let idx = bytes
            .windows(6)
            .position(|w| w == b"schema")
            .expect("schema key present");
        let value_head = bytes[idx + 6];
        assert_eq!(
            value_head, 0x01,
            "envelope schema integer must use shortest CBOR form (0x01)"
        );
    }

    #[test]
    fn payload_encoding_tag_is_v1() {
        // Guard rail — bumping this constant is a v0.2 tag rename per
        // ADR-0016 §Load-bearing invariants #6.
        assert_eq!(PAYLOAD_ENCODING_TAG, "wasmos-audit-cbor-v1");
        assert_eq!(ENVELOPE_SCHEMA_VERSION, 1);
    }
}
