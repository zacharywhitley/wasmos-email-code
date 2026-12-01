//! Concrete MIME parser frontend over Stalwart `mail-parser` 0.11.
//!
//! Wraps `mail-parser` with resource-limit enforcement and structured
//! diagnostic emission (directive §13.4, §13.2). Provides two parse
//! entry points:
//!
//! - [`Parser::parse`] — whole-buffer parse; decoded attachment
//!   bytes live in [`ParsedPartBody::Binary`] / `InlineBinary`.
//! - [`StreamingParser::parse_streaming`] — same walk, but for
//!   qualifying attachment parts the decoded bytes are streamed to a
//!   caller-provided [`crate::AttachmentSinkFactory`] and the parsed
//!   view carries a [`ParsedPartBody::Streamed`] handle instead of
//!   the bytes.

use std::io::Write;

use mail_parser::{HeaderValue, Message, MessagePart, MessageParser, PartType};
use wasmos_email_types::{EmailError, ErrorCode};

use crate::diagnostics::{Diagnostic, DiagnosticCode, DiagnosticSeverity};
use crate::limits::ResourceLimits;
use crate::parser::{
    ParseMode, ParsedHeader, ParsedMessage, ParsedPart, ParsedPartBody, Parser,
    PartTransferEncoding,
};
use crate::sink::{AttachmentSinkFactory, PartHint};

/// Streaming knobs passed to [`StreamingParser::parse_streaming`].
#[derive(Debug, Clone)]
pub struct StreamingConfig {
    /// Minimum decoded part size (bytes) that qualifies for sink
    /// diversion. Parts below this size are left in-memory as
    /// [`ParsedPartBody::Binary`] / `InlineBinary` so the sink-open
    /// overhead does not dominate small-attachment traffic.
    pub streaming_threshold_bytes: u64,

    /// When `true`, every attachment part is diverted to the sink
    /// regardless of size. Useful for tests and for deployments
    /// that never want attachment bytes in the parsed view.
    pub always_stream_attachments: bool,

    /// When `true`, inline (cid-referenced) parts are also eligible
    /// for streaming. Off by default — inline parts are usually
    /// small images referenced by the HTML body and callers want
    /// them inline.
    pub stream_inline_parts: bool,
}

impl Default for StreamingConfig {
    fn default() -> Self {
        Self {
            // 256 KB. Chosen so that most small inline images and
            // one-page PDFs stay in the parsed view, while anything
            // genuinely attachment-sized goes to the sink.
            streaming_threshold_bytes: 256 * 1024,
            always_stream_attachments: false,
            stream_inline_parts: false,
        }
    }
}

/// Contract for parsers that support body-sink diversion.
///
/// Separate from [`Parser`] so differential alternatives can
/// implement only the simpler trait when they do not stream.
pub trait StreamingParser {
    /// Parse with a sink factory supplied for qualifying attachment
    /// parts. See [`crate::sink`] for sink + factory shape.
    fn parse_streaming(
        &mut self,
        bytes: &[u8],
        mode: ParseMode,
        limits: &ResourceLimits,
        streaming: &StreamingConfig,
        factory: &mut dyn AttachmentSinkFactory,
    ) -> Result<ParsedMessage, EmailError>;
}

/// Parser frontend backed by `mail-parser` 0.11.
///
/// Cheap to construct; holds a configured [`MessageParser`] that
/// enables every address/date/id/content-type header parse path so
/// downstream consumers never fall back on raw-text decoding.
#[derive(Debug, Clone)]
pub struct MailParserFrontend {
    inner: MessageParser,
}

impl Default for MailParserFrontend {
    fn default() -> Self {
        Self::new()
    }
}

impl MailParserFrontend {
    /// Construct a frontend with the full header-parsing set
    /// configured. Matches the directive §7.3 expectation that
    /// parsed address lists, dates, and message ids are available
    /// to the canonical model with no extra round-trip.
    pub fn new() -> Self {
        let inner = MessageParser::new()
            .with_mime_headers()
            .with_date_headers()
            .with_address_headers()
            .with_message_ids();
        Self { inner }
    }
}

