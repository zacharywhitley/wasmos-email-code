//! Fixture tests for `MailParserFrontend`.
//!
//! Each fixture is written inline to avoid taking on a test-corpus
//! dependency this early. Directive §29.2 "money test" coverage
//! (10k real-world corpus) lands with E2 once the store is ready to
//! ingest it.

use wasmos_email_mime::{
    DiagnosticCode, DiagnosticSeverity, MailParserFrontend, ParseMode, ParsedPartBody, Parser,
    ResourceLimits,
};

fn tight_limits() -> ResourceLimits {
    ResourceLimits {
        max_message_bytes: 16 * 1024,
        max_header_count: 128,
        max_header_length: 2048,
        max_mime_depth: 4,
        max_part_count: 8,
        max_decoded_part_bytes: 4 * 1024,
        max_decoded_expansion_ratio: 50,
        max_nested_message_depth: 2,
        max_parse_cpu_ms: 1_000,
    }
}

const SIMPLE_PLAINTEXT: &[u8] = b"\
From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>\r\n\
Subject: Lunch?\r\n\
Date: Mon, 30 Nov 2026 12:00:00 +0000\r\n\
Message-ID: <abc@example.com>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Hello Bob,\r\n\
\r\n\
Lunch at noon?\r\n\
\r\n\
-- Alice\r\n";

const MULTIPART_ALTERNATIVE: &[u8] = b"\
From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>\r\n\
Subject: With HTML\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/alternative; boundary=\"BOUND\"\r\n\
\r\n\
--BOUND\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Plain body.\r\n\
--BOUND\r\n\
Content-Type: text/html; charset=utf-8\r\n\
\r\n\
<p>HTML body.</p>\r\n\
--BOUND--\r\n";

const MIXED_WITH_ATTACHMENT: &[u8] = b"\
From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>\r\n\
Subject: Here is the file\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"MIX\"\r\n\
\r\n\
--MIX\r\n\
Content-Type: text/plain\r\n\
\r\n\
See attached.\r\n\
--MIX\r\n\
Content-Type: application/octet-stream\r\n\
Content-Disposition: attachment; filename=\"report.bin\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
aGVsbG8=\r\n\
--MIX--\r\n";

#[test]
fn simple_plaintext_parses() {
    let mut p = MailParserFrontend::new();
    let msg = p
        .parse(SIMPLE_PLAINTEXT, ParseMode::Tolerant, &ResourceLimits::DEFAULT)
        .expect("parse");
    assert_eq!(msg.raw_size as usize, SIMPLE_PLAINTEXT.len());
    assert!(msg.is_clean(), "unexpected diagnostics: {:?}", msg.diagnostics);
    let primary = msg.primary_text().expect("text body");
    match &primary.body {
        ParsedPartBody::Text(s) => {
            assert!(s.contains("Hello Bob"));
            assert!(s.contains("Lunch at noon?"));
        }
        other => panic!("expected text body, got {:?}", other),
    }
}

#[test]
fn simple_plaintext_headers_are_present() {
    let mut p = MailParserFrontend::new();
    let msg = p
        .parse(SIMPLE_PLAINTEXT, ParseMode::Tolerant, &ResourceLimits::DEFAULT)
        .unwrap();
    let names: Vec<&str> = msg.headers.iter().map(|h| h.name.as_str()).collect();
    assert!(names.contains(&"From"));
    assert!(names.contains(&"To"));
    assert!(names.contains(&"Subject"));
    assert!(names.contains(&"Message-ID"));
}

#[test]
fn multipart_alternative_has_text_and_html() {
    let mut p = MailParserFrontend::new();
    let msg = p
        .parse(
            MULTIPART_ALTERNATIVE,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
        )
        .expect("parse");
    assert_eq!(msg.text_body_parts.len(), 1);
    assert_eq!(msg.html_body_parts.len(), 1);
    match &msg.primary_text().unwrap().body {
        ParsedPartBody::Text(s) => assert!(s.contains("Plain body.")),
        other => panic!("{:?}", other),
    }
    match &msg.primary_html().unwrap().body {
        ParsedPartBody::Html(s) => assert!(s.contains("<p>HTML body.</p>")),
        other => panic!("{:?}", other),
    }
}

#[test]
fn attachment_parts_are_recognized() {
    let mut p = MailParserFrontend::new();
    let msg = p
        .parse(
            MIXED_WITH_ATTACHMENT,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
        )
        .expect("parse");
    assert_eq!(msg.attachment_parts.len(), 1);
    let att = &msg.parts[msg.attachment_parts[0]];
    assert_eq!(att.filename.as_deref(), Some("report.bin"));
    match &att.body {
        ParsedPartBody::Binary(b) => assert_eq!(b, b"hello"),
        other => panic!("expected binary, got {:?}", other),
    }
    assert_eq!(att.disposition.as_deref(), Some("attachment"));
}

#[test]
fn message_over_size_limit_is_rejected_before_parse() {
    let mut p = MailParserFrontend::new();
    let mut big = Vec::from(SIMPLE_PLAINTEXT);
    big.extend(std::iter::repeat(b'x').take(32 * 1024));
    let err = p
        .parse(&big, ParseMode::Tolerant, &tight_limits())
        .unwrap_err();
    assert_eq!(err.code, wasmos_email_types::ErrorCode::InvalidArgument);
    assert!(err.message.contains("exceeds"));
}

