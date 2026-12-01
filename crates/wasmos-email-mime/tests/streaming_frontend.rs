//! Streaming-sink fixture tests for `MailParserFrontend`.
//!
//! Exercises every decision edge of `StreamingConfig` + the owned
//! `ParsedPartBody::Streamed` replacement for the whole-buffer path.

use wasmos_email_mime::{
    CollectingFactory, FailingFactory, MailParserFrontend, ParseMode, ParsedPartBody,
    ResourceLimits, StreamingConfig, StreamingParser,
};
use wasmos_email_types::{ContentDigest, ErrorCode};

fn build_mixed_with_attachment(attachment_decoded_bytes: &[u8]) -> Vec<u8> {
    // Base64-encode the payload inline so the frontend produces a
    // decoded Binary / Streamed body of exactly this payload.
    let b64 = base64_encode(attachment_decoded_bytes);
    let body = format!(
        "From: alice@example.com\r\n\
         To: bob@example.com\r\n\
         Subject: Streaming fixture\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: multipart/mixed; boundary=\"MIX\"\r\n\
         \r\n\
         --MIX\r\n\
         Content-Type: text/plain\r\n\
         \r\n\
         See attached.\r\n\
         --MIX\r\n\
         Content-Type: application/octet-stream\r\n\
         Content-Disposition: attachment; filename=\"payload.bin\"\r\n\
         Content-Transfer-Encoding: base64\r\n\
         \r\n\
         {}\r\n\
         --MIX--\r\n",
        b64
    );
    body.into_bytes()
}

