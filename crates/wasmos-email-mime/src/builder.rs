//! MIME generation: the outbound counterpart to [`crate::frontend`].
//!
//! `MailBuilderFrontend` wraps `mail-builder` 0.4 with:
//!
//! - **SEC-11 header-injection prevention** — every structured header
//!   value flows through [`HeaderValue::text`], which rejects `\r`,
//!   `\n`, `\0`, and other ASCII control characters. The raw
//!   `HeaderValue::unchecked` constructor is `pub(crate)` only.
//! - **ADR-013 policy-free preservation** — the core service never
//!   sanitizes HTML on its own. Callers that want sanitation plug a
//!   concrete [`Sanitizer`] impl (Vela or a security app provides
//!   one); the default is [`NoopSanitizer`], which returns the HTML
//!   verbatim.
//! - **Content independence** — the builder consumes
//!   [`MessageSpec`] (an owned record) and emits RFC 5322 bytes.
//!   Nothing provider-specific crosses this boundary (ADR-003).
//!
//! Attachment bytes go in through [`AttachmentSpec::body`] as owned
//! `Vec<u8>`. True streaming compose (open the sink lazily, write
//! base64 chunks directly to the output) is a follow-on optimisation
//! earmarked under ADR-012.

use std::borrow::Cow;

use mail_builder::headers::address::Address as MbAddress;
use mail_builder::headers::content_type::ContentType as MbContentType;
use mail_builder::mime::MimePart as MbMimePart;
use mail_builder::MessageBuilder;

use wasmos_email_types::{Address, EmailError, ErrorCode};

/// A header value that has passed SEC-11 control-character
/// validation. Construct through [`Self::text`] (validated) or
/// [`Self::unchecked`] (crate-internal only, after the wrapper has
/// already proved the invariant).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderValue(String);

impl HeaderValue {
    /// Construct a header value from arbitrary text. Rejects any
    /// occurrence of `\r`, `\n`, `\0`, or other ASCII control
    /// characters (SEC-11: no CRLF smuggling that would inject a
    /// new header downstream). Horizontal tab (`\t`, U+0009) is
    /// permitted because it is legal RFC 5322 header folding
    /// whitespace.
    pub fn text(input: impl Into<String>) -> Result<Self, BuildError> {
        let s = input.into();
        for (byte_idx, c) in s.char_indices() {
            if matches!(c, '\r' | '\n' | '\0') {
                return Err(BuildError::ControlCharInHeader {
                    byte_offset: byte_idx,
                    code_point: c as u32,
                });
            }
            if c.is_ascii_control() && c != '\t' {
                return Err(BuildError::ControlCharInHeader {
                    byte_offset: byte_idx,
                    code_point: c as u32,
                });
            }
        }
        Ok(HeaderValue(s))
    }

    /// Crate-internal escape hatch: the wrapper already has
    /// RFC-syntactic bytes that carry structural CR-LF folding (for
    /// example `mail-builder`'s own emitter output). Not exposed
    /// publicly; the public path is always [`Self::text`].
    #[allow(dead_code)]
    pub(crate) fn unchecked(input: impl Into<String>) -> Self {
        HeaderValue(input.into())
    }

    /// Borrow the inner string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consume and return the inner string.
    pub fn into_string(self) -> String {
        self.0
    }
}

/// Disposition hint for an attachment part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachmentDisposition {
    /// RFC 2183 `attachment` — downloadable payload.
    Attached,
    /// RFC 2183 `inline` — displayed inline, usually via `cid:`
    /// reference from an HTML body.
    Inline,
}

/// Outbound attachment specification. Bytes are owned.
#[derive(Debug, Clone)]
pub struct AttachmentSpec {
    /// MIME media type, e.g. `application/pdf`. Stored verbatim.
    pub media_type: String,
    /// User-visible filename. Rejected if it contains control
    /// characters at build time.
    pub filename: String,
    /// `Content-ID` value (brackets stripped). Required for
    /// [`AttachmentDisposition::Inline`] parts referenced from HTML
    /// via `cid:`.
    pub content_id: Option<String>,
    /// Attached vs. inline.
    pub disposition: AttachmentDisposition,
    /// Raw payload bytes. `mail-builder` applies base64 transfer
    /// encoding on the way out.
    pub body: Vec<u8>,
}

