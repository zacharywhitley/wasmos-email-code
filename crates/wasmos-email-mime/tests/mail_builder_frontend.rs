//! Fixture tests for `MailBuilderFrontend`.
//!
//! Covers the builder contract + SEC-11 header-injection prevention
//! + ADR-013 policy-free preservation (sanitizer hook).

use std::borrow::Cow;

use wasmos_email_mime::{
    generate_message_id, AttachmentDisposition, AttachmentSpec, BodySpec, BuildError, Builder,
    HeaderValue, MailBuilderFrontend, MailParserFrontend, MessageSpec, NoopSanitizer, ParseMode,
    ParsedPartBody, Parser, ResourceLimits, Sanitizer, SanitizerCtx,
};
use wasmos_email_types::{Address, EmailAddress};

fn addr(local: &str, domain: &str, display: Option<&str>) -> Address {
    Address {
        display_name: display.map(|s| s.to_owned()),
        email: EmailAddress {
            local_part: local.to_owned(),
            domain: domain.to_owned(),
        },
    }
}

#[test]
fn plaintext_round_trips_through_parser() {
    let spec = MessageSpec::plain(
        addr("alice", "example.com", Some("Alice")),
        addr("bob", "example.com", Some("Bob")),
        "Hello",
        "Short body.",
    );
    let bytes = MailBuilderFrontend::new()
        .build(&spec, &NoopSanitizer)
        .expect("build");

    let mut p = MailParserFrontend::new();
    let parsed = p
        .parse(&bytes, ParseMode::Tolerant, &ResourceLimits::DEFAULT)
        .expect("parse");

    // Subject preserved.
    let subject = parsed
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("Subject"))
        .map(|h| h.value.as_str());
    assert_eq!(subject, Some("Hello"));

    // Body round-trips.
    let text = parsed.primary_text().unwrap();
    match &text.body {
        ParsedPartBody::Text(t) => assert!(t.contains("Short body."), "body: {:?}", t),
        other => panic!("expected Text, got {:?}", other),
    }

    // From + To preserved.
    let from = parsed
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("From"))
        .map(|h| h.value.as_str())
        .unwrap();
    assert!(from.contains("alice@example.com"), "from: {}", from);
}

#[test]
fn multipart_alternative_noop_sanitizer_preserves_html() {
    let spec = MessageSpec {
        from: vec![addr("alice", "example.com", None)],
        to: vec![addr("bob", "example.com", None)],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("Both bodies".into()),
        body: BodySpec::Alternative {
            plain: "Hello plaintext".into(),
            html: "<p>Hello <b>HTML</b></p>".into(),
        },
        attachments: vec![],
        message_id: None,
        in_reply_to: None,
        references: vec![],
        extra_headers: vec![],
    };
    let bytes = MailBuilderFrontend::new()
        .build(&spec, &NoopSanitizer)
        .unwrap();

    let s = std::str::from_utf8(&bytes).unwrap();
    assert!(s.contains("multipart/alternative"), "not alternative: {}", s);
    assert!(s.contains("Hello plaintext"));
    // NoopSanitizer leaves HTML byte-for-byte.
    assert!(s.contains("<p>Hello <b>HTML</b></p>"));
}

#[test]
fn crlf_in_display_name_rejected() {
    let spec = MessageSpec::plain(
        addr("alice", "example.com", Some("Alice\r\nBcc: attacker@evil.com")),
        addr("bob", "example.com", None),
        "Hi",
        "body",
    );
    let err = MailBuilderFrontend::new()
        .try_build(&spec, &NoopSanitizer)
        .unwrap_err();
    match err {
        BuildError::ControlCharInHeader {
            code_point,
            byte_offset,
        } => {
            assert_eq!(code_point, 0x0D, "expected CR, got U+{:04X}", code_point);
            assert!(byte_offset > 0);
        }
        other => panic!("expected ControlCharInHeader, got {:?}", other),
    }
}

#[test]
fn crlf_in_subject_rejected() {
    let spec = MessageSpec::plain(
        addr("alice", "example.com", None),
        addr("bob", "example.com", None),
        "Normal\nX-Injected: yes",
        "body",
    );
    let err = MailBuilderFrontend::new()
        .try_build(&spec, &NoopSanitizer)
        .unwrap_err();
    assert!(matches!(err, BuildError::ControlCharInHeader { .. }));
}

