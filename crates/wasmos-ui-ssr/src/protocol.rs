//! Framed JSON stdio protocol between `packages/ssr` (Node) and
//! `wasmos-ui-ssr-render-cli` (native binary).
//!
//! Frame format:
//!
//! ```text
//! <4-byte big-endian u32 length><UTF-8 JSON body of `length` bytes>
//! ```
//!
//! The length header is the number of bytes in the JSON body, NOT
//! including itself. A well-behaved client MUST not exceed
//! `MAX_FRAME_BYTES`; the subprocess rejects oversize frames rather
//! than allocating them.
//!
//! Requests carry a `request_id` (u64) that replies echo. This
//! deliberately allows request pipelining even though the current
//! Node supervisor issues them serially — future concurrency has one
//! less thing to change.
//!
//! ## Request envelope
//!
//! ```json
//! {
//!   "requestId": 42,
//!   "kind": "render",
//!   "req": { "component": "...", "projection": "...", ... }
//! }
//! ```
//!
//! ## Reply envelope
//!
//! ```json
//! {
//!   "requestId": 42,
//!   "result": {
//!     "kind": "ok",
//!     "html": "...",
//!     "descriptor": { ... }
//!   }
//! }
//! ```
//!
//! or on error:
//!
//! ```json
//! {
//!   "requestId": 42,
//!   "result": {
//!     "kind": "err",
//!     "code": "view-error" | "internal" | "bad-request",
//!     "message": "…"
//!   }
//! }
//! ```

use serde::{Deserialize, Serialize};

use crate::descriptor::ResumeDescriptor;

/// Maximum size of one JSON body. Requests or replies that would
/// exceed this are rejected.
pub const MAX_FRAME_BYTES: u32 = 16 * 1024 * 1024;

/// Request from Node → subprocess.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderRequest {
    pub request_id: u64,
    /// One of:
    /// - `"render"` — one-shot; subprocess emits exactly one
    ///   [`RenderReply`] with `result.kind = "ok"` or `"err"`.
    /// - `"render-stream"` — subprocess emits zero or more
    ///   [`RenderReply`]s with `result.kind = "chunk"` (each carrying
    ///   an HTML fragment), followed by exactly one terminator frame
    ///   whose `result.kind` is either `"descriptor"` (success — the
    ///   final ResumeDescriptor) or `"err"` (fatal).
    pub kind: String,
    /// The mount request. Serialized shape matches
    /// `MountRequest` in the WIT / `@wasmos/protocol` — camelCase
    /// keys, `instanceName` optional.
    pub req: WireMountRequest,
}

/// Kind tag string for a one-shot render request.
pub const REQUEST_KIND_RENDER: &str = "render";
/// Kind tag string for a streaming render request.
pub const REQUEST_KIND_RENDER_STREAM: &str = "render-stream";

/// Wire shape of a `MountRequest`. Distinct from the WIT-generated
/// type because that one has enum-shaped fields; the wire uses plain
/// JSON with camelCase field names to match the TS side.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WireMountRequest {
    pub component: String,
    pub projection: String,
    #[serde(default)]
    pub parameters: Vec<WireParameter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WireParameter {
    pub name: String,
    pub value: String,
}

/// Reply from subprocess → Node.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderReply {
    pub request_id: u64,
    pub result: RenderResult,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RenderResult {
    /// One-shot success — HTML + descriptor in a single frame.
    /// Emitted for `kind = "render"` requests.
    Ok {
        html: String,
        descriptor: ResumeDescriptor,
    },
    /// Terminal failure — for either request kind. Consumers use
    /// `code` to route: `view-error` is a semantically-meaningful
    /// failure the caller passes to its HTTP layer; `internal` /
    /// `bad-request` are diagnostics.
    Err {
        code: String,
        message: String,
    },
    /// Streaming HTML chunk — zero or more per `kind =
    /// "render-stream"` request, in emission order. The subprocess
    /// splits the emitted HTML at [`STREAM_CHUNK_BYTES`] byte
    /// boundaries so no single chunk exceeds
    /// [`MAX_FRAME_BYTES`]; a caller pipe'ing the stream into an HTTP
    /// response body should treat each chunk as a plain UTF-8 slice
    /// (grapheme boundaries are NOT preserved across chunk edges — an
    /// HTML consumer that respects that would need to reassemble on
    /// its side).
    Chunk {
        html: String,
    },
    /// Streaming terminator — emitted exactly once at the end of a
    /// successful `render-stream` sequence, after all chunks. Carries
    /// the final ResumeDescriptor.
    Descriptor {
        descriptor: ResumeDescriptor,
    },
}