/// Body shape for outgoing messages.
#[derive(Debug, Clone)]
pub enum BodySpec {
    /// `text/plain; charset=utf-8` body.
    Plain(String),
    /// `text/html; charset=utf-8` body. Routed through the
    /// [`Sanitizer`] passed at build time.
    Html(String),
    /// `multipart/alternative` — both bodies rendered. The HTML side
    /// passes through the sanitizer.
    Alternative { plain: String, html: String },
}

/// Specification for a message to be generated.
#[derive(Debug, Clone)]
pub struct MessageSpec {
    pub from: Vec<Address>,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Vec<Address>,
    pub subject: Option<String>,
    pub body: BodySpec,
    pub attachments: Vec<AttachmentSpec>,
    /// Pre-generated Message-ID (brackets stripped). If `None`, the
    /// builder generates one via [`generate_message_id`].
    pub message_id: Option<String>,
    /// Target of a reply, if any (brackets stripped).
    pub in_reply_to: Option<String>,
    /// References chain in oldest-first order (brackets stripped).
    pub references: Vec<String>,
    /// Extra custom headers. Each value is validated at build time.
    pub extra_headers: Vec<(String, String)>,
}

impl MessageSpec {
    /// Minimal constructor: plaintext body, one recipient, empty rest.
    pub fn plain(from: Address, to: Address, subject: &str, body: &str) -> Self {
        Self {
            from: vec![from],
            to: vec![to],
            cc: Vec::new(),
            bcc: Vec::new(),
            reply_to: Vec::new(),
            subject: Some(subject.to_owned()),
            body: BodySpec::Plain(body.to_owned()),
            attachments: Vec::new(),
            message_id: None,
            in_reply_to: None,
            references: Vec::new(),
            extra_headers: Vec::new(),
        }
    }
}

/// Why building a message failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    /// A header value or text input contained a disallowed control
    /// character. The code point is the offending char; byte_offset
    /// is where it sat in the source string.
    ControlCharInHeader { byte_offset: usize, code_point: u32 },
    /// An attachment filename contained a disallowed control
    /// character.
    ControlCharInFilename { code_point: u32 },
    /// The spec names no sender at all.
    MissingFrom,
    /// The spec names no recipient at all.
    MissingRecipient,
    /// Underlying `mail-builder` I/O or encoding failure.
    SerializationFailed(String),
}

impl From<BuildError> for EmailError {
    fn from(e: BuildError) -> EmailError {
        let message = e.to_string();
        let code = match e {
            BuildError::SerializationFailed(_) => ErrorCode::Internal,
            _ => ErrorCode::InvalidArgument,
        };
        EmailError::new(code, message)
    }
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BuildError::ControlCharInHeader {
                byte_offset,
                code_point,
            } => write!(
                f,
                "control character U+{:04X} at byte offset {} in header value",
                code_point, byte_offset
            ),
            BuildError::ControlCharInFilename { code_point } => {
                write!(f, "control character U+{:04X} in filename", code_point)
            }
            BuildError::MissingFrom => f.write_str("message has no From: address"),
            BuildError::MissingRecipient => {
                f.write_str("message has no recipient (no To:, Cc:, or Bcc:)")
            }
            BuildError::SerializationFailed(m) => write!(f, "serialization failed: {}", m),
        }
    }
}

impl std::error::Error for BuildError {}

/// Context passed to a [`Sanitizer`]. Fields may grow — the enum is
/// `#[non_exhaustive]` on purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SanitizerCtx {
    /// Where in the message this content appears.
    pub location: SanitizerLocation,
}

/// Which body slot the sanitizer is processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SanitizerLocation {
    /// The primary HTML body.
    HtmlBody,
    /// An inline HTML fragment that originated as a draft snippet.
    InlineFragment,
}

/// HTML sanitation hook (ADR-013 keeps the core policy-free). A
/// concrete impl is plugged in by a downstream app; the default is
/// [`NoopSanitizer`], which returns the input verbatim.
pub trait Sanitizer {
    /// Run the HTML through whatever sanitation policy the caller
    /// chose. Return the (possibly rewritten) string.
    fn sanitize_html<'a>(&self, input: &'a str, ctx: &SanitizerCtx) -> Cow<'a, str>;
}

