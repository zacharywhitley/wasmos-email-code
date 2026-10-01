//! ADR-0035 Phase-3 build-agent wire protocol (brief §14).
//!
//! The protocol runs between:
//!
//! - **Host side.** A provider implementation (e.g.
//!   `wasmos-exec-provider-firecracker`) that holds the vsock /
//!   mTLS tunnel to the worker.
//! - **Guest side.** The build-agent daemon running inside the
//!   worker (microVM, cloud instance, …), which is responsible
//!   for executing the request and streaming events back.
//!
//! The framing is version-tagged, length-prefixed, and
//! transport-agnostic — any `AsyncRead + AsyncWrite` carries it.
//! Stdout/stderr bytes are special-cased for zero-copy streaming
//! (raw frames with their own tag); everything else is a JSON
//! envelope.
//!
//! # Frame layout
//!
//! ```text
//!  0        1          2         3         4         5…
//! +--------+----------+---------+---------+---------+----
//! | MAGIC  | VERSION  |  TAG    |      LEN (u32-be)       | ... payload
//! | 0xWMBG | 0x01     | u8      | big-endian              |
//! +--------+----------+---------+---------+---------+----
//! ```
//!
//! TAGs:
//! - `0x00` AuthHello (host→guest, first frame)
//! - `0x01` AuthAck (guest→host, response)
//! - `0x10` ExecuteRequest (host→guest, JSON envelope)
//! - `0x20` Started (guest→host, JSON envelope)
//! - `0x21` Stdout (guest→host, raw bytes)
//! - `0x22` Stderr (guest→host, raw bytes)
//! - `0x23` FilesystemChanged (guest→host, JSON envelope)
//! - `0x24` Artifact (guest→host, JSON envelope)
//! - `0x30` Exited (guest→host, JSON envelope)
//! - `0x31` Failed (guest→host, JSON envelope)
//! - `0xF0` Cancel (host→guest, no payload)
//!
//! Later phases add TAGs; readers MUST ignore unknown TAGs
//! greater than their known maximum, treating them as reserved.

use std::collections::HashMap;

use bytes::{Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// 4-byte sentinel at the start of every frame — easy to grep in
/// hex dumps when debugging; shifts a malformed stream into
/// `ProtocolError` fast.
pub const MAGIC: [u8; 4] = *b"WMBG";

/// Current wire version. Bump on incompatible changes; see
/// `Framer::new`'s version negotiation (future phase).
pub const VERSION: u8 = 0x01;

/// Maximum per-frame payload we're willing to allocate on read
/// (16 MiB). Guards against a hostile peer sending `LEN =
/// u32::MAX`. Phase 4 workspace sync may raise this.
pub const MAX_FRAME_PAYLOAD: usize = 16 * 1024 * 1024;

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tag {
    AuthHello = 0x00,
    AuthAck = 0x01,
    ExecuteRequest = 0x10,
    Started = 0x20,
    Stdout = 0x21,
    Stderr = 0x22,
    FilesystemChanged = 0x23,
    Artifact = 0x24,
    Exited = 0x30,
    Failed = 0x31,
    Cancel = 0xF0,
}

impl Tag {
    pub fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            0x00 => Tag::AuthHello,
            0x01 => Tag::AuthAck,
            0x10 => Tag::ExecuteRequest,
            0x20 => Tag::Started,
            0x21 => Tag::Stdout,
            0x22 => Tag::Stderr,
            0x23 => Tag::FilesystemChanged,
            0x24 => Tag::Artifact,
            0x30 => Tag::Exited,
            0x31 => Tag::Failed,
            0xF0 => Tag::Cancel,
            _ => return None,
        })
    }
}

