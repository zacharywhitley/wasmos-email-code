//! # MIME framing and processing
//!
//! A thin framing layer over `mail-parser` and `mail-builder` that:
//!
//! - Enforces **resource limits** per directive §13.4 (size, header
//!   count, header length, MIME nesting, part count, decoded size,
//!   character-set expansion, nested-message recursion, processing
//!   time budget).
//! - Distinguishes **parse modes** — strict / tolerant / preservation
//!   (directive §13.3).
//! - Exposes **structured diagnostics** so a tolerant parse can
//!   recover without silently discarding content (EMAIL-ADR-013).
//! - Stays **provider-independent** and consumes only
//!   `wasmos-email-types`.
//!
//! The streaming attachment path (R0-15) replaces mail-parser's
//! whole-buffer `parse` with a header-prefix prefetch + body-stream
//! sink; that implementation lands in a follow-on E1 slice. This
//! crate currently ships the type-level contract.
//!
//! ## Phase status
//!
//! - `limits`: types defined; enforcement lands with each parse /
//!   decode call site in follow-on slices.
//! - `diagnostics`: enums + severity wired; recovery-vs-reject
//!   policy per-mode.
//! - `parser`: trait defined; `MailParserFrontend` implementation
//!   is a stub in this slice.
//! - `builder`: trait defined; implementation lands with E6
//!   composition work.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

pub mod builder;
pub mod diagnostics;
pub mod frontend;
pub mod limits;
pub mod parser;
pub mod sink;
pub mod streaming_decode;

pub use builder::{
    generate_message_id, AttachmentDisposition, AttachmentSpec, BodySpec, Builder, BuildError,
    HeaderValue, MailBuilderFrontend, MessageSpec, NoopSanitizer, Sanitizer, SanitizerCtx,
    SanitizerLocation,
};
pub use diagnostics::{Diagnostic, DiagnosticCode, DiagnosticSeverity};
pub use frontend::{MailParserFrontend, StreamingConfig, StreamingParser};
pub use limits::ResourceLimits;
pub use parser::{
    ParseMode, ParsedHeader, ParsedMessage, ParsedPart, ParsedPartBody, Parser,
    PartTransferEncoding,
};
pub use sink::{
    AttachmentSink, AttachmentSinkFactory, CollectedPart, CollectingFactory, DigestingSink,
    FailingFactory, FinalizedSink, PartHint,
};
pub use streaming_decode::{
    stream_decode, Base64StreamDecoder, QuotedPrintableStreamDecoder,
};