#[test]
fn crlf_in_extra_header_value_rejected() {
    let spec = MessageSpec {
        from: vec![addr("alice", "example.com", None)],
        to: vec![addr("bob", "example.com", None)],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("S".into()),
        body: BodySpec::Plain("b".into()),
        attachments: vec![],
        message_id: None,
        in_reply_to: None,
        references: vec![],
        extra_headers: vec![("X-Custom".into(), "value\r\nBcc: attacker@evil.com".into())],
    };
    let err = MailBuilderFrontend::new()
        .try_build(&spec, &NoopSanitizer)
        .unwrap_err();
    assert!(matches!(err, BuildError::ControlCharInHeader { .. }));
}

#[test]
fn inline_attachment_round_trips() {
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00";
    let spec = MessageSpec {
        from: vec![addr("alice", "example.com", None)],
        to: vec![addr("bob", "example.com", None)],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("With image".into()),
        body: BodySpec::Html("<p>See <img src=\"cid:img1\"/></p>".into()),
        attachments: vec![AttachmentSpec {
            media_type: "image/png".into(),
            filename: "pixel.png".into(),
            content_id: Some("img1".into()),
            disposition: AttachmentDisposition::Inline,
            body: png_bytes.to_vec(),
        }],
        message_id: None,
        in_reply_to: None,
        references: vec![],
        extra_headers: vec![],
    };
    let bytes = MailBuilderFrontend::new()
        .build(&spec, &NoopSanitizer)
        .unwrap();

    let mut p = MailParserFrontend::new();
    let parsed = p
        .parse(&bytes, ParseMode::Tolerant, &ResourceLimits::DEFAULT)
        .unwrap();

    let found = parsed
        .parts
        .iter()
        .find(|p| p.content_id.as_deref() == Some("img1"));
    assert!(found.is_some(), "no part with content-id img1");
    let img = found.unwrap();
    assert_eq!(
        img.content_type.as_ref().map(|(t, s)| (t.as_str(), s.as_str())),
        Some(("image", "png"))
    );
    match &img.body {
        ParsedPartBody::Binary(b) | ParsedPartBody::InlineBinary(b) => {
            assert_eq!(b.as_slice(), png_bytes);
        }
        other => panic!("expected binary body, got {:?}", other),
    }
}

#[test]
fn attached_attachment_with_path_traversal_filename_is_label_only() {
    // "../etc/passwd" is a MIME label, not a filesystem path; it
    // must build without special escaping. The filename ends up in a
    // header value — the storage layer is responsible for refusing
    // to use it as a disk path.
    let spec = MessageSpec {
        from: vec![addr("a", "example.com", None)],
        to: vec![addr("b", "example.com", None)],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("Traversal".into()),
        body: BodySpec::Plain("see attached".into()),
        attachments: vec![AttachmentSpec {
            media_type: "application/octet-stream".into(),
            filename: "../etc/passwd".into(),
            content_id: None,
            disposition: AttachmentDisposition::Attached,
            body: b"root:x:0:0:root:/root:/bin/bash\n".to_vec(),
        }],
        message_id: None,
        in_reply_to: None,
        references: vec![],
        extra_headers: vec![],
    };
    let bytes = MailBuilderFrontend::new()
        .build(&spec, &NoopSanitizer)
        .expect("build must succeed; filename is a label");
    let s = std::str::from_utf8(&bytes).unwrap();
    assert!(s.contains("filename") && s.contains("etc/passwd"));
}

#[test]
fn control_char_in_filename_rejected() {
    let spec = MessageSpec {
        from: vec![addr("a", "example.com", None)],
        to: vec![addr("b", "example.com", None)],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("S".into()),
        body: BodySpec::Plain("b".into()),
        attachments: vec![AttachmentSpec {
            media_type: "application/octet-stream".into(),
            filename: "foo\r\n.bin".into(),
            content_id: None,
            disposition: AttachmentDisposition::Attached,
            body: b"xx".to_vec(),
        }],
        message_id: None,
        in_reply_to: None,
        references: vec![],
        extra_headers: vec![],
    };
    let err = MailBuilderFrontend::new()
        .try_build(&spec, &NoopSanitizer)
        .unwrap_err();
    assert!(matches!(err, BuildError::ControlCharInFilename { .. }));
}