fn base64_encode(bytes: &[u8]) -> String {
    const CHARSET: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let (b0, b1, b2) = (chunk[0], chunk.get(1).copied(), chunk.get(2).copied());
        let v = ((b0 as u32) << 16)
            | ((b1.unwrap_or(0) as u32) << 8)
            | (b2.unwrap_or(0) as u32);
        out.push(CHARSET[((v >> 18) & 0x3f) as usize] as char);
        out.push(CHARSET[((v >> 12) & 0x3f) as usize] as char);
        out.push(if b1.is_some() {
            CHARSET[((v >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if b2.is_some() {
            CHARSET[(v & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn big_attachment_bytes(size: usize) -> Vec<u8> {
    (0..size).map(|i| (i % 251) as u8).collect()
}

#[test]
fn small_attachment_stays_in_memory_by_default() {
    let payload = big_attachment_bytes(1024);
    let raw = build_mixed_with_attachment(&payload);
    let mut p = MailParserFrontend::new();
    let mut factory = CollectingFactory::new();
    let msg = p
        .parse_streaming(
            &raw,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &StreamingConfig::default(),
            &mut factory,
        )
        .expect("parse");
    assert_eq!(msg.attachment_parts.len(), 1);
    assert!(factory.is_empty(), "small attachment should not stream");
    let att = &msg.parts[msg.attachment_parts[0]];
    match &att.body {
        ParsedPartBody::Binary(b) => assert_eq!(b.as_slice(), payload.as_slice()),
        other => panic!("expected in-memory Binary, got {:?}", other),
    }
}

#[test]
fn large_attachment_streams_to_sink() {
    let payload = big_attachment_bytes(300 * 1024);
    let raw = build_mixed_with_attachment(&payload);
    let mut p = MailParserFrontend::new();
    let mut factory = CollectingFactory::new();
    let msg = p
        .parse_streaming(
            &raw,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &StreamingConfig::default(),
            &mut factory,
        )
        .expect("parse");
    assert_eq!(msg.attachment_parts.len(), 1);
    let att = &msg.parts[msg.attachment_parts[0]];
    let expected_digest = ContentDigest::of(&payload);
    match &att.body {
        ParsedPartBody::Streamed {
            digest,
            bytes_written,
            media_type,
        } => {
            assert_eq!(*digest, expected_digest);
            assert_eq!(*bytes_written, payload.len() as u64);
            assert_eq!(media_type.as_deref(), Some("application/octet-stream"));
        }
        other => panic!("expected Streamed, got {:?}", other),
    }
    let captured = factory.parts();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].bytes.as_slice(), payload.as_slice());
    assert_eq!(captured[0].digest, expected_digest);
    assert_eq!(
        captured[0].hint.filename.as_deref(),
        Some("payload.bin"),
        "filename hint propagated"
    );
    assert_eq!(
        captured[0].hint.media_type.as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(captured[0].hint.disposition.as_deref(), Some("attachment"));
    assert_eq!(
        captured[0].hint.approximate_length,
        Some(payload.len() as u64)
    );
}

#[test]
fn always_stream_overrides_threshold() {
    let payload = big_attachment_bytes(256);
    let raw = build_mixed_with_attachment(&payload);
    let mut p = MailParserFrontend::new();
    let mut factory = CollectingFactory::new();
    let config = StreamingConfig {
        always_stream_attachments: true,
        ..Default::default()
    };
    let msg = p
        .parse_streaming(
            &raw,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &config,
            &mut factory,
        )
        .unwrap();
    assert_eq!(msg.attachment_parts.len(), 1);
    assert_eq!(factory.len(), 1);
    assert!(matches!(
        &msg.parts[msg.attachment_parts[0]].body,
        ParsedPartBody::Streamed { .. }
    ));
}

#[test]
fn text_parts_never_stream() {
    let raw = b"\
From: a@example.com\r\n\
To: b@example.com\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/plain\r\n\
\r\n\
Just some text\r\n";
    let mut p = MailParserFrontend::new();
    let mut factory = CollectingFactory::new();
    let config = StreamingConfig {
        always_stream_attachments: true,
        streaming_threshold_bytes: 1,
        stream_inline_parts: true,
        ..Default::default()
    };
    let msg = p
        .parse_streaming(
            raw,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &config,
            &mut factory,
        )
        .unwrap();
    assert!(factory.is_empty(), "text parts should never stream");
    assert!(matches!(
        &msg.parts[msg.text_body_parts[0]].body,
        ParsedPartBody::Text(_)
    ));
}

#[test]
fn inline_parts_stay_in_memory_unless_opted_in() {
    // An inline-disposition binary (image) is held in mail-parser as
    // PartType::InlineBinary; by default it is NOT streamed.
    let payload = big_attachment_bytes(300 * 1024);
    let b64 = base64_encode(&payload);
    let raw = format!(
        "From: a@example.com\r\n\
         To: b@example.com\r\n\
         MIME-Version: 1.0\r\n\
         Content-Type: multipart/related; boundary=\"R\"\r\n\
         \r\n\
         --R\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         \r\n\
         <p>With image: <img src=\"cid:img1\"/></p>\r\n\
         --R\r\n\
         Content-Type: image/png\r\n\
         Content-Disposition: inline\r\n\
         Content-ID: <img1>\r\n\
         Content-Transfer-Encoding: base64\r\n\
         \r\n\
         {}\r\n\
         --R--\r\n",
        b64
    );
    let mut p = MailParserFrontend::new();
    let mut factory = CollectingFactory::new();
    let msg = p
        .parse_streaming(
            raw.as_bytes(),
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &StreamingConfig::default(),
            &mut factory,
        )
        .unwrap();
    assert!(factory.is_empty(), "inline parts should not stream by default");
    // Flip the inline-streaming knob.
    let mut factory_opt_in = CollectingFactory::new();
    let config = StreamingConfig {
        stream_inline_parts: true,
        ..Default::default()
    };
    let msg2 = p
        .parse_streaming(
            raw.as_bytes(),
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &config,
            &mut factory_opt_in,
        )
        .unwrap();
    assert_eq!(factory_opt_in.len(), 1, "inline part should stream when opted in");
    assert_eq!(msg.parts.len(), msg2.parts.len());
}

#[test]
fn failing_factory_fails_parse_with_storage_error() {
    let payload = big_attachment_bytes(300 * 1024);
    let raw = build_mixed_with_attachment(&payload);
    let mut p = MailParserFrontend::new();
    let mut factory = FailingFactory;
    let err = p
        .parse_streaming(
            &raw,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &StreamingConfig::default(),
            &mut factory,
        )
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::StorageError);
    assert!(err.message.contains("sink"));
}

#[test]
fn digest_matches_known_blake3() {
    let payload = b"hello streaming world";
    let raw = build_mixed_with_attachment(payload);
    let mut p = MailParserFrontend::new();
    let mut factory = CollectingFactory::new();
    let config = StreamingConfig {
        always_stream_attachments: true,
        ..Default::default()
    };
    let msg = p
        .parse_streaming(
            &raw,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &config,
            &mut factory,
        )
        .unwrap();
    let streamed_digest = match &msg.parts[msg.attachment_parts[0]].body {
        ParsedPartBody::Streamed { digest, .. } => *digest,
        _ => panic!("expected streamed"),
    };
    let direct_digest = ContentDigest::of(payload);
    assert_eq!(streamed_digest, direct_digest);
    assert_eq!(factory.parts()[0].digest, direct_digest);
}

#[test]
fn parse_streaming_without_qualifying_parts_matches_parse() {
    // A plaintext-only message with no attachments produces the
    // same ParsedMessage shape whether or not a factory is wired.
    let raw = b"\
From: a@example.com\r\n\
To: b@example.com\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/plain\r\n\
\r\n\
plain body\r\n";
    use wasmos_email_mime::Parser;
    let mut p = MailParserFrontend::new();
    let mut factory = CollectingFactory::new();
    let a = p
        .parse(raw, ParseMode::Tolerant, &ResourceLimits::DEFAULT)
        .unwrap();
    let b = p
        .parse_streaming(
            raw,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &StreamingConfig::default(),
            &mut factory,
        )
        .unwrap();
    assert_eq!(a.parts.len(), b.parts.len());
    assert_eq!(a.text_body_parts, b.text_body_parts);
    assert!(factory.is_empty());
}

#[test]
fn body_len_reports_streamed_size() {
    let payload = big_attachment_bytes(300 * 1024);
    let raw = build_mixed_with_attachment(&payload);
    let mut p = MailParserFrontend::new();
    let mut factory = CollectingFactory::new();
    let msg = p
        .parse_streaming(
            &raw,
            ParseMode::Tolerant,
            &ResourceLimits::DEFAULT,
            &StreamingConfig::default(),
            &mut factory,
        )
        .unwrap();
    let att = &msg.parts[msg.attachment_parts[0]];
    assert_eq!(att.body_len(), payload.len() as u64);
    assert!(att.is_attachment());
}
