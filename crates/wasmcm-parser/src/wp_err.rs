//! Bridge from `wasmparser::BinaryReaderError` into [`crate::ParseError`].
//!
//! Every wasmparser failure we surface through the parser API travels
//! through here so the [`wasmcm_loc::Location`] carried by
//! [`crate::ParseError`] is filled in consistently from the enclosing
//! decode context. Categorises common wasmparser message shapes into
//! the structured [`ParseErrorKind`] variants required by the stable
//! `WCM<section><n>` error-code scheme (design-error-model.md).

use alloc::string::ToString;

use wasmcm_loc::{ByteOffset, ComponentPath, Location, SectionCtx, Span};

use crate::{LebError, ParseError, ParseErrorKind};

/// Convert a `wasmparser::BinaryReaderError` into a [`ParseError`].
///
/// `section` and `component_path` are the enclosing context supplied by
/// the caller. The error's own byte offset drives the span.
///
/// Finding #3: wasmparser does not expose a structured error kind, so we
/// pattern-match on the message text to promote the common structural
/// failure modes into the [`ParseErrorKind`] variants downstream tooling
/// greps on. Genuinely unrecognised messages fall through to
/// [`ParseErrorKind::Other`], preserving the wasmparser text verbatim.
pub(crate) fn wp_to_parse_error(
    err: &wasmparser::BinaryReaderError,
    section: Option<SectionCtx>,
    component_path: ComponentPath,
) -> ParseError {
    let offset = ByteOffset::try_from(err.offset()).unwrap_or(ByteOffset::MAX);
    let span = Span::new(offset, offset);
    let message = err.message().to_string();
    let kind = categorise(&message);
    ParseError {
        kind,
        loc: Location {
            span,
            section,
            component_path,
            source_ref: None,
        },
    }
}

/// Classify a wasmparser error message into a [`ParseErrorKind`].
///
/// wasmparser's messages are not part of any stable interface, so this
/// is inherently best-effort string matching. The intent is to promote
/// the common structural categories the design-error-model doc names
/// (LEB truncation / overflow, unexpected EOF, invalid UTF-8, trailing
/// bytes, unknown discriminants / section ids) into their proper
/// enum variant so `WCM<section><n>` codes are stable across upstream
/// reword drift. Anything else is preserved under `Other`.
fn categorise(message: &str) -> ParseErrorKind {
    // Lower-case once to make substring checks case-insensitive against
    // wasmparser's varied phrasings ("Invalid UTF-8" vs "invalid utf-8").
    let lower = to_lower_ascii(message);
    // LEB128 categorisation must run BEFORE the generic "unexpected end"
    // check — a truncated LEB reports both "leb128" and "unexpected end"
    // and we want the more-specific `BadLeb128 { Truncated }`.
    if lower.contains("leb128") || lower.contains("integer") || lower.contains("varint") {
        let reason = if lower.contains("overflow")
            || lower.contains("too large")
            || lower.contains("out of range")
        {
            LebError::Overflow
        } else if lower.contains("overlong")
            || lower.contains("too long")
            || lower.contains("invalid var")
        {
            LebError::Overlong
        } else {
            // "unexpected end of LEB" / "unexpected end of input"
            // wrapping an in-progress LEB decode.
            LebError::Truncated
        };
        return ParseErrorKind::BadLeb128 {
            what: "value",
            reason,
        };
    }
    if lower.contains("unexpected end") || lower.contains("unexpected eof") {
        return ParseErrorKind::UnexpectedEof {
            needed: 0,
            what: "input",
        };
    }
    if lower.contains("invalid utf-8")
        || lower.contains("malformed utf-8")
        || lower.contains("bad utf-8")
        || lower.contains("invalid utf8")
    {
        return ParseErrorKind::BadUtf8 { what: "name" };
    }
    if lower.contains("trailing bytes") || lower.contains("bytes remaining") {
        return ParseErrorKind::TrailingGarbage(0);
    }
    if lower.contains("invalid section id") || lower.contains("unknown section") {
        // Section id itself is not in the message; use 0 as a sentinel.
        return ParseErrorKind::UnknownSectionId(0);
    }
    if lower.contains("bad magic")
        || (lower.contains("magic") && lower.contains("preamble"))
    {
        return ParseErrorKind::BadPreamble { found: [0; 8] };
    }
    // "unknown <discriminant>" / "invalid <discriminant>" — extract a
    // trailing hex byte if we can find one, else use 0 as sentinel.
    if lower.starts_with("unknown ") || lower.starts_with("invalid ") {
        let discriminant = find_hex_byte(&lower).unwrap_or(0);
        return ParseErrorKind::UnknownDiscriminant(discriminant, "wasmparser");
    }
    ParseErrorKind::Other(message.to_string())
}