#[test]
fn missing_from_rejected() {
    let spec = MessageSpec {
        from: vec![],
        to: vec![addr("b", "example.com", None)],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("S".into()),
        body: BodySpec::Plain("b".into()),
        attachments: vec![],
        message_id: None,
        in_reply_to: None,
        references: vec![],
        extra_headers: vec![],
    };
    let err = MailBuilderFrontend::new()
        .try_build(&spec, &NoopSanitizer)
        .unwrap_err();
    assert!(matches!(err, BuildError::MissingFrom));
}

#[test]
fn missing_recipient_rejected() {
    let spec = MessageSpec {
        from: vec![addr("a", "example.com", None)],
        to: vec![],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("S".into()),
        body: BodySpec::Plain("b".into()),
        attachments: vec![],
        message_id: None,
        in_reply_to: None,
        references: vec![],
        extra_headers: vec![],
    };
    let err = MailBuilderFrontend::new()
        .try_build(&spec, &NoopSanitizer)
        .unwrap_err();
    assert!(matches!(err, BuildError::MissingRecipient));
}

/// Inline sanitizer that strips every `<script>...</script>` block.
struct ScriptStripper;
impl Sanitizer for ScriptStripper {
    fn sanitize_html<'a>(&self, input: &'a str, _ctx: &SanitizerCtx) -> Cow<'a, str> {
        let mut out = input.to_owned();
        while let (Some(s), Some(e)) = (out.find("<script"), out.find("</script>")) {
            if e > s {
                out.replace_range(s..e + "</script>".len(), "");
            } else {
                break;
            }
        }
        Cow::Owned(out)
    }
}

#[test]
fn sanitizer_hook_rewrites_html() {
    let spec = MessageSpec {
        from: vec![addr("a", "example.com", None)],
        to: vec![addr("b", "example.com", None)],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("S".into()),
        body: BodySpec::Html("<p>ok</p><script>alert(1)</script><p>fine</p>".into()),
        attachments: vec![],
        message_id: None,
        in_reply_to: None,
        references: vec![],
        extra_headers: vec![],
    };
    let bytes = MailBuilderFrontend::new().build(&spec, &ScriptStripper).unwrap();
    let s = std::str::from_utf8(&bytes).unwrap();
    assert!(!s.contains("<script"), "sanitizer left <script>: {}", s);
    assert!(s.contains("<p>ok</p>") && s.contains("<p>fine</p>"));
}

#[test]
fn message_id_round_trips_with_brackets() {
    let spec = MessageSpec {
        from: vec![addr("a", "example.com", None)],
        to: vec![addr("b", "example.com", None)],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("S".into()),
        body: BodySpec::Plain("b".into()),
        attachments: vec![],
        message_id: Some("abc123.xyz@example.com".into()),
        in_reply_to: Some("prev@example.com".into()),
        references: vec!["r1@example.com".into(), "r2@example.com".into()],
        extra_headers: vec![],
    };
    let bytes = MailBuilderFrontend::new()
        .build(&spec, &NoopSanitizer)
        .unwrap();
    let mut p = MailParserFrontend::new();
    let parsed = p
        .parse(&bytes, ParseMode::Tolerant, &ResourceLimits::DEFAULT)
        .unwrap();
    let mid = parsed
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("Message-ID"))
        .map(|h| h.value.as_str());
    assert_eq!(mid, Some("abc123.xyz@example.com"));

    let irt = parsed
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("In-Reply-To"))
        .map(|h| h.value.as_str());
    assert_eq!(irt, Some("prev@example.com"));

    let refs = parsed
        .headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case("References"))
        .map(|h| h.value.as_str())
        .unwrap();
    assert!(refs.contains("r1@example.com"));
    assert!(refs.contains("r2@example.com"));
}

#[test]
fn generated_message_id_is_unique_per_counter() {
    let a = generate_message_id("example.com", 0);
    let b = generate_message_id("example.com", 1);
    let c = generate_message_id("example.com", 2);
    assert_ne!(a, b);
    assert_ne!(b, c);
    assert_ne!(a, c);
    assert!(a.ends_with("@example.com"));
    assert!(b.contains('@'));
}

#[test]
fn header_value_accepts_horizontal_tab_but_rejects_other_controls() {
    // Tab is legal RFC 5322 folding whitespace.
    assert!(HeaderValue::text("foo\tbar").is_ok());
    // Form feed, bell, etc. are not.
    assert!(HeaderValue::text("foo\x0cbar").is_err());
    assert!(HeaderValue::text("foo\x07bar").is_err());
    assert!(HeaderValue::text("foo\0bar").is_err());
}