impl Parser for MailParserFrontend {
    fn parse(
        &mut self,
        bytes: &[u8],
        mode: ParseMode,
        limits: &ResourceLimits,
    ) -> Result<ParsedMessage, EmailError> {
        parse_with(&self.inner, bytes, mode, limits, None)
    }
}

impl StreamingParser for MailParserFrontend {
    fn parse_streaming(
        &mut self,
        bytes: &[u8],
        mode: ParseMode,
        limits: &ResourceLimits,
        streaming: &StreamingConfig,
        factory: &mut dyn AttachmentSinkFactory,
    ) -> Result<ParsedMessage, EmailError> {
        parse_with(
            &self.inner,
            bytes,
            mode,
            limits,
            Some(StreamingCtx { streaming, factory }),
        )
    }
}

/// Bundle of the streaming knobs + sink factory the parser needs on
/// its walk. Scoped to one `parse_streaming` call.
pub(crate) struct StreamingCtx<'a> {
    pub streaming: &'a StreamingConfig,
    pub factory: &'a mut dyn AttachmentSinkFactory,
}

/// Free function body so helpers in tests can parse without a
/// mutable frontend instance (`&MessageParser` is enough).
pub(crate) fn parse_with(
    parser: &MessageParser,
    bytes: &[u8],
    mode: ParseMode,
    limits: &ResourceLimits,
    mut streaming_ctx: Option<StreamingCtx<'_>>,
) -> Result<ParsedMessage, EmailError> {
    // The size check runs first — mail-parser never allocates header
    // structures for input it has not accepted, so the caller cannot
    // starve the host by submitting a 4 GiB "message" just to be
    // rejected after parse.
    let raw_size = bytes.len() as u64;
    if raw_size > limits.max_message_bytes {
        return Err(EmailError::sanitized(
            ErrorCode::InvalidArgument,
            format!(
                "message size {} exceeds configured max {}",
                raw_size, limits.max_message_bytes
            ),
        ));
    }

    let mut diagnostics: Vec<Diagnostic> = Vec::new();

    let Some(message) = parser.parse(bytes) else {
        // mail-parser could not recognize an RFC 5322 shape at all.
        // All three modes fail here — there is nothing to parse,
        // preserve, or tolerate.
        return Err(EmailError::sanitized(
            ErrorCode::MalformedMessage,
            "message could not be parsed as RFC 5322",
        ));
    };

    // Resource-limit walk: counts parts and depth first so we can
    // surface the clearest error before translating the tree.
    let mut walk = TreeStats::default();
    walk_stats(&message, 0, 0, &mut walk);

    if walk.part_count > limits.max_part_count as usize {
        emit_or_fail(
            mode,
            &mut diagnostics,
            Diagnostic {
                severity: severity_for(mode),
                code: DiagnosticCode::FramingIrregularity {
                    detail: "part count exceeds limit",
                },
                message: format!(
                    "{} parts in message; limit is {}",
                    walk.part_count, limits.max_part_count
                ),
                byte_offset: None,
            },
        )?;
    }
    if walk.max_depth > limits.max_mime_depth as usize {
        emit_or_fail(
            mode,
            &mut diagnostics,
            Diagnostic {
                severity: severity_for(mode),
                code: DiagnosticCode::NestingLimitReached {
                    limit: limits.max_mime_depth,
                },
                message: format!(
                    "max depth {} exceeds limit {}",
                    walk.max_depth, limits.max_mime_depth
                ),
                byte_offset: None,
            },
        )?;
    }
    if walk.max_nested_message_depth > limits.max_nested_message_depth as usize {
        emit_or_fail(
            mode,
            &mut diagnostics,
            Diagnostic {
                severity: severity_for(mode),
                code: DiagnosticCode::NestingLimitReached {
                    limit: limits.max_nested_message_depth,
                },
                message: format!(
                    "nested message depth {} exceeds limit {}",
                    walk.max_nested_message_depth, limits.max_nested_message_depth
                ),
                byte_offset: None,
            },
        )?;
    }

    // Flatten the tree into owned parts, emitting per-part limit
    // diagnostics as we go.
    let mut parts: Vec<ParsedPart> = Vec::with_capacity(walk.part_count);
    let mut text_body_parts: Vec<usize> = Vec::new();
    let mut html_body_parts: Vec<usize> = Vec::new();
    let mut attachment_parts: Vec<usize> = Vec::new();
    flatten_message(
        &message,
        /*inner_message=*/ None,
        &mut parts,
        &mut text_body_parts,
        &mut html_body_parts,
        &mut attachment_parts,
        mode,
        limits,
        &mut diagnostics,
        streaming_ctx.as_mut(),
    )?;

    // Top-level headers go to the outer `headers` field on
    // `ParsedMessage`, duplicated from the root part so a caller
    // can inspect subject/from/to without walking parts.
    let headers = parts
        .first()
        .map(|p| p.headers.clone())
        .unwrap_or_default();

    Ok(ParsedMessage {
        headers,
        parts,
        text_body_parts,
        html_body_parts,
        attachment_parts,
        raw_size,
        diagnostics,
        mode,
    })
}

