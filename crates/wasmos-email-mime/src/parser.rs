//! Parser contract, parse-mode policy, and the owned parsed view.
//!
//! [`Parser`] is the trait every parse frontend implements; the
//! concrete `MailParserFrontend` in [`crate::frontend`] wraps
//! `mail-parser` with resource-limit enforcement and diagnostic
//! emission.
//!
//! The parsed view is deliberately **owned** — no borrow of the
//! input bytes crosses out. `mail-parser`'s `Message<'x>` shape is
//! tied to the input buffer, which is the exact shape R0-15 /
//! directive §13.4 wants to avoid retaining for large attachments.
//! Owned decoded text/binary bodies keep the whole-buffer path
//! correct; the streaming body path lands in S2.2.

use crate::diagnostics::Diagnostic;
use crate::limits::ResourceLimits;
use wasmos_email_types::{ContentDigest, EmailError};

/// Which parsing policy to apply. See directive §13.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseMode {
    /// Standards-strict: any recoverable irregularity escalates to
    /// `Error` severity and the parse fails.
    Strict,
    /// Tolerant: recoverable irregularities are reported as
    /// `Warning` diagnostics; the parse continues. Default for
    /// ingestion of real-world email.
    Tolerant,
    /// Preservation: parse enough to expose a traversable structure
    /// while keeping every raw part verbatim. Suitable for archival /
    /// forensic use where original bytes must not be modified.
    /// Implemented identically to [`Self::Tolerant`] in the owned
    /// view — the preservation guarantee is on the store-side raw
    /// blob, not the parser.
    Preservation,
}

/// Owned, provider-independent parsed view of one RFC 5322 message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMessage {
    /// Top-level headers of the outer message, in the order they
    /// appeared on the wire.
    pub headers: Vec<ParsedHeader>,

    /// Flat vector of every MIME part discovered in the tree, in a
    /// pre-order walk. Index 0 is the root message's body part;
    /// nested `multipart/*` and `message/rfc822` parts contribute
    /// subsequent entries. Use [`ParsedPart::children`] to walk the
    /// tree structurally.
    pub parts: Vec<ParsedPart>,

    /// Indices into [`Self::parts`] that represent the message's
    /// user-visible text alternatives, in display order.
    pub text_body_parts: Vec<usize>,

    /// Indices into [`Self::parts`] that represent the message's
    /// HTML alternatives, in display order.
    pub html_body_parts: Vec<usize>,

    /// Indices into [`Self::parts`] that represent attachments.
    pub attachment_parts: Vec<usize>,

    /// Byte length of the raw message handed to the parser.
    pub raw_size: u64,

    /// Diagnostics accumulated during the parse. In
    /// [`ParseMode::Strict`] a diagnostic of [`crate::DiagnosticSeverity::Error`]
    /// escalates to an `EmailError` and the parse fails; in
    /// [`ParseMode::Tolerant`] / [`ParseMode::Preservation`] the
    /// vector is returned alongside the parsed view.
    pub diagnostics: Vec<Diagnostic>,

    /// Parse mode the view was produced under.
    pub mode: ParseMode,
}

impl ParsedMessage {
    /// `true` when no diagnostics of severity `Warning` or higher
    /// were recorded.
    pub fn is_clean(&self) -> bool {
        self.diagnostics
            .iter()
            .all(|d| matches!(d.severity, crate::diagnostics::DiagnosticSeverity::Info))
    }

    /// Return the first text/plain body, if any.
    pub fn primary_text(&self) -> Option<&ParsedPart> {
        self.text_body_parts
            .first()
            .and_then(|i| self.parts.get(*i))
    }

    /// Return the first text/html body, if any.
    pub fn primary_html(&self) -> Option<&ParsedPart> {
        self.html_body_parts
            .first()
            .and_then(|i| self.parts.get(*i))
    }
}

