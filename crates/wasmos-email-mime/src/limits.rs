//! Resource limits for MIME parsing and generation.
//!
//! Matches directive §13.4. Defaults are deliberately conservative;
//! deployments that need to ingest unusually large / nested messages
//! raise the knobs explicitly.

/// Everything the parser and generator consult before continuing
/// work. Every field has a safe production default.
#[derive(Debug, Clone, Copy)]
pub struct ResourceLimits {
    /// Maximum total message size (headers + body + MIME framing),
    /// in bytes.
    pub max_message_bytes: u64,

    /// Maximum number of distinct header fields in the top-level
    /// message or in any single MIME part.
    pub max_header_count: u32,

    /// Maximum length of a single header field (name + value, after
    /// RFC 2047 decoding), in bytes.
    pub max_header_length: u32,

    /// Maximum MIME nesting depth. `multipart/*` nesting plus each
    /// `message/rfc822` encapsulation increments depth by 1.
    pub max_mime_depth: u16,

    /// Maximum total number of MIME parts in the full tree.
    pub max_part_count: u32,

    /// Maximum decoded size of a single body or attachment part,
    /// in bytes, after character-set + content-transfer-encoding
    /// decoding. Protects against decompression / charset-expansion
    /// bombs.
    pub max_decoded_part_bytes: u64,

    /// Maximum ratio of decoded size to encoded size for a single
    /// part. Transfer encodings that expand more than this ratio
    /// (e.g., deliberately crafted base64) are rejected before
    /// finishing the decode.
    pub max_decoded_expansion_ratio: u32,

    /// Maximum number of nested `message/rfc822` levels. Prevents
    /// pathological recursion ("Russian doll" messages) without
    /// disabling nested forwarded messages entirely.
    pub max_nested_message_depth: u16,

    /// Soft CPU time budget per parse, in milliseconds. Actual
    /// enforcement is cooperative — the parser checks the budget
    /// at MIME-part boundaries.
    pub max_parse_cpu_ms: u32,
}

impl ResourceLimits {
    /// Conservative production defaults.
    ///
    /// Sized to accept every real message the author has seen while
    /// rejecting the tiny fraction of adversarially crafted outliers.
    /// Raise or tighten per deployment.
    pub const DEFAULT: ResourceLimits = ResourceLimits {
        max_message_bytes: 200 * 1024 * 1024,
        max_header_count: 2048,
        max_header_length: 65_536,
        max_mime_depth: 16,
        max_part_count: 512,
        max_decoded_part_bytes: 128 * 1024 * 1024,
        max_decoded_expansion_ratio: 50,
        max_nested_message_depth: 8,
        max_parse_cpu_ms: 2_500,
    };
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self::DEFAULT
    }
}