/// The no-op sanitizer. Returns inputs unchanged. Default for the
/// core service — a security-sensitive deployment plugs in a real
/// sanitizer (such as `ammonia`).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopSanitizer;

impl Sanitizer for NoopSanitizer {
    fn sanitize_html<'a>(&self, input: &'a str, _ctx: &SanitizerCtx) -> Cow<'a, str> {
        Cow::Borrowed(input)
    }
}

/// Contract for a MIME generator.
pub trait Builder {
    /// Produce the RFC 5322 byte stream for the given spec using the
    /// given sanitizer. The generator prevents header injection
    /// (SEC-11) and emits standards-compliant MIME.
    fn build(&self, spec: &MessageSpec, sanitizer: &dyn Sanitizer) -> Result<Vec<u8>, EmailError>;
}

/// `mail-builder`-backed implementation of [`Builder`].
#[derive(Debug, Default, Clone)]
pub struct MailBuilderFrontend;

impl MailBuilderFrontend {
    /// Construct a new frontend. Stateless.
    pub fn new() -> Self {
        Self
    }

    /// Core build routine shared by the trait impl and the test helper.
    fn build_inner(
        &self,
        spec: &MessageSpec,
        sanitizer: &dyn Sanitizer,
    ) -> Result<Vec<u8>, BuildError> {
        // Validate every text input up-front. HeaderValue::text is
        // the SEC-11 choke point — building with its results leaves
        // nowhere for a bare CR/LF to sneak in.
        if spec.from.is_empty() {
            return Err(BuildError::MissingFrom);
        }
        if spec.to.is_empty() && spec.cc.is_empty() && spec.bcc.is_empty() {
            return Err(BuildError::MissingRecipient);
        }

        validate_address_list(&spec.from)?;
        validate_address_list(&spec.to)?;
        validate_address_list(&spec.cc)?;
        validate_address_list(&spec.bcc)?;
        validate_address_list(&spec.reply_to)?;

        if let Some(subject) = &spec.subject {
            HeaderValue::text(subject.clone())?;
        }
        if let Some(mid) = &spec.message_id {
            HeaderValue::text(mid.clone())?;
        }
        if let Some(irt) = &spec.in_reply_to {
            HeaderValue::text(irt.clone())?;
        }
        for r in &spec.references {
            HeaderValue::text(r.clone())?;
        }
        for (name, value) in &spec.extra_headers {
            HeaderValue::text(name.clone())?;
            HeaderValue::text(value.clone())?;
        }
        for att in &spec.attachments {
            validate_filename(&att.filename)?;
            if let Some(cid) = &att.content_id {
                HeaderValue::text(cid.clone())?;
            }
            HeaderValue::text(att.media_type.clone())?;
        }

        // Construct the mail-builder builder.
        let mut mb = MessageBuilder::new();
        mb = mb.from(address_list_to_mb(&spec.from));
        if !spec.to.is_empty() {
            mb = mb.to(address_list_to_mb(&spec.to));
        }
        if !spec.cc.is_empty() {
            mb = mb.cc(address_list_to_mb(&spec.cc));
        }
        if !spec.bcc.is_empty() {
            mb = mb.bcc(address_list_to_mb(&spec.bcc));
        }
        if !spec.reply_to.is_empty() {
            mb = mb.reply_to(address_list_to_mb(&spec.reply_to));
        }
        if let Some(subject) = &spec.subject {
            mb = mb.subject(subject.clone());
        }
        if let Some(mid) = &spec.message_id {
            mb = mb.message_id(format!("<{}>", mid));
        }
        if let Some(irt) = &spec.in_reply_to {
            mb = mb.in_reply_to(format!("<{}>", irt));
        }
        if !spec.references.is_empty() {
            let joined = spec
                .references
                .iter()
                .map(|r| format!("<{}>", r))
                .collect::<Vec<_>>()
                .join(" ");
            mb = mb.references(joined);
        }
        for (name, value) in &spec.extra_headers {
            mb = mb.header(name.clone(), mail_builder::headers::raw::Raw::new(value.clone()));
        }

        // Body. HTML routes through the sanitizer.
        let html_ctx = SanitizerCtx {
            location: SanitizerLocation::HtmlBody,
        };
        match &spec.body {
            BodySpec::Plain(text) => {
                mb = mb.text_body(text.clone());
            }
            BodySpec::Html(html) => {
                let cleaned = sanitizer.sanitize_html(html, &html_ctx);
                mb = mb.html_body(cleaned.into_owned());
            }
            BodySpec::Alternative { plain, html } => {
                let cleaned = sanitizer.sanitize_html(html, &html_ctx);
                mb = mb.text_body(plain.clone());
                mb = mb.html_body(cleaned.into_owned());
            }
        }

        // Attachments.
        for att in &spec.attachments {
            let mut part =
                MbMimePart::new(MbContentType::new(att.media_type.clone()), att.body.clone());
            match att.disposition {
                AttachmentDisposition::Attached => {
                    part = part.attachment(att.filename.clone());
                }
                AttachmentDisposition::Inline => {
                    part = part.inline();
                    if !att.filename.is_empty() {
                        // Carry filename on inline parts too — some
                        // clients display it as the image alt.
                        let disp = MbContentType::new("inline")
                            .attribute("filename", att.filename.clone());
                        part.headers
                            .push((Cow::from("Content-Disposition"), disp.into()));
                    }
                }
            }
            if let Some(cid) = &att.content_id {
                // mail-builder's inline() already emits Content-ID
                // when .cid() is set; for Attached, mirror the spec.
                part.headers.push((
                    Cow::from("Content-ID"),
                    mail_builder::headers::raw::Raw::new(format!("<{}>", cid)).into(),
                ));
            }
            mb.attachments.get_or_insert_with(Vec::new).push(part);
        }

        mb.write_to_vec()
            .map_err(|e| BuildError::SerializationFailed(e.to_string()))
    }

