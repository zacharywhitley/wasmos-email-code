//! Async length-prefixed framing over any tokio `AsyncRead` /
//! `AsyncWrite`.
//!
//! Wire shape: `u32 LE length | payload (length bytes)`. Max frame
//! size is a caller-supplied ceiling so a malicious peer can't
//! request a 4 GiB allocation with a forged length prefix.

use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Framing errors distinct from `CodecError`. Wire-level, not
/// payload-level.
#[derive(Debug)]
#[allow(missing_docs)]
pub enum FrameError {
    /// Underlying transport hit EOF or errored.
    Io(std::io::Error),
    /// Length prefix exceeds the caller-configured cap.
    TooLarge {
        /// Length reported on the wire.
        got: u32,
        /// Cap in force.
        max: u32,
    },
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Io(e) => write!(f, "frame io: {e}"),
            FrameError::TooLarge { got, max } => write!(f, "frame length {got} exceeds max {max}"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<std::io::Error> for FrameError {
    fn from(e: std::io::Error) -> FrameError {
        FrameError::Io(e)
    }
}

/// Read one length-prefixed frame from `r`. Returns `Ok(None)` on
/// clean EOF at the frame boundary — a graceful shutdown by the peer
/// — vs `Err(FrameError::Io(UnexpectedEof))` for a truncated frame in
/// the middle.
pub async fn read_frame<R>(r: &mut R, max: u32) -> Result<Option<Vec<u8>>, FrameError>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(FrameError::Io(e)),
    }
    let len = u32::from_le_bytes(len_buf);
    if len > max {
        return Err(FrameError::TooLarge { got: len, max });
    }
    let mut payload = vec![0u8; len as usize];
    r.read_exact(&mut payload).await?;
    Ok(Some(payload))
}

/// Write one length-prefixed frame to `w`. Does not flush — batch
/// callers can flush at end-of-batch to let tokio coalesce writes.
pub async fn write_frame<W>(w: &mut W, payload: &[u8]) -> Result<(), FrameError>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    let len = payload.len();
    if len > u32::MAX as usize {
        return Err(FrameError::TooLarge {
            got: u32::MAX,
            max: u32::MAX,
        });
    }
    let len_buf = (len as u32).to_le_bytes();
    w.write_all(&len_buf).await?;
    w.write_all(payload).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn roundtrip() {
        let (mut a, mut b) = duplex(4096);
        write_frame(&mut a, b"hello world").await.unwrap();
        let got = read_frame(&mut b, 1024).await.unwrap().unwrap();
        assert_eq!(&got[..], b"hello world");
    }

    #[tokio::test]
    async fn empty_frame() {
        let (mut a, mut b) = duplex(4096);
        write_frame(&mut a, b"").await.unwrap();
        let got = read_frame(&mut b, 1024).await.unwrap().unwrap();
        assert!(got.is_empty());
    }

    #[tokio::test]
    async fn refuses_over_max() {
        let (mut a, mut b) = duplex(4096);
        // Hand-craft an oversize length prefix.
        use tokio::io::AsyncWriteExt;
        a.write_all(&2048u32.to_le_bytes()).await.unwrap();
        drop(a);
        let err = read_frame(&mut b, 1024).await.unwrap_err();
        matches!(err, FrameError::TooLarge { got: 2048, max: 1024 });
    }

    #[tokio::test]
    async fn clean_eof_at_boundary() {
        let (a, mut b) = duplex(4096);
        drop(a);
        let got = read_frame(&mut b, 1024).await.unwrap();
        assert!(got.is_none());
    }
}
