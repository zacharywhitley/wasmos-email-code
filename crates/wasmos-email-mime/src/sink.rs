//! Attachment sinks for the streaming body path (R0-15).
//!
//! When [`crate::StreamingParser::parse_streaming`] decides that a
//! part qualifies for streaming — size over threshold, or
//! unconditionally when the caller flips that knob — it opens a
//! sink through an [`AttachmentSinkFactory`], writes the decoded
//! body bytes to the sink, and finalizes it to obtain a
//! [`FinalizedSink`]. The resulting [`crate::ParsedPartBody::Streamed`]
//! carries only the digest, length, and media type; the decoded
//! bytes themselves do **not** remain in the parsed view.
//!
//! The parser still needs the whole input in memory (mail-parser
//! 0.11 is a whole-buffer parser) and still allocates the decoded
//! body once inside mail-parser before copying it to the sink. The
//! win here is that after the parse returns, memory drops to
//! `ParsedPart` metadata plus header text — the attachment bytes
//! live wherever the factory put them (ZeroFS blob, on-disk file,
//! `Vec<u8>` for tests). Streaming decode direct from the raw
//! encoded slice is a follow-on optimization once a second consumer
//! demands it (EMAIL-ADR-012).

use std::cell::RefCell;
use std::io::{self, Write};
use std::rc::Rc;

use wasmos_email_types::ContentDigest;

/// Owned context the factory sees when a part qualifies for
/// streaming. Fields point into the parsed view; they are owned
/// strings because the factory may outlive the parse call.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PartHint {
    /// MIME media type as `type/subtype`, both ASCII-lowercased.
    pub media_type: Option<String>,
    /// `filename` attribute from Content-Disposition or
    /// Content-Type `name=`, if any.
    pub filename: Option<String>,
    /// Content-Disposition (`attachment` / `inline`).
    pub disposition: Option<String>,
    /// Content-ID with angle brackets stripped, for inline parts.
    pub content_id: Option<String>,
    /// Approximate decoded length as reported by the encoding-side
    /// parse. Lets the factory pre-reserve. Exact length lands on
    /// [`FinalizedSink::bytes_written`] after writing finishes.
    pub approximate_length: Option<u64>,
}

/// Summary of a finalized sink — what the parser records in
/// [`crate::ParsedPartBody::Streamed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FinalizedSink {
    /// Blake3 digest of the bytes written to the sink.
    pub digest: ContentDigest,
    /// Exact number of bytes the parser wrote before calling
    /// `finalize`.
    pub bytes_written: u64,
}

/// A caller-provided byte sink receiving one attachment body.
///
/// Must be dyn-safe: the factory returns `Box<dyn AttachmentSink>`.
/// Implementations SHOULD be cheap to open and finalize (the parser
/// opens one per qualifying part; on a 100-attachment digest-mail
/// message that is 100 open/finalize cycles).
pub trait AttachmentSink: Write {
    /// Close the sink and return the final digest + byte count.
    ///
    /// Consumes `self: Box<Self>` so the finalize is always a
    /// full release of the sink — the sink may close file handles,
    /// flush network buffers, or commit a transactional append.
    fn finalize(self: Box<Self>) -> io::Result<FinalizedSink>;
}

/// Opens one sink per qualifying attachment part.
pub trait AttachmentSinkFactory {
    /// Open a new sink for a part described by `hint`. The parser
    /// calls this at most once per part (and only for parts above
    /// the configured streaming threshold).
    fn open(&mut self, hint: &PartHint) -> io::Result<Box<dyn AttachmentSink>>;
}

/// Composable sink helper: wraps any `Write` and computes the
/// blake3 digest on the fly.
///
/// Useful when implementing [`AttachmentSink`] over an on-disk
/// file / ZeroFS staged blob / memory buffer — it hides the hashing
/// and counting boilerplate.
pub struct DigestingSink<W: Write> {
    inner: W,
    hasher: blake3::Hasher,
    bytes_written: u64,
}