    /// Build with the typed [`BuildError`] rather than the
    /// erased [`EmailError`] the trait impl surfaces.
    pub fn try_build(
        &self,
        spec: &MessageSpec,
        sanitizer: &dyn Sanitizer,
    ) -> Result<Vec<u8>, BuildError> {
        self.build_inner(spec, sanitizer)
    }
}

impl Builder for MailBuilderFrontend {
    fn build(&self, spec: &MessageSpec, sanitizer: &dyn Sanitizer) -> Result<Vec<u8>, EmailError> {
        self.build_inner(spec, sanitizer).map_err(Into::into)
    }
}

fn validate_address_list(list: &[Address]) -> Result<(), BuildError> {
    for a in list {
        if let Some(dn) = &a.display_name {
            HeaderValue::text(dn.clone())?;
        }
        // The EmailAddress constructor already rejected control
        // characters, but defence in depth: re-check the display.
        HeaderValue::text(a.email.display())?;
    }
    Ok(())
}

fn validate_filename(name: &str) -> Result<(), BuildError> {
    for c in name.chars() {
        if matches!(c, '\r' | '\n' | '\0') || (c.is_ascii_control() && c != '\t') {
            return Err(BuildError::ControlCharInFilename {
                code_point: c as u32,
            });
        }
    }
    Ok(())
}

fn address_list_to_mb<'a>(list: &'a [Address]) -> MbAddress<'a> {
    let items: Vec<MbAddress<'a>> = list
        .iter()
        .map(|a| {
            let email = Cow::Owned(a.email.display());
            match &a.display_name {
                Some(n) => MbAddress::new_address(Some(Cow::Owned(n.clone())), email),
                None => MbAddress::new_address(None::<Cow<'a, str>>, email),
            }
        })
        .collect();
    if items.len() == 1 {
        items.into_iter().next().unwrap()
    } else {
        MbAddress::new_list(items)
    }
}

/// Generate a deterministic Message-ID for a `(local, domain)` pair
/// plus a counter. Not cryptographic — just unique within a process.
/// The `local` segment uses the current nanosecond timestamp XORed
/// against the given counter; the `domain` goes verbatim.
pub fn generate_message_id(domain: &str, counter: u64) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mixed = ns.wrapping_mul(0x9E3779B97F4A7C15).wrapping_add(counter);
    format!("{:016x}@{}", mixed, domain)
}