// ---------------------------------------------------------------
// JSON-envelope payloads
// ---------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthHello {
    /// The lease capability token the host received when it
    /// acquired this worker. The guest build-agent compares it
    /// against the capability baked into its boot env; a mismatch
    /// closes the connection.
    pub capability_hex: String,
    /// Protocol features the host supports. Guest picks the
    /// highest version it also supports. Phase 3 only version is 1.
    pub features: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthAck {
    /// Chosen version (always 1 in Phase 3).
    pub version: u8,
    /// Guest-reported capabilities the host should know about.
    pub features: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteRequest {
    pub request_id: String,
    pub workspace_id: Option<String>,
    pub argv: Vec<String>,
    pub cwd: String,
    #[serde(default)]
    pub env: HashMap<String, String>,
    pub stdin_mode: StdinMode,
    #[serde(default)]
    pub tty: bool,
    /// Hard wall-clock timeout in milliseconds.
    pub timeout_ms: Option<u64>,
    /// Opaque policy name — the provider enforces, the agent only
    /// records.
    pub network_policy: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum StdinMode {
    Null,
    Piped,
    Inherit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Started {
    pub pid: u32,
    pub started_at_unix_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilesystemChanged {
    /// Workspace-relative path.
    pub path: String,
    /// `"create"` | `"modify"` | `"delete"`.
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub path: String,
    pub size_bytes: u64,
    pub sha256_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Exited {
    pub code: Option<i32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Failed {
    pub reason: String,
}

// ---------------------------------------------------------------
// Frame enum (host-side view)
// ---------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum Frame {
    AuthHello(AuthHello),
    AuthAck(AuthAck),
    ExecuteRequest(ExecuteRequest),
    Started(Started),
    Stdout(Bytes),
    Stderr(Bytes),
    FilesystemChanged(FilesystemChanged),
    Artifact(Artifact),
    Exited(Exited),
    Failed(Failed),
    Cancel,
    /// Unknown tag; readers forward opaquely for forward-
    /// compatibility.
    Unknown { tag: u8, payload: Bytes },
}

impl Frame {
    pub fn tag(&self) -> u8 {
        match self {
            Frame::AuthHello(_) => Tag::AuthHello as u8,
            Frame::AuthAck(_) => Tag::AuthAck as u8,
            Frame::ExecuteRequest(_) => Tag::ExecuteRequest as u8,
            Frame::Started(_) => Tag::Started as u8,
            Frame::Stdout(_) => Tag::Stdout as u8,
            Frame::Stderr(_) => Tag::Stderr as u8,
            Frame::FilesystemChanged(_) => Tag::FilesystemChanged as u8,
            Frame::Artifact(_) => Tag::Artifact as u8,
            Frame::Exited(_) => Tag::Exited as u8,
            Frame::Failed(_) => Tag::Failed as u8,
            Frame::Cancel => Tag::Cancel as u8,
            Frame::Unknown { tag, .. } => *tag,
        }
    }
}

// ---------------------------------------------------------------
// Errors
// ---------------------------------------------------------------

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol: bad magic (got {got:02x?})")]
    BadMagic { got: [u8; 4] },
    #[error("protocol: unsupported version {got} (expected {expected})")]
    BadVersion { got: u8, expected: u8 },
    #[error("protocol: frame payload too large: {size} > {MAX_FRAME_PAYLOAD}")]
    PayloadTooLarge { size: usize },
    #[error("protocol: json decode: {0}")]
    JsonDecode(#[from] serde_json::Error),
    #[error("protocol: unexpected eof")]
    UnexpectedEof,
}

// ---------------------------------------------------------------
// Reader + writer
// ---------------------------------------------------------------

pub async fn write_frame<W: AsyncWrite + Unpin>(
    w: &mut W,
    frame: &Frame,
) -> Result<(), ProtocolError> {
    let (tag, payload): (u8, Bytes) = match frame {
        Frame::AuthHello(v) => (Tag::AuthHello as u8, Bytes::from(serde_json::to_vec(v)?)),
        Frame::AuthAck(v) => (Tag::AuthAck as u8, Bytes::from(serde_json::to_vec(v)?)),
        Frame::ExecuteRequest(v) => {
            (Tag::ExecuteRequest as u8, Bytes::from(serde_json::to_vec(v)?))
        }
        Frame::Started(v) => (Tag::Started as u8, Bytes::from(serde_json::to_vec(v)?)),
        Frame::Stdout(b) => (Tag::Stdout as u8, b.clone()),
        Frame::Stderr(b) => (Tag::Stderr as u8, b.clone()),
        Frame::FilesystemChanged(v) => {
            (Tag::FilesystemChanged as u8, Bytes::from(serde_json::to_vec(v)?))
        }
        Frame::Artifact(v) => (Tag::Artifact as u8, Bytes::from(serde_json::to_vec(v)?)),
        Frame::Exited(v) => (Tag::Exited as u8, Bytes::from(serde_json::to_vec(v)?)),
        Frame::Failed(v) => (Tag::Failed as u8, Bytes::from(serde_json::to_vec(v)?)),
        Frame::Cancel => (Tag::Cancel as u8, Bytes::new()),
        Frame::Unknown { tag, payload } => (*tag, payload.clone()),
    };
    if payload.len() > MAX_FRAME_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge { size: payload.len() });
    }
    w.write_all(&MAGIC).await?;
    w.write_u8(VERSION).await?;
    w.write_u8(tag).await?;
    w.write_u32(payload.len() as u32).await?;
    w.write_all(&payload).await?;
    w.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(
    r: &mut R,
) -> Result<Frame, ProtocolError> {
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic).await.map_err(io_eof_to_proto)?;
    if magic != MAGIC {
        return Err(ProtocolError::BadMagic { got: magic });
    }
    let version = r.read_u8().await.map_err(io_eof_to_proto)?;
    if version != VERSION {
        return Err(ProtocolError::BadVersion {
            got: version,
            expected: VERSION,
        });
    }
    let tag_byte = r.read_u8().await.map_err(io_eof_to_proto)?;
    let len = r.read_u32().await.map_err(io_eof_to_proto)? as usize;
    if len > MAX_FRAME_PAYLOAD {
        return Err(ProtocolError::PayloadTooLarge { size: len });
    }
    let mut buf = BytesMut::with_capacity(len);
    buf.resize(len, 0);
    r.read_exact(&mut buf).await.map_err(io_eof_to_proto)?;
    let payload = buf.freeze();

    let frame = match Tag::from_u8(tag_byte) {
        Some(Tag::AuthHello) => Frame::AuthHello(serde_json::from_slice(&payload)?),
        Some(Tag::AuthAck) => Frame::AuthAck(serde_json::from_slice(&payload)?),
        Some(Tag::ExecuteRequest) => {
            Frame::ExecuteRequest(serde_json::from_slice(&payload)?)
        }
        Some(Tag::Started) => Frame::Started(serde_json::from_slice(&payload)?),
        Some(Tag::Stdout) => Frame::Stdout(payload),
        Some(Tag::Stderr) => Frame::Stderr(payload),
        Some(Tag::FilesystemChanged) => {
            Frame::FilesystemChanged(serde_json::from_slice(&payload)?)
        }
        Some(Tag::Artifact) => Frame::Artifact(serde_json::from_slice(&payload)?),
        Some(Tag::Exited) => Frame::Exited(serde_json::from_slice(&payload)?),
        Some(Tag::Failed) => Frame::Failed(serde_json::from_slice(&payload)?),
        Some(Tag::Cancel) => Frame::Cancel,
        None => Frame::Unknown {
            tag: tag_byte,
            payload,
        },
    };
    Ok(frame)
}

fn io_eof_to_proto(e: std::io::Error) -> ProtocolError {
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        ProtocolError::UnexpectedEof
    } else {
        ProtocolError::Io(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trip_execute_request() {
        let req = Frame::ExecuteRequest(ExecuteRequest {
            request_id: "r1".into(),
            workspace_id: Some("ws".into()),
            argv: vec!["cargo".into(), "build".into()],
            cwd: "/workspace".into(),
            env: HashMap::new(),
            stdin_mode: StdinMode::Null,
            tty: false,
            timeout_ms: Some(60000),
            network_policy: Some("cargo-standard".into()),
        });
        let mut buf = Vec::new();
        write_frame(&mut buf, &req).await.unwrap();
        let mut reader: &[u8] = &buf;
        let back = read_frame(&mut reader).await.unwrap();
        match back {
            Frame::ExecuteRequest(e) => {
                assert_eq!(e.argv, vec!["cargo", "build"]);
                assert_eq!(e.cwd, "/workspace");
                assert_eq!(e.timeout_ms, Some(60000));
            }
            other => panic!("expected ExecuteRequest, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn round_trip_stdout_zero_copy_shape() {
        let payload = Bytes::from_static(b"hello from the worker\n");
        let f = Frame::Stdout(payload.clone());
        let mut buf = Vec::new();
        write_frame(&mut buf, &f).await.unwrap();
        let mut reader: &[u8] = &buf;
        let back = read_frame(&mut reader).await.unwrap();
        match back {
            Frame::Stdout(b) => assert_eq!(b, payload),
            other => panic!("expected Stdout, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn round_trip_exited() {
        let f = Frame::Exited(Exited { code: Some(101) });
        let mut buf = Vec::new();
        write_frame(&mut buf, &f).await.unwrap();
        let mut reader: &[u8] = &buf;
        match read_frame(&mut reader).await.unwrap() {
            Frame::Exited(e) => assert_eq!(e.code, Some(101)),
            other => panic!("expected Exited, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unknown_tag_is_forward_compatible() {
        // Construct an unknown-tag frame manually.
        let mut buf = Vec::new();
        buf.extend_from_slice(&MAGIC);
        buf.push(VERSION);
        buf.push(0x99); // unknown tag
        buf.extend_from_slice(&(3u32).to_be_bytes());
        buf.extend_from_slice(b"abc");
        let mut r: &[u8] = &buf;
        match read_frame(&mut r).await.unwrap() {
            Frame::Unknown { tag, payload } => {
                assert_eq!(tag, 0x99);
                assert_eq!(&payload[..], b"abc");
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn bad_magic_rejected() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"XXXX");
        buf.push(VERSION);
        buf.push(0x00);
        buf.extend_from_slice(&0u32.to_be_bytes());
        let mut r: &[u8] = &buf;
        let err = read_frame(&mut r).await.unwrap_err();
        assert!(matches!(err, ProtocolError::BadMagic { .. }));
    }

    #[tokio::test]
    async fn oversize_payload_rejected() {
        let mut buf = Vec::new();
        buf.extend_from_slice(&MAGIC);
        buf.push(VERSION);
        buf.push(Tag::Stdout as u8);
        buf.extend_from_slice(&(u32::MAX).to_be_bytes());
        let mut r: &[u8] = &buf;
        let err = read_frame(&mut r).await.unwrap_err();
        assert!(matches!(err, ProtocolError::PayloadTooLarge { .. }));
    }
}