/// Lower-case an ASCII-only string. wasmparser's messages are English
/// ASCII, so this is safe and avoids pulling in `alloc::string::str`'s
/// unicode-aware lowercasing.
fn to_lower_ascii(s: &str) -> alloc::string::String {
    let mut out = alloc::string::String::with_capacity(s.len());
    for c in s.chars() {
        out.push(c.to_ascii_lowercase());
    }
    out
}

/// Extract the first `0xNN` hex byte literal from `s`, returning `NN`
/// as a `u8`. Used to recover the offending discriminant from a
/// wasmparser message like `"unknown component type 0x7a"`.
fn find_hex_byte(s: &str) -> Option<u8> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i + 3 < bytes.len() {
        if bytes[i] == b'0' && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X') {
            let hi = hex_val(bytes[i + 2])?;
            let lo = hex_val(bytes[i + 3])?;
            return Some(hi * 16 + lo);
        }
        i += 1;
    }
    None
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + (b - b'a')),
        b'A'..=b'F' => Some(10 + (b - b'A')),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    //! Category-mapping unit tests. We construct messages that mirror
    //! wasmparser's own phrasings and verify the categorisation.
    //! End-to-end wire-level regressions live in `crate::tests`.

    use super::*;

    #[test]
    fn truncated_leb_maps_to_bad_leb128_truncated() {
        assert!(matches!(
            categorise("unexpected end-of-file in LEB128"),
            ParseErrorKind::BadLeb128 {
                reason: LebError::Truncated,
                ..
            }
        ));
    }

    #[test]
    fn overflow_leb_maps_to_bad_leb128_overflow() {
        assert!(matches!(
            categorise("integer too large for LEB128"),
            ParseErrorKind::BadLeb128 {
                reason: LebError::Overflow,
                ..
            }
        ));
    }

    #[test]
    fn overlong_leb_maps_to_bad_leb128_overlong() {
        assert!(matches!(
            categorise("invalid varint: too long"),
            ParseErrorKind::BadLeb128 {
                reason: LebError::Overlong,
                ..
            }
        ));
    }

    #[test]
    fn unexpected_end_maps_to_eof() {
        assert!(matches!(
            categorise("unexpected end of section"),
            ParseErrorKind::UnexpectedEof { .. }
        ));
    }

    #[test]
    fn invalid_utf8_maps_to_bad_utf8() {
        assert!(matches!(
            categorise("invalid UTF-8 encoding"),
            ParseErrorKind::BadUtf8 { .. }
        ));
    }

    #[test]
    fn trailing_bytes_maps_to_trailing_garbage() {
        assert!(matches!(
            categorise("trailing bytes at end of section"),
            ParseErrorKind::TrailingGarbage(_)
        ));
    }

    #[test]
    fn unknown_section_maps_to_unknown_section_id() {
        assert!(matches!(
            categorise("unknown section id"),
            ParseErrorKind::UnknownSectionId(_)
        ));
    }

    #[test]
    fn unrecognised_message_falls_through_to_other() {
        assert!(matches!(
            categorise("something wasmparser might say"),
            ParseErrorKind::Other(_)
        ));
    }

    #[test]
    fn hex_byte_extracted_from_unknown_discriminant_message() {
        assert_eq!(find_hex_byte("unknown component type 0x7a"), Some(0x7a));
        assert_eq!(find_hex_byte("no hex here"), None);
    }
}