/// One MIME part in the owned parsed view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPart {
    /// Headers on this part specifically (not the outer message's).
    pub headers: Vec<ParsedHeader>,

    /// Parsed Content-Type: `(media_type, subtype)`. Normalized to
    /// ASCII lowercase; `None` when the part lacks a Content-Type
    /// (treated as `text/plain` per RFC 2045 §5.2).
    pub content_type: Option<(String, String)>,

    /// Parsed Content-Type parameters (e.g., `charset`, `name`,
    /// `boundary`), with ASCII-lowercased keys. Values are preserved
    /// verbatim, pre-decoded from RFC 2231 continuations by
    /// `mail-parser`.
    pub content_type_params: Vec<(String, String)>,

    /// Parsed Content-Disposition (`attachment` or `inline` or
    /// `None`), ASCII-lowercased.
    pub disposition: Option<String>,

    /// `filename` attribute of Content-Disposition (RFC 2231
    /// continuations already joined by mail-parser).
    pub filename: Option<String>,

    /// MIME `Content-ID:` header value with angle brackets stripped.
    pub content_id: Option<String>,

    /// Transfer encoding mail-parser reports for this part. Recorded
    /// for audit; the decoded bytes in [`Self::body`] have already
    /// had it applied.
    pub transfer_encoding: PartTransferEncoding,

    /// Decoded body of the part.
    pub body: ParsedPartBody,

    /// Indices into [`ParsedMessage::parts`] for this part's
    /// children (non-empty only when [`Self::body`] is
    /// [`ParsedPartBody::Multipart`] or [`ParsedPartBody::Message`]).
    pub children: Vec<usize>,

    /// Byte offset into the original message where this part's
    /// headers began.
    pub offset_header: u64,

    /// Byte offset into the original message where this part's body
    /// began (just past the end of its headers).
    pub offset_body: u64,

    /// Byte offset one past the last byte of the part.
    pub offset_end: u64,
}

impl ParsedPart {
    /// Total byte length of the raw part (headers + body + framing).
    pub fn raw_len(&self) -> u64 {
        self.offset_end.saturating_sub(self.offset_header)
    }

    /// Decoded body byte length.
    pub fn body_len(&self) -> u64 {
        match &self.body {
            ParsedPartBody::Text(s) | ParsedPartBody::Html(s) => s.len() as u64,
            ParsedPartBody::Binary(b) | ParsedPartBody::InlineBinary(b) => b.len() as u64,
            ParsedPartBody::Multipart | ParsedPartBody::Message => 0,
            ParsedPartBody::Streamed { bytes_written, .. } => *bytes_written,
        }
    }

    /// `true` when this part is classified as an attachment.
    pub fn is_attachment(&self) -> bool {
        matches!(self.disposition.as_deref(), Some("attachment"))
            || matches!(
                &self.body,
                ParsedPartBody::Binary(_) | ParsedPartBody::Streamed { .. }
            )
    }
}

/// Decoded body of one MIME part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedPartBody {
    /// `text/*` decoded to Unicode (charset conversion applied by
    /// `mail-parser` via `encoding_rs`).
    Text(String),
    /// `text/html` decoded to Unicode.
    Html(String),
    /// Non-text part, Content-Transfer-Encoding already applied.
    Binary(Vec<u8>),
    /// Inline (cid-referenced) binary part.
    InlineBinary(Vec<u8>),
    /// `multipart/*` — children live at indices in
    /// [`ParsedPart::children`].
    Multipart,
    /// `message/rfc822` — the nested message occupies the next
    /// entries in [`ParsedMessage::parts`]; `children` points to its
    /// top-level body part.
    Message,
    /// Body was diverted to a caller-supplied sink by
    /// [`crate::StreamingParser::parse_streaming`]. The decoded
    /// bytes are **not** retained in the parsed view; the digest
    /// and length are the handle the caller uses to recover them
    /// from wherever the factory put them.
    Streamed {
        /// Blake3 digest of the bytes written to the sink.
        digest: ContentDigest,
        /// Byte count the sink reported on finalize.
        bytes_written: u64,
        /// MIME media type (`type/subtype`), ASCII-lowercased.
        media_type: Option<String>,
    },
}

/// Content-Transfer-Encoding of a part, recorded for audit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartTransferEncoding {
    /// Identity / 7bit / 8bit / binary (no decoding step).
    None,
    /// RFC 2045 quoted-printable, decoded.
    QuotedPrintable,
    /// RFC 2045 base64, decoded.
    Base64,
}

/// One header field in the owned parsed view. Owned because the
/// parsed `ParsedMessage` outlives the input bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHeader {
    /// Header name in its canonical capitalization, as emitted by
    /// `mail-parser`.
    pub name: String,
    /// Header value as decoded by `mail-parser`:
    /// RFC 2047 encoded-words become proper Unicode here.
    pub value: String,
    /// Byte offset into the raw message where this header started.
    pub offset: u64,
}

/// Contract for a MIME parser frontend.
///
/// Implementations are expected to be deterministic given the same
/// input, mode, and limits — the differential harness in a follow-on
/// slice relies on that.
pub trait Parser {
    /// Parse the given message bytes under the given mode and
    /// limits. Returns the parsed view (with any diagnostics
    /// collected during the parse) or an [`EmailError`] when the
    /// mode or limits make continuation impossible.
    fn parse(
        &mut self,
        bytes: &[u8],
        mode: ParseMode,
        limits: &ResourceLimits,
    ) -> Result<ParsedMessage, EmailError>;
}
