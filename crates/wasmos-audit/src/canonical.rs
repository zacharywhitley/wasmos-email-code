//! Canonical CBOR encoding of the ADR-0016 audit payload envelope.
//!
//! This module produces the exact byte sequence that is handed to
//! `secure-log:log/log.append` as `payload`, tagged with
//! [`PAYLOAD_ENCODING_TAG`]. The rules from ADR-0016
//! §Load-bearing invariants are enforced *by construction* here:
//!
//! - **Integers shortest form**: ciborium picks the shortest CBOR
//!   integer head for a given u64 by default.
//! - **Map keys sorted lexicographically by encoded byte order**:
//!   we build every map with its keys in the pre-sorted order rather
//!   than sorting after the fact. `ciborium::value::Value::Map` does
//!   NOT canonically sort its entries at serialization time — passing
//!   an unsorted `Vec<(Value, Value)>` would emit them in insertion
//!   order and silently violate the contract. See the
//!   [`sorted_map`] helper.
//! - **No indefinite-length items**: ciborium's default encoder emits
//!   definite-length arrays and maps for `Value::Array` / `Value::Map`.
//!   We never opt into the streaming API.
//! - **Optional fields elide, not null**: absent `subject` /
//!   `resource` / `capability-id` do not appear in the encoded map at
//!   all. This matches the "canonical for compactness" idiom and
//!   keeps re-encoding a round-trip no-op — the entry-hash covers the
//!   emitted bytes, so emitting a CBOR `null` for a missing optional
//!   would be a distinct, non-equivalent bytes-on-disk record.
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

use crate::{AuditEvent, Outcome};

/// Payload-encoding tag stamped into the `secure-log:log` entry
/// alongside the canonical bytes. A schema bump (adding /
/// removing / renaming a field in the envelope OR the event map)
/// requires a fresh tag — verifiers dispatch decoding on this tag,
/// and existing records must remain decodable under their original
/// tag. See ADR-0016 §Load-bearing invariants #6.
pub const PAYLOAD_ENCODING_TAG: &str = "wasmos-audit-cbor-v1";

/// Envelope schema version. Same as the integer at the `"schema"`
/// key in the encoded payload. Bumping this is a v0.2 tag rename
/// (see [`PAYLOAD_ENCODING_TAG`]).
pub const ENVELOPE_SCHEMA_VERSION: u64 = 1;

/// Encode one audit event + its runtime-injected context into
/// canonical CBOR bytes per ADR-0016.
///
/// # Panics
///
/// This function does not panic on valid input. `ciborium` cannot
/// fail when writing to a `Vec<u8>`, and the shape we construct is
/// entirely under our control.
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