impl<W: Write> DigestingSink<W> {
    /// Construct a hashing wrapper over `inner`.
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            hasher: blake3::Hasher::new(),
            bytes_written: 0,
        }
    }

    /// Consume this wrapper and return `(digest, bytes_written,
    /// inner)` so callers can continue using the underlying writer
    /// (e.g., swap handles on commit).
    pub fn into_parts(self) -> (ContentDigest, u64, W) {
        let digest = ContentDigest(self.hasher.finalize().into());
        (digest, self.bytes_written, self.inner)
    }
}

impl<W: Write> Write for DigestingSink<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        if n > 0 {
            self.hasher.update(&buf[..n]);
            self.bytes_written += n as u64;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<W: Write + 'static> AttachmentSink for DigestingSink<W> {
    fn finalize(self: Box<Self>) -> io::Result<FinalizedSink> {
        let (digest, bytes_written, _inner) = (*self).into_parts();
        Ok(FinalizedSink {
            digest,
            bytes_written,
        })
    }
}

/// Test-only factory that captures every streamed part in memory.
///
/// Suitable for unit and property tests; not for production use —
/// it keeps every streamed body in RAM, which defeats the streaming
/// win. Production code wires a factory backed by ZeroFS staged
/// blobs.
#[derive(Debug, Clone, Default)]
pub struct CollectingFactory {
    collected: Rc<RefCell<Vec<CollectedPart>>>,
}

/// One part captured by [`CollectingFactory`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectedPart {
    /// Hint the factory saw at `open` time.
    pub hint: PartHint,
    /// Bytes written to this sink.
    pub bytes: Vec<u8>,
    /// Digest the sink computed on finalize.
    pub digest: ContentDigest,
}

impl CollectingFactory {
    /// New empty factory.
    pub fn new() -> Self {
        Self::default()
    }

    /// Snapshot of every finalized part so far, in open order.
    pub fn parts(&self) -> Vec<CollectedPart> {
        self.collected.borrow().clone()
    }

    /// Count of finalized parts.
    pub fn len(&self) -> usize {
        self.collected.borrow().len()
    }

    /// True when no parts have been captured.
    pub fn is_empty(&self) -> bool {
        self.collected.borrow().is_empty()
    }
}

impl AttachmentSinkFactory for CollectingFactory {
    fn open(&mut self, hint: &PartHint) -> io::Result<Box<dyn AttachmentSink>> {
        Ok(Box::new(CollectingSink {
            collector: self.collected.clone(),
            hint: hint.clone(),
            buf: Vec::new(),
            hasher: blake3::Hasher::new(),
        }))
    }
}

struct CollectingSink {
    collector: Rc<RefCell<Vec<CollectedPart>>>,
    hint: PartHint,
    buf: Vec<u8>,
    hasher: blake3::Hasher,
}

impl Write for CollectingSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(buf);
        self.hasher.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl AttachmentSink for CollectingSink {
    fn finalize(self: Box<Self>) -> io::Result<FinalizedSink> {
        let digest = ContentDigest(self.hasher.finalize().into());
        let bytes_written = self.buf.len() as u64;
        let part = CollectedPart {
            hint: self.hint,
            bytes: self.buf,
            digest,
        };
        self.collector.borrow_mut().push(part);
        Ok(FinalizedSink {
            digest,
            bytes_written,
        })
    }
}

/// Factory that always fails `open`. Useful in tests for the
/// "factory propagated an I/O error" path.
#[derive(Debug, Default)]
pub struct FailingFactory;

impl AttachmentSinkFactory for FailingFactory {
    fn open(&mut self, _hint: &PartHint) -> io::Result<Box<dyn AttachmentSink>> {
        Err(io::Error::new(
            io::ErrorKind::Other,
            "FailingFactory always fails",
        ))
    }
}