/// Chunk-size boundary for the streaming render path. Chosen to leave
/// generous headroom under `MAX_FRAME_BYTES` while still fitting into
/// one or two TCP MTUs on a hot LAN.
pub const STREAM_CHUNK_BYTES: usize = 64 * 1024;

impl WireMountRequest {
    /// Convert to the WIT-generated `MountRequest` type the renderer
    /// consumes.
    #[must_use]
    pub fn into_wit(
        self,
    ) -> wasmos_ui_runtime_core::bindings::exports::wasmos::ui::reactive_view::MountRequest {
        use wasmos_ui_runtime_core::bindings::exports::wasmos::ui::reactive_view::{
            MountRequest, ViewParameter,
        };
        MountRequest {
            component: self.component,
            projection: self.projection,
            parameters: self
                .parameters
                .into_iter()
                .map(|p| ViewParameter {
                    name: p.name,
                    value: p.value,
                })
                .collect(),
            continuation: self.continuation,
            instance_name: self.instance_name,
        }
    }
}

// ---------------------------------------------------------------------
// Framing helpers
// ---------------------------------------------------------------------

use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("frame too large: {0}")]
    TooLarge(u32),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("end of stream")]
    Eof,
}

/// Read one framed request. `Ok(None)` on clean EOF.
pub async fn read_frame<R: AsyncReadExt + Unpin, T: for<'de> Deserialize<'de>>(
    r: &mut R,
) -> Result<Option<T>, FrameError> {
    let mut len_buf = [0_u8; 4];
    match r.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(FrameError::Io(e)),
    }
    let len = u32::from_be_bytes(len_buf);
    if len > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(len));
    }
    let mut buf = vec![0_u8; len as usize];
    r.read_exact(&mut buf).await?;
    let v = serde_json::from_slice(&buf)?;
    Ok(Some(v))
}

/// Write one framed reply. Flushes.
pub async fn write_frame<W: AsyncWriteExt + Unpin, T: Serialize>(
    w: &mut W,
    v: &T,
) -> Result<(), FrameError> {
    let body = serde_json::to_vec(v)?;
    let len =
        u32::try_from(body.len()).map_err(|_| FrameError::TooLarge(u32::MAX))?;
    if len > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge(len));
    }
    w.write_all(&len.to_be_bytes()).await?;
    w.write_all(&body).await?;
    w.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn roundtrip_frame_via_pipe() {
        let (mut client_w, mut server_r) = tokio::io::duplex(64 * 1024);
        let req = RenderRequest {
            request_id: 7,
            kind: "render".to_string(),
            req: WireMountRequest {
                component: "counter@0.1.0".to_string(),
                projection: "counter".to_string(),
                parameters: vec![WireParameter {
                    name: "initial".to_string(),
                    value: "3".to_string(),
                }],
                continuation: None,
                instance_name: Some("counter-1".to_string()),
            },
        };
        let req_clone = req.clone();
        tokio::spawn(async move {
            write_frame(&mut client_w, &req_clone).await.unwrap();
        });
        let got: Option<RenderRequest> = read_frame(&mut server_r).await.unwrap();
        let got = got.unwrap();
        assert_eq!(got.request_id, req.request_id);
        assert_eq!(got.kind, req.kind);
        assert_eq!(got.req, req.req);
    }
}