/// Build the envelope `Value::Map` with keys in RFC 8949 §4.2.1
/// sorted order. Kept separate from [`encode_payload`] so tests can
/// inspect the intermediate structure.
fn build_envelope(
    event: &AuditEvent,
    invocation_id: &str,
    capability_id: Option<&str>,
) -> Value {
    // Envelope key sort order (see module docs):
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

/// Build the CBOR map for one guest-supplied event with its keys in
/// RFC 8949 §4.2.1 sorted order. Optional fields (`subject`,
/// `resource`) are elided when `None`.
fn build_event(event: &AuditEvent) -> Value {
    // Event key sort order (see module docs):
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

fn build_fields(fields: &[crate::Field]) -> Value {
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

/// Stable lowercase kebab-case name of an [`Outcome`]. Matches the
/// serde `rename_all = "lowercase"` name in [`crate::Outcome`] and
/// the WIT `wasmos:audit/types.outcome` variant spelling. Frozen —
/// changing any of these is a schema bump (v0.2 tag rename per
/// [`PAYLOAD_ENCODING_TAG`]).
const fn outcome_str(o: Outcome) -> &'static str {
    match o {
        Outcome::Success => "success",
        Outcome::Failure => "failure",
        Outcome::Denied => "denied",
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AuditEvent, Outcome};

    /// Render a byte slice to a lowercase hex string with no
    /// separators. Local helper to keep assertion failures readable
    /// without pulling `hex` as a dev-dep.
    fn hex(bytes: &[u8]) -> String {
        use std::fmt::Write as _;
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            let _ = write!(out, "{b:02x}");
        }
        out
    }

    /// Golden 1 — minimal event, no optional fields, no capability-id.
    ///
    /// Encodes:
    ///
    /// ```text
    /// {
    ///   "event": {
    ///     "kind":    "test.kind",
    ///     "action":  "test",
    ///     "fields":  [],
    ///     "outcome": "success",
    ///   },
    ///   "schema":        1,
    ///   "invocation-id": "",
    /// }
    /// ```
    ///
    /// Expected canonical CBOR (byte-by-byte in the test body):
    ///
    /// ```text
    /// a3                          -- map(3): event, schema, invocation-id
    ///   65 65 76 65 6e 74         -- text(5) "event"
    ///     a4                      -- map(4): kind, action, fields, outcome
    ///       64 6b 69 6e 64        -- text(4) "kind"
    ///       69 74 65 73 74 2e 6b 69 6e 64  -- text(9) "test.kind"
    ///       66 61 63 74 69 6f 6e  -- text(6) "action"
    ///       64 74 65 73 74        -- text(4) "test"
    ///       66 66 69 65 6c 64 73  -- text(6) "fields"
    ///       80                    -- array(0)
    ///       67 6f 75 74 63 6f 6d 65  -- text(7) "outcome"
    ///       67 73 75 63 63 65 73 73  -- text(7) "success"
    ///   66 73 63 68 65 6d 61      -- text(6) "schema"
    ///     01                      -- unsigned(1)
    ///   6d 69 6e 76 6f 63 61 74 69 6f 6e 2d 69 64  -- text(13) "invocation-id"
    ///     60                      -- text(0) ""
    /// ```
    ///
    /// The test doubles as documentation: every byte is commented
    /// so a reviewer can walk it against RFC 8949 without a hex
    /// editor.
    #[test]
    fn golden_1_shape_matches_hand_computed() {
        let event = AuditEvent::new("test.kind", "test", Outcome::Success);
        let actual = encode_payload(&event, "", None);

        // Build the expected bytes byte-by-byte in code.
        let mut expected: Vec<u8> = Vec::new();
        // Envelope map header: 3 entries → 0xa0 | 3 = 0xa3.
        expected.push(0xa3);
        // "event" — text(5): 0x60|5 = 0x65, then 'e','v','e','n','t'.
        expected.extend_from_slice(&[0x65]);
        expected.extend_from_slice(b"event");
        //   event map header: 4 entries → 0xa4.
        expected.push(0xa4);
        //     "kind" — text(4): 0x64.
        expected.push(0x64);
        expected.extend_from_slice(b"kind");
        //     "test.kind" — text(9): 0x69.
        expected.push(0x69);
        expected.extend_from_slice(b"test.kind");
        //     "action" — text(6): 0x66.
        expected.push(0x66);
        expected.extend_from_slice(b"action");
        //     "test" — text(4): 0x64.
        expected.push(0x64);
        expected.extend_from_slice(b"test");
        //     "fields" — text(6): 0x66.
        expected.push(0x66);
        expected.extend_from_slice(b"fields");
        //     [] — array(0): 0x80.
        expected.push(0x80);
        //     "outcome" — text(7): 0x67.
        expected.push(0x67);
        expected.extend_from_slice(b"outcome");
        //     "success" — text(7): 0x67.
        expected.push(0x67);
        expected.extend_from_slice(b"success");
        // "schema" — text(6): 0x66.
        expected.push(0x66);
        expected.extend_from_slice(b"schema");
        //   1 — unsigned(1) shortest form: 0x01.
        expected.push(0x01);
        // "invocation-id" — text(13): 0x6d.
        expected.push(0x6d);
        expected.extend_from_slice(b"invocation-id");
        //   "" — text(0): 0x60.
        expected.push(0x60);

        assert_eq!(
            hex(&actual),
            hex(&expected),
            "golden-1 canonical bytes drifted — either the encoder \
             changed shape (should be a v0.2 tag rename per \
             PAYLOAD_ENCODING_TAG) or key sort order regressed"
        );
    }

    /// Golden 2 — populated event (subject + resource + fields) plus
    /// a scoped grant capability-id. Exercises the every-optional-
    /// present branch of both the envelope and the event map.
    #[test]
    fn golden_2_full_event_with_capability() {
        let event = AuditEvent::new("wasmos.chronos.job.create", "create-job", Outcome::Denied)
            .with_subject("user:alice")
            .with_resource("job:acme/nightly")
            .with_field("job-id", "0193abc")
            .with_field("namespace", "acme");
        let actual = encode_payload(&event, "inv-42", Some("cap-7"));

        let mut expected: Vec<u8> = Vec::new();
        // Envelope map: 4 entries (event, schema, capability-id,
        // invocation-id) → 0xa4.
        expected.push(0xa4);
        // "event" text(5).
        expected.push(0x65);
        expected.extend_from_slice(b"event");
        //   event map: 6 entries (kind, action, fields, outcome,
        //   subject, resource) → 0xa6.
        expected.push(0xa6);
        //     "kind" text(4) + "wasmos.chronos.job.create" text(25).
        //     text(25) header: 0x60 | 24 is 0x78 (since 25 > 23,
        //     needs a 1-byte length follow-up): 0x78 0x19.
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
        //       field {"key": "job-id", "value": "0193abc"} — map(2).
        expected.push(0xa2);
        expected.push(0x63);
        expected.extend_from_slice(b"key");
        expected.push(0x66);
        expected.extend_from_slice(b"job-id");
        expected.push(0x65);
        expected.extend_from_slice(b"value");
        expected.push(0x67);
        expected.extend_from_slice(b"0193abc");
        //       field {"key": "namespace", "value": "acme"} — map(2).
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
            "golden-2 canonical bytes drifted — encoder shape / key \
             sort order regressed"
        );
    }

    #[test]
    fn encoding_is_deterministic() {
        let event = AuditEvent::new("k", "a", Outcome::Failure)
            .with_subject("s")
            .with_field("f1", "v1");
        let a = encode_payload(&event, "inv", Some("cap"));
        let b = encode_payload(&event, "inv", Some("cap"));
        assert_eq!(a, b, "canonical encoding must be deterministic");
    }

    #[test]
    fn optional_fields_elide_not_null() {
        // Absent subject / resource must not appear in the bytes at
        // all. If ciborium started emitting a CBOR null for missing
        // optionals, the byte stream would contain 0xf6 (major type
        // 7, simple value 22 = null).
        let event = AuditEvent::new("k", "a", Outcome::Success);
        let bytes = encode_payload(&event, "inv", None);
        assert!(
            !bytes.contains(&0xf6),
            "encoded bytes must not contain a CBOR null (0xf6) for elided \
             optionals; got {bytes:02x?}",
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
    fn envelope_key_order_is_stable_regardless_of_capability_presence() {
        // Both with-cap and without-cap envelopes must have "event"
        // first (0x65 sort key), then "schema" (0x66), then the two
        // 0x6d-prefixed keys in cap-then-invocation order when
        // present.
        let event = AuditEvent::new("k", "a", Outcome::Success);
        let with_cap = encode_payload(&event, "inv", Some("cap"));
        let without_cap = encode_payload(&event, "inv", None);
        // Both should start with a map header followed by the event
        // key. Header differs by entry count (0xa4 vs 0xa3) but the
        // first key ("event") is at offset 1 in both cases.
        assert_eq!(&with_cap[1..7], b"\x65event");
        assert_eq!(&without_cap[1..7], b"\x65event");
    }

    #[test]
    fn outcome_encodes_as_lowercase_kebab_case_text() {
        for (outcome, expected) in [
            (Outcome::Success, "success"),
            (Outcome::Failure, "failure"),
            (Outcome::Denied, "denied"),
        ] {
            let event = AuditEvent::new("k", "a", outcome);
            let bytes = encode_payload(&event, "", None);
            let needle_len = expected.len();
            // Text-string header for a short (<24) string: 0x60|len.
            let hdr = 0x60u8 | u8::try_from(needle_len).unwrap();
            let mut needle = Vec::with_capacity(1 + needle_len);
            needle.push(hdr);
            needle.extend_from_slice(expected.as_bytes());
            assert!(
                bytes.windows(needle.len()).any(|w| w == needle),
                "outcome {outcome:?} must encode as text {expected:?}"
            );
        }
    }

    #[test]
    fn schema_integer_uses_shortest_form() {
        // The integer 1 in canonical CBOR is a single byte 0x01
        // (major type 0, argument encoded in the head). Emitting
        // 0x18 0x01 (major type 0 with a 1-byte follow-up) would be
        // a canonical violation.
        let event = AuditEvent::new("k", "a", Outcome::Success);
        let bytes = encode_payload(&event, "inv", None);
        // Locate the "schema" key and confirm the next byte is 0x01,
        // not 0x18.
        let idx = bytes
            .windows(6)
            .position(|w| w == b"schema")
            .expect("schema key present");
        // Byte immediately after "schema"'s text bytes should be the
        // integer value's head byte.
        let value_head = bytes[idx + 6];
        assert_eq!(
            value_head, 0x01,
            "envelope schema integer must use shortest CBOR form (0x01), got {value_head:#04x}"
        );
    }
}