#[test]
fn garbled_bytes_fail_malformed() {
    let mut p = MailParserFrontend::new();
    let err = p
        .parse(&[0xff; 32], ParseMode::Strict, &ResourceLimits::DEFAULT)
        .unwrap_err();
    assert_eq!(err.code, wasmos_email_types::ErrorCode::MalformedMessage);
}

#[test]
fn decoded_part_over_limit_warns_in_tolerant() {
    let mut p = MailParserFrontend::new();
    // Two text parts; the second exceeds the per-part decoded limit.
    let big_payload: String = std::iter::repeat('x').take(2000).collect();
    let body = format!(
        "From: a@example.com\r\n\
         To: b@example.com\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=X\r\n\
         \r\n\
         --X\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         small\r\n\
         --X\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         {}\r\n\
         --X--\r\n",
        big_payload
    );
    let mut limits = tight_limits();
    limits.max_decoded_part_bytes = 512;
    let msg = p
        .parse(body.as_bytes(), ParseMode::Tolerant, &limits)
        .expect("tolerant parse should succeed with diagnostic");
    assert!(
        msg.diagnostics
            .iter()
            .any(|d| matches!(d.severity, DiagnosticSeverity::Warning)
                && matches!(d.code, DiagnosticCode::FramingIrregularity { .. })),
        "expected framing irregularity warning; got {:?}",
        msg.diagnostics
    );
}

#[test]
fn decoded_part_over_limit_fails_in_strict() {
    let mut p = MailParserFrontend::new();
    let big_payload: String = std::iter::repeat('x').take(2000).collect();
    let body = format!(
        "From: a@example.com\r\n\
         To: b@example.com\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         {}\r\n",
        big_payload
    );
    let mut limits = tight_limits();
    limits.max_decoded_part_bytes = 512;
    let err = p
        .parse(body.as_bytes(), ParseMode::Strict, &limits)
        .unwrap_err();
    assert_eq!(err.code, wasmos_email_types::ErrorCode::MalformedMessage);
}

#[test]
fn oversized_header_is_truncated_with_warning_in_tolerant() {
    let mut p = MailParserFrontend::new();
    let big_val: String = std::iter::repeat('a').take(1024).collect();
    let body = format!(
        "From: a@example.com\r\n\
         To: b@example.com\r\n\
         Subject: ok\r\n\
         X-Huge: {}\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         body\r\n",
        big_val
    );
    let mut limits = tight_limits();
    limits.max_header_length = 128;
    let msg = p
        .parse(body.as_bytes(), ParseMode::Tolerant, &limits)
        .expect("tolerant");
    let any_over = msg
        .diagnostics
        .iter()
        .any(|d| matches!(d.code, DiagnosticCode::OversizedHeader { .. }));
    assert!(any_over, "no oversized-header diagnostic: {:?}", msg.diagnostics);
    let truncated = msg
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("X-Huge"))
        .expect("x-huge preserved");
    assert!(truncated.value.len() <= limits.max_header_length as usize);
}

#[test]
fn nested_message_rfc822_is_flattened() {
    let mut p = MailParserFrontend::new();
    let body = b"\
From: outer@example.com\r\n\
To: dest@example.com\r\n\
MIME-Version: 1.0\r\n\
Content-Type: message/rfc822\r\n\
\r\n\
From: inner@example.com\r\n\
To: dest2@example.com\r\n\
Subject: nested\r\n\
Content-Type: text/plain\r\n\
\r\n\
nested body\r\n";
    let msg = p
        .parse(body, ParseMode::Tolerant, &ResourceLimits::DEFAULT)
        .expect("parse");
    assert!(
        msg.parts.len() >= 2,
        "expected nested flat parts, got {}",
        msg.parts.len()
    );
    let inner_text = msg
        .parts
        .iter()
        .find_map(|p| match &p.body {
            ParsedPartBody::Text(s) if s.contains("nested body") => Some(s.clone()),
            _ => None,
        })
        .expect("inner text present");
    assert!(inner_text.contains("nested body"));
}

#[test]
fn clean_message_round_trips_via_offsets() {
    let mut p = MailParserFrontend::new();
    let msg = p
        .parse(SIMPLE_PLAINTEXT, ParseMode::Tolerant, &ResourceLimits::DEFAULT)
        .expect("parse");
    let root = &msg.parts[0];
    assert_eq!(root.offset_header, 0);
    assert!(root.offset_body > root.offset_header);
    assert!(root.offset_end as usize <= SIMPLE_PLAINTEXT.len());
    let raw_body =
        &SIMPLE_PLAINTEXT[root.offset_body as usize..root.offset_end as usize];
    assert!(raw_body.starts_with(b"Hello Bob"));
}

#[test]
fn preservation_mode_accepts_tolerant_shaped_input() {
    let mut p = MailParserFrontend::new();
    let msg = p
        .parse(
            MULTIPART_ALTERNATIVE,
            ParseMode::Preservation,
            &ResourceLimits::DEFAULT,
        )
        .expect("preservation");
    assert_eq!(msg.mode, ParseMode::Preservation);
}

#[test]
fn transfer_encoding_classified_for_base64() {
    use wasmos_email_mime::PartTransferEncoding;
    let mut p = MailParserFrontend::new();
    let msg = p
        .parse(
            MIXED_WITH_ATTACHMENT,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
        )
        .expect("parse");
    let att = &msg.parts[msg.attachment_parts[0]];
    assert_eq!(att.transfer_encoding, PartTransferEncoding::Base64);
}
