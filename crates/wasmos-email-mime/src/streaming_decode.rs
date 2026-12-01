//! Streaming base64 / quoted-printable decoders that pump decoded
//! bytes to a `Write` sink without materialising the whole decoded
//! body (S2.2 known-limitation resolution).
//!
//! The streaming parser uses these when the original part's raw
//! encoded slice is available and its transfer encoding is
//! `base64` or `quoted-printable`. For identity / 8bit / 7bit the
//! raw slice already is the decoded body, so a byte-for-byte copy
//! through the sink is the streaming shape.

use std::io::{self, Write};

/// Streaming base64 decoder. Accepts arbitrary chunks of base64
/// text (with embedded whitespace / line breaks); emits decoded
/// bytes to the sink as groups of 4 valid chars become complete.
/// After the input ends, call [`Base64StreamDecoder::finish`] to
/// flush any residual.
pub struct Base64StreamDecoder {
    /// 1–4 unflushed base64 chars. Each slot is a decoded 6-bit
    /// value `[0, 63]` or the sentinel `PAD` (0xff) for `=`.
    buf: [u8; 4],
    /// How many chars in `buf`.
    buf_len: u8,
    /// Whether an `=` pad terminator has been seen — once set, no
    /// more decoded bytes are emitted.
    done: bool,
    /// Whether an invalid byte has been seen; `write` returns an
    /// error but doesn't poison the sink past this point — the
    /// caller decides.
    had_invalid: bool,
}

const PAD: u8 = 0xff;

impl Default for Base64StreamDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl Base64StreamDecoder {
    /// Construct a fresh decoder.
    pub fn new() -> Self {
        Self {
            buf: [0u8; 4],
            buf_len: 0,
            done: false,
            had_invalid: false,
        }
    }

    /// Feed `input` bytes; emit decoded bytes to `sink`.
    pub fn feed(&mut self, input: &[u8], sink: &mut dyn Write) -> io::Result<()> {
        for &b in input {
            if self.done {
                // After pad, ignore trailing bytes (whitespace is fine).
                continue;
            }
            // Treat `=` as pad.
            if b == b'=' {
                self.buf[self.buf_len as usize] = PAD;
                self.buf_len += 1;
                if self.buf_len >= 4 {
                    self.flush_group(sink)?;
                    self.done = true;
                }
                continue;
            }
            // Strip whitespace + non-base64 silently (RFC 2045 says
            // decoders SHOULD be tolerant).
            if b == b'\r' || b == b'\n' || b == b' ' || b == b'\t' {
                continue;
            }
            let v = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => {
                    self.had_invalid = true;
                    continue;
                }
            };
            self.buf[self.buf_len as usize] = v;
            self.buf_len += 1;
            if self.buf_len == 4 {
                self.flush_group(sink)?;
            }
        }
        Ok(())
    }

    /// Flush any residue. A clean stream ends with the flush
    /// group already emitted; this is a no-op in that case.
    pub fn finish(&mut self, _sink: &mut dyn Write) -> io::Result<()> {
        // mail-safe: ignore trailing partial group.
        self.buf_len = 0;
        self.done = true;
        Ok(())
    }

    /// `true` if any invalid byte was fed (mirror of `is_encoding_problem`).
    pub fn had_invalid_byte(&self) -> bool {
        self.had_invalid
    }

    fn flush_group(&mut self, sink: &mut dyn Write) -> io::Result<()> {
        let [a, b, c, d] = self.buf;
        let pad_c = c == PAD;
        let pad_d = d == PAD;
        let a = if a == PAD { 0 } else { a };
        let b = if b == PAD { 0 } else { b };
        let c = if pad_c { 0 } else { c };
        let d = if pad_d { 0 } else { d };
        let out0 = (a << 2) | (b >> 4);
        sink.write_all(&[out0])?;
        if !pad_c {
            let out1 = ((b & 0x0f) << 4) | (c >> 2);
            sink.write_all(&[out1])?;
            if !pad_d {
                let out2 = ((c & 0x03) << 6) | d;
                sink.write_all(&[out2])?;
            }
        }
        self.buf_len = 0;
        Ok(())
    }
}

/// Streaming quoted-printable decoder. Consumes bytes, emits
/// decoded bytes. Handles `=HH` escapes (hex pair), soft line
/// breaks (`=\r\n` or `=\n`), and passes everything else through.
pub struct QuotedPrintableStreamDecoder {
    /// 0–2 chars of a pending `=HH` escape.
    pending: [u8; 2],
    pending_len: u8,
    in_escape: bool,
}

impl Default for QuotedPrintableStreamDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl QuotedPrintableStreamDecoder {
    /// Construct a fresh decoder.
    pub fn new() -> Self {
        Self {
            pending: [0u8; 2],
            pending_len: 0,
            in_escape: false,
        }
    }

    /// Feed bytes; emit decoded.
    pub fn feed(&mut self, input: &[u8], sink: &mut dyn Write) -> io::Result<()> {
        for &b in input {
            if self.in_escape {
                if self.pending_len == 0 {
                    // Either `=\n` (soft break) or the first hex nibble.
                    if b == b'\n' {
                        self.in_escape = false;
                        continue;
                    }
                    if b == b'\r' {
                        self.pending[0] = b;
                        self.pending_len = 1;
                        continue;
                    }
                    self.pending[0] = b;
                    self.pending_len = 1;
                    continue;
                }
                if self.pending[0] == b'\r' && b == b'\n' {
                    // `=\r\n` soft break.
                    self.in_escape = false;
                    self.pending_len = 0;
                    continue;
                }
                // Second hex nibble.
                self.pending[1] = b;
                let hi = hex_val(self.pending[0]);
                let lo = hex_val(b);
                match (hi, lo) {
                    (Some(h), Some(l)) => {
                        let out = (h << 4) | l;
                        sink.write_all(&[out])?;
                    }
                    _ => {
                        // Malformed escape: emit the literal three bytes.
                        sink.write_all(&[b'=', self.pending[0], b])?;
                    }
                }
                self.in_escape = false;
                self.pending_len = 0;
            } else if b == b'=' {
                self.in_escape = true;
            } else {
                sink.write_all(&[b])?;
            }
        }
        Ok(())
    }