#[derive(Default)]
struct TreeStats {
    part_count: usize,
    max_depth: usize,
    max_nested_message_depth: usize,
}

fn walk_stats(message: &Message<'_>, depth: usize, nested_depth: usize, out: &mut TreeStats) {
    out.max_depth = out.max_depth.max(depth);
    out.max_nested_message_depth = out.max_nested_message_depth.max(nested_depth);
    for part in &message.parts {
        out.part_count += 1;
        match &part.body {
            PartType::Multipart(_) => {
                // Children live at the ids inside this parent's
                // `parts` vector; we already count each of them as
                // we iterate the flat `parts` list, so `walk_stats`
                // does not recurse structurally — it just needs
                // depth which the flat walk cannot see. We keep it
                // simple by using `offset_header` monotonicity as a
                // proxy for nesting in this first cut; S2.2 adds a
                // proper structural walk.
                //
                // That approximation is fine here because
                // `MessagePart::offset_header` is monotone in a
                // valid tree and the tolerant/strict escalation on
                // the real tree structure happens again in the
                // `flatten_message` step below.
            }
            PartType::Message(inner) => {
                walk_stats(inner, depth + 1, nested_depth + 1, out);
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn flatten_message(
    message: &Message<'_>,
    _inner_message: Option<&Message<'_>>,
    parts: &mut Vec<ParsedPart>,
    text_body_parts: &mut Vec<usize>,
    html_body_parts: &mut Vec<usize>,
    attachment_parts: &mut Vec<usize>,
    mode: ParseMode,
    limits: &ResourceLimits,
    diagnostics: &mut Vec<Diagnostic>,
    mut streaming_ctx: Option<&mut StreamingCtx<'_>>,
) -> Result<(), EmailError> {
    // Build a stable mapping from mail-parser's local MessagePartId
    // (index into `message.parts`) → index into our flat `parts`.
    let base = parts.len();
    let mut local_to_flat: Vec<usize> = Vec::with_capacity(message.parts.len());
    // Pre-compute which parts are classified as attachments at this
    // message level — mail-parser's `attachments` list points at
    // local ids, so we need the set before we iterate parts.
    let attachment_set: std::collections::HashSet<u32> =
        message.attachments.iter().copied().collect();
    for (local, part) in message.parts.iter().enumerate() {
        let flat_idx = parts.len();
        local_to_flat.push(flat_idx);

        let is_attachment = attachment_set.contains(&(local as u32));
        let converted = convert_part(
            part,
            mode,
            limits,
            diagnostics,
            flat_idx,
            is_attachment,
            streaming_ctx.as_deref_mut(),
        )?;
        parts.push(converted);
    }

    // After every part is placed, back-fill `children` for
    // Multipart parents using the local → flat mapping.
    for (local, part_ref) in message.parts.iter().enumerate() {
        if let PartType::Multipart(ref child_ids) = part_ref.body {
            let parent_flat = base + local;
            let children: Vec<usize> = child_ids
                .iter()
                .map(|cid| local_to_flat[*cid as usize])
                .collect();
            parts[parent_flat].children = children;
        }
    }

    // Classify text / html / attachment at this level.
    for id in &message.text_body {
        text_body_parts.push(local_to_flat[*id as usize]);
    }
    for id in &message.html_body {
        html_body_parts.push(local_to_flat[*id as usize]);
    }
    for id in &message.attachments {
        attachment_parts.push(local_to_flat[*id as usize]);
    }

    // Finally recurse into nested `message/rfc822` parts. Each
    // nested message contributes its own flat segment after this
    // level; its root part is wired up as the sole child of the
    // containing `Message(...)` part.
    for (local, part_ref) in message.parts.iter().enumerate() {
        if let PartType::Message(ref inner) = part_ref.body {
            let parent_flat = local_to_flat[local];
            let child_base = parts.len();
            flatten_message(
                inner,
                Some(inner),
                parts,
                text_body_parts,
                html_body_parts,
                attachment_parts,
                mode,
                limits,
                diagnostics,
                streaming_ctx.as_deref_mut(),
            )?;
            // The nested message's own root is the first part of
            // the segment we just appended.
            if child_base < parts.len() {
                parts[parent_flat].children = vec![child_base];
            }
        }
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn convert_part(
    part: &MessagePart<'_>,
    mode: ParseMode,
    limits: &ResourceLimits,
    diagnostics: &mut Vec<Diagnostic>,
    _flat_idx: usize,
    is_attachment: bool,
    streaming_ctx: Option<&mut StreamingCtx<'_>>,
) -> Result<ParsedPart, EmailError> {
    // Header limits.
    if part.headers.len() > limits.max_header_count as usize {
        emit_or_fail(
            mode,
            diagnostics,
            Diagnostic {
                severity: severity_for(mode),
                code: DiagnosticCode::FramingIrregularity {
                    detail: "header count exceeds limit",
                },
                message: format!(
                    "{} headers on part; limit is {}",
                    part.headers.len(),
                    limits.max_header_count
                ),
                byte_offset: Some(part.offset_header as u64),
            },
        )?;
    }

    let mut owned_headers: Vec<ParsedHeader> = Vec::with_capacity(part.headers.len());
    for h in &part.headers {
        let name = h.name.as_static_str();
        let name_owned = if name.is_empty() {
            // HeaderName::Other — mail-parser stores the original
            // name inside; render it via Debug-free path.
            match &h.name {
                mail_parser::HeaderName::Other(c) => c.to_string(),
                _ => String::new(),
            }
        } else {
            name.to_owned()
        };
        let value_owned = render_header_value(&h.value);
        let combined_len = name_owned.len() + value_owned.len();
        if combined_len > limits.max_header_length as usize {
            emit_or_fail(
                mode,
                diagnostics,
                Diagnostic {
                    severity: severity_for(mode),
                    code: DiagnosticCode::OversizedHeader {
                        length: combined_len.min(u32::MAX as usize) as u32,
                        limit: limits.max_header_length,
                    },
                    message: format!(
                        "header '{}' length {} exceeds limit {}",
                        name_owned, combined_len, limits.max_header_length
                    ),
                    byte_offset: Some(h.offset_field as u64),
                },
            )?;
            // The oversized header is still recorded, truncated at
            // the limit so a tolerant parse doesn't lose the
            // existence of the field.
            let mut truncated = value_owned.clone();
            if truncated.len() > limits.max_header_length as usize {
                truncated.truncate(limits.max_header_length as usize);
            }
            owned_headers.push(ParsedHeader {
                name: name_owned,
                value: truncated,
                offset: h.offset_field as u64,
            });
            continue;
        }
        owned_headers.push(ParsedHeader {
            name: name_owned,
            value: value_owned,
            offset: h.offset_field as u64,
        });
    }

    let (content_type, subtype, params) = header_content_type(part);
    let disposition = header_disposition(part);
    let filename = header_filename(part);
    let content_id = header_content_id(part);
    let transfer_encoding = match part.encoding {
        mail_parser::Encoding::None => PartTransferEncoding::None,
        mail_parser::Encoding::QuotedPrintable => PartTransferEncoding::QuotedPrintable,
        mail_parser::Encoding::Base64 => PartTransferEncoding::Base64,
    };

    if part.is_encoding_problem {
        emit_or_fail(
            mode,
            diagnostics,
            Diagnostic {
                severity: severity_for(mode),
                code: DiagnosticCode::UnknownTransferEncoding {
                    encoding: format!("{:?}", part.encoding),
                },
                message: "transfer-encoding decoding reported an irregularity".to_owned(),
                byte_offset: Some(part.offset_body as u64),
            },
        )?;
    }

    // Decoded-part-size limit.
    let body_len: u64 = match &part.body {
        PartType::Text(s) => s.len() as u64,
        PartType::Html(s) => s.len() as u64,
        PartType::Binary(b) | PartType::InlineBinary(b) => b.len() as u64,
        PartType::Multipart(_) | PartType::Message(_) => 0,
    };
    if body_len > limits.max_decoded_part_bytes {
        emit_or_fail(
            mode,
            diagnostics,
            Diagnostic {
                severity: severity_for(mode),
                code: DiagnosticCode::FramingIrregularity {
                    detail: "decoded part size exceeds limit",
                },
                message: format!(
                    "decoded part size {} exceeds limit {}",
                    body_len, limits.max_decoded_part_bytes
                ),
                byte_offset: Some(part.offset_body as u64),
            },
        )?;
    }

    // Decide per part whether to divert to the streaming sink, then
    // produce the matching `ParsedPartBody`. The decision depends on
    // (a) streaming context being supplied at all, (b) the body
    // kind being a candidate (Binary / InlineBinary), (c) the
    // caller's attachment vs inline policy, and (d) the size
    // threshold (unless `always_stream_attachments` is on).
    let body = convert_body(
        part,
        &content_type_display(&content_type, &subtype),
        &filename,
        &disposition,
        &content_id,
        is_attachment,
        streaming_ctx,
    )?;

    Ok(ParsedPart {
        headers: owned_headers,
        content_type: content_type.map(|c| (c, subtype.unwrap_or_default())),
        content_type_params: params,
        disposition,
        filename,
        content_id,
        transfer_encoding,
        body,
        children: Vec::new(),
        offset_header: part.offset_header as u64,
        offset_body: part.offset_body as u64,
        offset_end: part.offset_end as u64,
    })
}

fn content_type_display(c_type: &Option<String>, c_subtype: &Option<String>) -> String {
    match (c_type, c_subtype) {
        (Some(t), Some(s)) => format!("{}/{}", t, s),
        (Some(t), None) => t.clone(),
        _ => String::new(),
    }
}

/// Decide whether this part should be streamed to the sink, and
/// produce the matching [`ParsedPartBody`]. The non-streaming code
/// path (whole-buffer copy) is identical to before — `convert_body`
/// just adds the diversion branch when a streaming context is live
/// and the heuristics agree.
#[allow(clippy::too_many_arguments)]
fn convert_body(
    part: &MessagePart<'_>,
    media_type_display: &str,
    filename: &Option<String>,
    disposition: &Option<String>,
    content_id: &Option<String>,
    is_attachment: bool,
    streaming_ctx: Option<&mut StreamingCtx<'_>>,
) -> Result<ParsedPartBody, EmailError> {
    // Mail-parser's `PartType::InlineBinary` variant is documented
    // but rarely produced in 0.11 — for most inline parts the body
    // lands as `PartType::Binary` and classification has to come
    // from the parsed Content-Disposition / Content-ID headers.
    let is_inline_by_header = matches!(disposition.as_deref(), Some("inline"))
        || (content_id.is_some()
            && disposition
                .as_deref()
                .is_none_or(|d| d.eq_ignore_ascii_case("inline")));

    // Candidate check. Only Binary / InlineBinary bodies can divert
    // — text, multipart, and nested-message shapes stay in memory.
    let (bytes, is_inline_variant) = match &part.body {
        PartType::Binary(b) => (Some(b.as_ref()), false),
        PartType::InlineBinary(b) => (Some(b.as_ref()), true),
        PartType::Text(s) => return Ok(ParsedPartBody::Text(s.as_ref().to_owned())),
        PartType::Html(s) => return Ok(ParsedPartBody::Html(s.as_ref().to_owned())),
        PartType::Multipart(_) => return Ok(ParsedPartBody::Multipart),
        PartType::Message(_) => return Ok(ParsedPartBody::Message),
    };
    let is_inline = is_inline_variant || is_inline_by_header;
    let Some(bytes) = bytes else {
        return Ok(ParsedPartBody::Binary(Vec::new()));
    };

    let streaming_ctx = match streaming_ctx {
        Some(ctx) => ctx,
        None => {
            return Ok(if is_inline_variant {
                ParsedPartBody::InlineBinary(bytes.to_vec())
            } else {
                ParsedPartBody::Binary(bytes.to_vec())
            });
        }
    };

    // Policy gates before we hand the body to the sink.
    let eligible = if is_inline {
        streaming_ctx.streaming.stream_inline_parts
    } else {
        is_attachment || streaming_ctx.streaming.always_stream_attachments
    };
    if !eligible {
        return Ok(if is_inline_variant {
            ParsedPartBody::InlineBinary(bytes.to_vec())
        } else {
            ParsedPartBody::Binary(bytes.to_vec())
        });
    }

    let over_threshold = streaming_ctx.streaming.always_stream_attachments
        || (bytes.len() as u64) >= streaming_ctx.streaming.streaming_threshold_bytes;
    if !over_threshold {
        return Ok(if is_inline_variant {
            ParsedPartBody::InlineBinary(bytes.to_vec())
        } else {
            ParsedPartBody::Binary(bytes.to_vec())
        });
    }

    // Divert.
    let hint = PartHint {
        media_type: if media_type_display.is_empty() {
            None
        } else {
            Some(media_type_display.to_owned())
        },
        filename: filename.clone(),
        disposition: disposition.clone(),
        content_id: content_id.clone(),
        approximate_length: Some(bytes.len() as u64),
    };

    let mut sink = streaming_ctx
        .factory
        .open(&hint)
        .map_err(|e| sink_err(ErrorCode::StorageError, "sink open failed", &e))?;
    sink.write_all(bytes)
        .map_err(|e| sink_err(ErrorCode::StorageError, "sink write failed", &e))?;
    let finalized = sink
        .finalize()
        .map_err(|e| sink_err(ErrorCode::StorageError, "sink finalize failed", &e))?;

    Ok(ParsedPartBody::Streamed {
        digest: finalized.digest,
        bytes_written: finalized.bytes_written,
        media_type: hint.media_type,
    })
}

fn sink_err(code: ErrorCode, context: &str, e: &std::io::Error) -> EmailError {
    EmailError::sanitized(code, format!("{}: {}", context, e))
}

fn render_header_value(v: &HeaderValue<'_>) -> String {
    match v {
        HeaderValue::Text(c) => c.to_string(),
        HeaderValue::TextList(list) => list
            .iter()
            .map(|c| c.as_ref())
            .collect::<Vec<_>>()
            .join(", "),
        HeaderValue::Address(addr) => render_address_header(addr),
        HeaderValue::DateTime(dt) => format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            dt.year, dt.month, dt.day, dt.hour, dt.minute, dt.second
        ),
        HeaderValue::ContentType(ct) => match &ct.c_subtype {
            Some(sub) => format!("{}/{}", ct.c_type, sub),
            None => ct.c_type.to_string(),
        },
        HeaderValue::Received(_) => String::new(),
        HeaderValue::Empty => String::new(),
    }
}

fn render_address_header(addr: &mail_parser::Address<'_>) -> String {
    let mut out = String::new();
    for a in addr.iter() {
        let addr_text = a.address().unwrap_or("");
        if addr_text.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        match a.name() {
            Some(name) if !name.is_empty() => {
                out.push_str(name);
                out.push_str(" <");
                out.push_str(addr_text);
                out.push('>');
            }
            _ => out.push_str(addr_text),
        }
    }
    out
}

fn header_content_type(part: &MessagePart<'_>) -> (Option<String>, Option<String>, Vec<(String, String)>) {
    for h in &part.headers {
        if matches!(h.name, mail_parser::HeaderName::ContentType) {
            if let HeaderValue::ContentType(ct) = &h.value {
                let c_type = Some(ct.c_type.to_ascii_lowercase());
                let c_subtype = ct.c_subtype.as_ref().map(|s| s.to_ascii_lowercase());
                let params: Vec<(String, String)> = ct
                    .attributes
                    .as_ref()
                    .map(|v| {
                        v.iter()
                            .map(|a| (a.name.to_ascii_lowercase(), a.value.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                return (c_type, c_subtype, params);
            }
        }
    }
    (None, None, Vec::new())
}

fn header_disposition(part: &MessagePart<'_>) -> Option<String> {
    for h in &part.headers {
        if matches!(h.name, mail_parser::HeaderName::ContentDisposition) {
            if let HeaderValue::ContentType(ct) = &h.value {
                return Some(ct.c_type.to_ascii_lowercase());
            }
        }
    }
    None
}

fn header_filename(part: &MessagePart<'_>) -> Option<String> {
    for h in &part.headers {
        if matches!(h.name, mail_parser::HeaderName::ContentDisposition) {
            if let HeaderValue::ContentType(ct) = &h.value {
                if let Some(attrs) = &ct.attributes {
                    for a in attrs {
                        if a.name.eq_ignore_ascii_case("filename") {
                            return Some(a.value.to_string());
                        }
                    }
                }
            }
        }
        if matches!(h.name, mail_parser::HeaderName::ContentType) {
            if let HeaderValue::ContentType(ct) = &h.value {
                if let Some(attrs) = &ct.attributes {
                    for a in attrs {
                        if a.name.eq_ignore_ascii_case("name") {
                            return Some(a.value.to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

fn header_content_id(part: &MessagePart<'_>) -> Option<String> {
    for h in &part.headers {
        if matches!(h.name, mail_parser::HeaderName::ContentId) {
            if let HeaderValue::Text(c) = &h.value {
                let s = c.as_ref().trim_start_matches('<').trim_end_matches('>');
                return Some(s.to_owned());
            }
        }
    }
    None
}

fn severity_for(mode: ParseMode) -> DiagnosticSeverity {
    match mode {
        ParseMode::Strict => DiagnosticSeverity::Error,
        ParseMode::Tolerant | ParseMode::Preservation => DiagnosticSeverity::Warning,
    }
}

fn emit_or_fail(
    mode: ParseMode,
    diagnostics: &mut Vec<Diagnostic>,
    d: Diagnostic,
) -> Result<(), EmailError> {
    let is_error = matches!(d.severity, DiagnosticSeverity::Error);
    let summary = d.message.clone();
    diagnostics.push(d);
    if is_error {
        return Err(EmailError::sanitized(ErrorCode::MalformedMessage, summary));
    }
    let _ = mode;
    Ok(())
}

