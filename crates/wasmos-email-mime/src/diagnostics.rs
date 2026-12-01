//! Structured parse diagnostics.
//!
//! Captures every recoverable irregularity so tolerant-mode parses
//! don't silently discard content (directive §13.2, EMAIL-ADR-013).
//! The MIME engine emits these; the canonical store persists them
//! alongside the message so a security / forensic consumer can
//! replay them.

/// A single diagnostic entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    pub severity: DiagnosticSeverity,
    pub code: DiagnosticCode,
    /// Human-readable detail. Does not include unauthorized content,
    /// credentials, or raw provider responses.
    pub message: String,
    /// Byte offset within the source message where the irregularity
    /// was detected, when known.
    pub byte_offset: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    /// Advisory; parse succeeded with no data lost.
    Info,
    /// Parse succeeded but non-standard behaviour was tolerated
    /// (e.g., a malformed header was coerced).
    Warning,
    /// Parse failed in strict mode; tolerant-mode may still have
    /// extracted usable content from other parts.
    Error,
}

/// Coded categories for diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiagnosticCode {
    /// A header line exceeded the configured maximum length.
    OversizedHeader { length: u32, limit: u32 },
    /// An RFC 2047 encoded-word declared an unsupported charset.
    UnsupportedCharset { charset: String },
    /// A `Content-Transfer-Encoding` value was unknown; part body
    /// was preserved verbatim and marked `undecoded`.
    UnknownTransferEncoding { encoding: String },
    /// A MIME boundary was expected but not found; body may be
    /// truncated.
    MissingMimeBoundary,
    /// Nesting depth exceeded the configured limit; sub-tree below
    /// the truncation point is dropped.
    NestingLimitReached { limit: u16 },
    /// A recoverable framing irregularity (extra whitespace, missing
    /// CRLF, …) was tolerated.
    FramingIrregularity { detail: &'static str },
    /// The parser's cooperative CPU budget expired before finishing.
    CpuBudgetExhausted,
}