    /// Flush. A trailing `=` is dropped (soft break at EOF is a
    /// valid tolerance).
    pub fn finish(&mut self, _sink: &mut dyn Write) -> io::Result<()> {
        self.in_escape = false;
        self.pending_len = 0;
        Ok(())
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Convenience: decode `input` through the appropriate streaming
/// decoder into `sink`, in `chunk_size`-byte feeds.
pub fn stream_decode(
    input: &[u8],
    encoding: crate::PartTransferEncoding,
    sink: &mut dyn Write,
    chunk_size: usize,
) -> io::Result<()> {
    match encoding {
        crate::PartTransferEncoding::Base64 => {
            let mut dec = Base64StreamDecoder::new();
            for chunk in input.chunks(chunk_size.max(1)) {
                dec.feed(chunk, sink)?;
            }
            dec.finish(sink)?;
        }
        crate::PartTransferEncoding::QuotedPrintable => {
            let mut dec = QuotedPrintableStreamDecoder::new();
            for chunk in input.chunks(chunk_size.max(1)) {
                dec.feed(chunk, sink)?;
            }
            dec.finish(sink)?;
        }
        crate::PartTransferEncoding::None => {
            for chunk in input.chunks(chunk_size.max(1)) {
                sink.write_all(chunk)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip_base64(payload: &[u8]) -> Vec<u8> {
        // Standard base64 encoding helper (no padding games).
        const CS: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = Vec::new();
        for chunk in payload.chunks(3) {
            let (b0, b1, b2) = (
                chunk[0],
                chunk.get(1).copied(),
                chunk.get(2).copied(),
            );
            let v = ((b0 as u32) << 16)
                | ((b1.unwrap_or(0) as u32) << 8)
                | (b2.unwrap_or(0) as u32);
            out.push(CS[((v >> 18) & 0x3f) as usize]);
            out.push(CS[((v >> 12) & 0x3f) as usize]);
            out.push(if b1.is_some() {
                CS[((v >> 6) & 0x3f) as usize]
            } else {
                b'='
            });
            out.push(if b2.is_some() {
                CS[(v & 0x3f) as usize]
            } else {
                b'='
            });
        }
        out
    }

    #[test]
    fn base64_streaming_matches_batch() {
        let payload: Vec<u8> = (0..301).map(|i| (i % 251) as u8).collect();
        let encoded = roundtrip_base64(&payload);
        // 1-byte feeds exercise the state machine hardest.
        let mut sink = Vec::new();
        stream_decode(
            &encoded,
            crate::PartTransferEncoding::Base64,
            &mut sink,
            1,
        )
        .unwrap();
        assert_eq!(sink, payload);
        // 64 KB feed.
        let mut sink2 = Vec::new();
        stream_decode(
            &encoded,
            crate::PartTransferEncoding::Base64,
            &mut sink2,
            65536,
        )
        .unwrap();
        assert_eq!(sink2, payload);
    }

    #[test]
    fn base64_tolerates_whitespace_and_crlf() {
        let payload = b"Hello, world!";
        let mut encoded = roundtrip_base64(payload);
        // Inject CRLFs every 4 chars like real email.
        let mut lined = Vec::new();
        for (i, b) in encoded.drain(..).enumerate() {
            if i > 0 && i % 4 == 0 {
                lined.push(b'\r');
                lined.push(b'\n');
            }
            lined.push(b);
        }
        let mut sink = Vec::new();
        stream_decode(&lined, crate::PartTransferEncoding::Base64, &mut sink, 3).unwrap();
        assert_eq!(sink, payload);
    }

    #[test]
    fn quoted_printable_streaming_round_trip() {
        // "café — naïve" encoded as QP:
        //   caf=C3=A9 =E2=80=94 na=C3=AFve
        let encoded = b"caf=C3=A9 =E2=80=94 na=C3=AFve";
        let mut sink = Vec::new();
        stream_decode(
            encoded,
            crate::PartTransferEncoding::QuotedPrintable,
            &mut sink,
            1,
        )
        .unwrap();
        assert_eq!(
            std::str::from_utf8(&sink).unwrap(),
            "café — naïve"
        );
    }

    #[test]
    fn quoted_printable_soft_break_drops_sequence() {
        // "abc" on a line, soft-broken: "a=\r\nbc".
        let encoded = b"a=\r\nbc";
        let mut sink = Vec::new();
        stream_decode(
            encoded,
            crate::PartTransferEncoding::QuotedPrintable,
            &mut sink,
            1,
        )
        .unwrap();
        assert_eq!(&sink, b"abc");
    }

    #[test]
    fn identity_passes_through() {
        let payload = b"raw 8-bit bytes";
        let mut sink = Vec::new();
        stream_decode(
            payload,
            crate::PartTransferEncoding::None,
            &mut sink,
            4,
        )
        .unwrap();
        assert_eq!(sink.as_slice(), payload);
    }
}
