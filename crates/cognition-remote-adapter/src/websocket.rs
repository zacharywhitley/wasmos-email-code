//! `WebSocketTransport` — Cognition-native WebSocket wire.
//!
//! # Protocol (`cognition.chat.v1`)
//!
//! Text frames, each a JSON object with a `kind` tag. Every
//! frame after `hello`/`hello-ack` carries an `id` that ties
//! the request to its stream of events.
//!
//! ```text
//! Client → Server
//!   { "kind": "hello", "protocol": "cognition.chat.v1" }
//!   { "kind": "generate", "id": "req-1", "model": "...",
//!     "messages": [...], "options": {...} }
//!   { "kind": "cancel", "id": "req-1" }
//!
//! Server → Client
//!   { "kind": "hello-ack", "protocol": "cognition.chat.v1",
//!     "server_id": "opaque" }
//!   { "kind": "event", "id": "req-1", "event": <GenerationEvent> }
//!   { "kind": "error", "id": "req-1", "code": "...", "message": "..." }
//!   { "kind": "done", "id": "req-1", "reason": "stop" }
//! ```
//!
//! The client sends `hello` on connect and expects
//! `hello-ack` before submitting any `generate`. Mismatched
//! protocol strings terminate the connection.
//!
//! # Threading
//!
//! Blocking, single-connection: one `WebSocketTransport`
//! opens one connection on first `generate` (lazy), holds
//! it under a Mutex, and serializes requests through it.
//! Callers wanting concurrency spin up multiple transports
//! or add a pool on top.
//!
//! # Auth
//!
//! Bearer token in the `Authorization` header when set via
//! [`WebSocketTransport::with_api_key`]. Servers that expect
//! a different auth shape are a follow-on — the protocol
//! version can bump.

use std::sync::Mutex;
use std::time::Duration;

use cognition_llm::{
    EmbedOptions, Embedding, EngineError, GenerationError, GenerationEvent, GenerationOptions,
    Message,
};

use crate::transport::EmbedInput;
use serde::{Deserialize, Serialize};

use crate::transport::{EventStream, Transport};

/// Default WebSocket subprotocol used by Cognition-native
/// remote endpoints. Custom deployments override via
/// `WebSocketTransport::with_subprotocol`.
pub const DEFAULT_SUBPROTOCOL: &str = "cognition.chat.v1";

pub struct WebSocketTransport {
    url: String,
    api_key: Option<String>,
    subprotocol: String,
    #[cfg(feature = "websocket")]
    connection: Mutex<Option<Connection>>,
    request_counter: Mutex<u64>,
}

impl std::fmt::Debug for WebSocketTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WebSocketTransport")
            .field("url", &self.url)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .field("subprotocol", &self.subprotocol)
            .finish()
    }
}

impl WebSocketTransport {
    /// Build a WebSocket transport pointed at a wss:// or ws://
    /// URL. Connection is opened lazily on first `generate`
    /// call.
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            api_key: None,
            subprotocol: DEFAULT_SUBPROTOCOL.into(),
            #[cfg(feature = "websocket")]
            connection: Mutex::new(None),
            request_counter: Mutex::new(0),
        }
    }

    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    pub fn with_subprotocol(mut self, sub: impl Into<String>) -> Self {
        self.subprotocol = sub.into();
        self
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn subprotocol(&self) -> &str {
        &self.subprotocol
    }

    fn next_id(&self) -> String {
        let mut n = self.request_counter.lock().expect("counter poisoned");
        *n += 1;
        format!("req-{n}")
    }
}

impl Transport for WebSocketTransport {
    fn id(&self) -> &str {
        "websocket"
    }

    fn version(&self) -> &str {
        DEFAULT_SUBPROTOCOL
    }

    #[cfg(not(feature = "websocket"))]
    fn generate(
        &self,
        _model: &str,
        _messages: &[Message],
        _options: &GenerationOptions,
    ) -> Result<Vec<GenerationEvent>, GenerationError> {
        Err(GenerationError::EngineFailure(
            "cognition-remote-adapter: WebSocketTransport built without --features websocket"
                .into(),
        ))
    }

    #[cfg(feature = "websocket")]
    fn generate(
        &self,
        model: &str,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<Vec<GenerationEvent>, GenerationError> {
        let id = self.next_id();
        let req = ClientFrame::Generate {
            id: id.clone(),
            model: model.to_string(),
            messages: messages.to_vec(),
            options: options.clone(),
        };
        self.with_connection(|conn| {
            conn.send_frame(&req)?;
            conn.drain_events_for(&id)
        })
    }

    #[cfg(feature = "websocket")]
    fn generate_stream(
        &self,
        model: &str,
        messages: &[Message],
        options: &GenerationOptions,
    ) -> Result<EventStream, GenerationError> {
        // Batch-materialize then hand back as an iterator —
        // the blocking wire doesn't lend itself to
        // per-frame yielding without moving connection state
        // into the iterator. A follow-on that owns the mutex
        // for the iterator's whole life would stream frame
        // by frame; MVP prefers correctness over yield
        // granularity.
        let events = self.generate(model, messages, options)?;
        Ok(Box::new(events.into_iter().map(Ok)))
    }

    #[cfg(feature = "websocket")]
    fn ping(&self) -> Result<(), EngineError> {
        self.with_connection(|conn| conn.ping().map_err(map_ws_err))
            .map_err(|e| EngineError::NetworkFailure(e.to_string()))
    }

    #[cfg(not(feature = "websocket"))]
    fn ping(&self) -> Result<(), EngineError> {
        Ok(())
    }

    fn supports_embeddings(&self) -> bool {
        true
    }

    #[cfg(feature = "websocket")]
    fn embed(
        &self,
        model: &str,
        input: &str,
        options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        let id = self.next_id();
        let req = ClientFrame::Embed {
            id: id.clone(),
            model: model.to_string(),
            input: input.to_string(),
            options: options.clone(),
        };
        let normalize = options.normalize;
        self.with_connection(|conn| {
            conn.send_frame(&req)?;
            conn.wait_for_embed(&id, normalize)
        })
        .map_err(|e| match e {
            GenerationError::Cancelled => EngineError::UnsupportedTask("embed cancelled".into()),
            GenerationError::ContextOverflow(msg) => EngineError::InvalidInput(msg),
            GenerationError::InvalidInput(msg) => EngineError::InvalidInput(msg),
            GenerationError::InvalidTemplate(msg) => EngineError::InvalidTemplate(msg),
            GenerationError::EngineFailure(msg) => EngineError::EngineFailure(msg),
            GenerationError::DeviceLost(msg) => EngineError::DeviceLost(msg),
            GenerationError::ResourceLimit(msg) => EngineError::ResourceLimit(msg),
        })
    }

    #[cfg(not(feature = "websocket"))]
    fn embed(
        &self,
        _model: &str,
        _input: &str,
        _options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        Err(EngineError::UnsupportedTask(
            "cognition-remote-adapter: WebSocketTransport built without --features websocket"
                .into(),
        ))
    }

    #[cfg(feature = "websocket")]
    fn embed_multimodal(
        &self,
        model: &str,
        input: &EmbedInput,
        options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        // Text short-circuit through `embed` — identical wire.
        if let EmbedInput::Text(t) = input {
            return self.embed(model, t, options);
        }
        let (modality, mime, bytes) = match input {
            EmbedInput::Text(_) => unreachable!("short-circuited above"),
            EmbedInput::Image { bytes, mime } => ("image", mime.as_str(), bytes.as_slice()),
            EmbedInput::Audio { bytes, mime } => ("audio", mime.as_str(), bytes.as_slice()),
        };
        use base64::Engine;
        let payload_b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        let id = self.next_id();
        let req = ClientFrame::EmbedMultimodal {
            id: id.clone(),
            model: model.to_string(),
            modality: modality.to_string(),
            mime: mime.to_string(),
            payload_b64,
            options: options.clone(),
        };
        let normalize = options.normalize;
        self.with_connection(|conn| {
            conn.send_frame(&req)?;
            conn.wait_for_embed(&id, normalize)
        })
        .map_err(|e| match e {
            GenerationError::Cancelled => {
                EngineError::UnsupportedTask("embed_multimodal cancelled".into())
            }
            GenerationError::ContextOverflow(msg) => EngineError::InvalidInput(msg),
            GenerationError::InvalidInput(msg) => EngineError::InvalidInput(msg),
            GenerationError::InvalidTemplate(msg) => EngineError::InvalidTemplate(msg),
            GenerationError::EngineFailure(msg) => EngineError::EngineFailure(msg),
            GenerationError::DeviceLost(msg) => EngineError::DeviceLost(msg),
            GenerationError::ResourceLimit(msg) => EngineError::ResourceLimit(msg),
        })
    }

    #[cfg(not(feature = "websocket"))]
    fn embed_multimodal(
        &self,
        _model: &str,
        _input: &EmbedInput,
        _options: &EmbedOptions,
    ) -> Result<Embedding, EngineError> {
        Err(EngineError::UnsupportedTask(
            "cognition-remote-adapter: WebSocketTransport built without --features websocket"
                .into(),
        ))
    }
}

// ── protocol wire types ────────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum ClientFrame {
    Hello {
        protocol: String,
    },
    Generate {
        id: String,
        model: String,
        messages: Vec<Message>,
        options: GenerationOptions,
    },
    #[allow(dead_code)]
    Cancel {
        id: String,
    },
    Embed {
        id: String,
        model: String,
        input: String,
        options: EmbedOptions,
    },
    /// Multimodal embed — image / audio inline bytes (base64-
    /// encoded for JSON transport). Cognition-native wire; the
    /// server routes to whichever encoder is registered for
    /// the given `modality`.
    EmbedMultimodal {
        id: String,
        model: String,
        /// `"image"` / `"audio"` — chooses server-side encoder.
        modality: String,
        /// MIME type of `payload_b64`.
        mime: String,
        /// Base64-encoded payload bytes.
        payload_b64: String,
        options: EmbedOptions,
    },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
enum ServerFrame {
    HelloAck {
        protocol: String,
        // The server_id field lets a server tag connections
        // for correlation across restarts; we deserialize it
        // for round-trip completeness but the client doesn't
        // currently act on it.
        #[serde(default)]
        #[allow(dead_code)]
        server_id: String,
    },
    Event {
        id: String,
        event: GenerationEvent,
    },
    Error {
        id: String,
        #[serde(default)]
        code: String,
        message: String,
    },
    Done {
        id: String,
        #[serde(default)]
        #[allow(dead_code)]
        reason: Option<String>,
    },
    Embedded {
        id: String,
        vector: Vec<f32>,
        dimensions: u32,
        #[serde(default)]
        input_tokens: u64,
    },
}

// ── connection state (feature-gated) ───────────────────────

#[cfg(feature = "websocket")]
struct Connection {
    socket: tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>,
}

#[cfg(feature = "websocket")]
impl WebSocketTransport {
    fn ensure_connected(&self) -> Result<(), GenerationError> {
        let mut guard = self.connection.lock().map_err(|_| {
            GenerationError::EngineFailure("connection mutex poisoned".into())
        })?;
        if guard.is_some() {
            return Ok(());
        }
        // Validate the URL up-front so a garbage input fails
        // before we try to open a socket. Then hand the &str
        // to tungstenite (which has an IntoClientRequest impl
        // for &str via http::Uri).
        let _validated = url::Url::parse(&self.url).map_err(|e| {
            GenerationError::InvalidInput(format!("bad ws url {url:?}: {e}", url = self.url))
        })?;
        let mut req = tungstenite::client::IntoClientRequest::into_client_request(
            self.url.as_str(),
        )
        .map_err(map_ws_err)?;
        if let Some(key) = &self.api_key {
            req.headers_mut().insert(
                "Authorization",
                format!("Bearer {key}")
                    .parse()
                    .expect("bearer header parse"),
            );
        }
        let (socket, _resp) = tungstenite::connect(req).map_err(map_ws_err)?;
        // Configure a modest read timeout via the underlying
        // TCP stream so a stalled server doesn't hang forever.
        // Only reachable for the Plain and Rustls arms we
        // build on this backend.
        if let Ok(inner) = extract_tcp_stream(&socket) {
            let _ = inner.set_read_timeout(Some(Duration::from_secs(120)));
        }
        let mut conn = Connection { socket };
        // Handshake — send hello, expect hello-ack with our
        // protocol string.
        conn.send_frame(&ClientFrame::Hello {
            protocol: self.subprotocol.clone(),
        })?;
        let ack = conn.read_frame_blocking()?;
        match ack {
            ServerFrame::HelloAck { protocol, .. } if protocol == self.subprotocol => {}
            ServerFrame::HelloAck { protocol, .. } => {
                return Err(GenerationError::EngineFailure(format!(
                    "server advertised protocol {protocol:?}, expected {expected:?}",
                    expected = self.subprotocol
                )));
            }
            other => {
                return Err(GenerationError::EngineFailure(format!(
                    "expected hello-ack, got {other:?}"
                )));
            }
        }
        *guard = Some(conn);
        Ok(())
    }

    fn with_connection<T>(
        &self,
        body: impl FnOnce(&mut Connection) -> Result<T, GenerationError>,
    ) -> Result<T, GenerationError> {
        self.ensure_connected()?;
        let mut guard = self
            .connection
            .lock()
            .map_err(|_| GenerationError::EngineFailure("connection mutex poisoned".into()))?;
        let conn = guard
            .as_mut()
            .expect("ensure_connected populates connection");
        body(conn)
    }
}

#[cfg(feature = "websocket")]
impl Connection {
    fn send_frame(&mut self, frame: &ClientFrame) -> Result<(), GenerationError> {
        let s = serde_json::to_string(frame).map_err(|e| {
            GenerationError::EngineFailure(format!("frame encode: {e}"))
        })?;
        self.socket
            .send(tungstenite::Message::Text(s.into()))
            .map_err(map_ws_err)
    }

    fn read_frame_blocking(&mut self) -> Result<ServerFrame, GenerationError> {
        loop {
            let msg = self.socket.read().map_err(map_ws_err)?;
            match msg {
                tungstenite::Message::Text(txt) => {
                    let frame: ServerFrame = serde_json::from_str(&txt).map_err(|e| {
                        GenerationError::EngineFailure(format!("frame decode: {e}"))
                    })?;
                    return Ok(frame);
                }
                tungstenite::Message::Binary(_) => {
                    return Err(GenerationError::EngineFailure(
                        "binary frames not part of cognition.chat.v1".into(),
                    ));
                }
                tungstenite::Message::Ping(payload) => {
                    // Respond to keep-alive.
                    let _ = self.socket.send(tungstenite::Message::Pong(payload));
                }
                tungstenite::Message::Pong(_) | tungstenite::Message::Frame(_) => {}
                tungstenite::Message::Close(_) => {
                    return Err(GenerationError::EngineFailure(
                        "server closed connection".into(),
                    ));
                }
            }
        }
    }

    /// Drain events until a Done frame lands for the given
    /// request id. Events for other request ids surface as
    /// an error — this client is single-request-at-a-time.
    fn drain_events_for(&mut self, req_id: &str) -> Result<Vec<GenerationEvent>, GenerationError> {
        let mut out = Vec::new();
        loop {
            match self.read_frame_blocking()? {
                ServerFrame::Event { id, event } if id == req_id => out.push(event),
                ServerFrame::Done { id, .. } if id == req_id => return Ok(out),
                ServerFrame::Error { id, code, message } if id == req_id => {
                    return Err(map_server_error(&code, &message));
                }
                other => {
                    return Err(GenerationError::EngineFailure(format!(
                        "unexpected frame during {req_id:?}: {other:?}"
                    )));
                }
            }
        }
    }

    fn ping(&mut self) -> Result<(), tungstenite::Error> {
        self.socket.send(tungstenite::Message::Ping(Vec::new().into()))
    }

    /// Wait for an `embedded` frame for the given request id.
    /// If a matching `error` frame lands first, surface it via
    /// `map_server_error`. Any other frame variant is a
    /// protocol violation.
    ///
    /// `normalize` optionally L2-normalizes the returned vector
    /// — matches the OpenAI transport's behaviour so callers get
    /// identical semantics across transports.
    fn wait_for_embed(
        &mut self,
        req_id: &str,
        normalize: bool,
    ) -> Result<Embedding, GenerationError> {
        loop {
            match self.read_frame_blocking()? {
                ServerFrame::Embedded {
                    id,
                    mut vector,
                    dimensions,
                    input_tokens,
                } if id == req_id => {
                    if vector.len() as u32 != dimensions {
                        return Err(GenerationError::EngineFailure(format!(
                            "embedded frame vector length {} != dimensions {}",
                            vector.len(),
                            dimensions
                        )));
                    }
                    if normalize && !vector.is_empty() {
                        let norm: f32 = vector.iter().map(|&v| v * v).sum::<f32>().sqrt();
                        if norm > 0.0 {
                            for v in &mut vector {
                                *v /= norm;
                            }
                        }
                    }
                    return Ok(Embedding {
                        vector,
                        dimensions,
                        input_tokens,
                    });
                }
                ServerFrame::Error { id, code, message } if id == req_id => {
                    return Err(map_server_error(&code, &message));
                }
                other => {
                    return Err(GenerationError::EngineFailure(format!(
                        "unexpected frame during embed {req_id:?}: {other:?}"
                    )));
                }
            }
        }
    }
}

#[cfg(feature = "websocket")]
fn extract_tcp_stream(
    socket: &tungstenite::WebSocket<
        tungstenite::stream::MaybeTlsStream<std::net::TcpStream>,
    >,
) -> Result<&std::net::TcpStream, ()> {
    use tungstenite::stream::MaybeTlsStream;
    match socket.get_ref() {
        MaybeTlsStream::Plain(s) => Ok(s),
        MaybeTlsStream::Rustls(s) => Ok(s.get_ref()),
        _ => Err(()),
    }
}

#[cfg(feature = "websocket")]
fn map_ws_err(e: tungstenite::Error) -> GenerationError {
    match e {
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => {
            GenerationError::EngineFailure("connection closed".into())
        }
        tungstenite::Error::Io(io) => {
            GenerationError::EngineFailure(format!("io: {io}"))
        }
        other => GenerationError::EngineFailure(format!("ws: {other}")),
    }
}

#[cfg(feature = "websocket")]
fn map_server_error(code: &str, message: &str) -> GenerationError {
    match code {
        "context-overflow" => GenerationError::ContextOverflow(message.into()),
        "invalid-input" => GenerationError::InvalidInput(message.into()),
        "invalid-template" => GenerationError::InvalidTemplate(message.into()),
        "resource-limit" => GenerationError::ResourceLimit(message.into()),
        "cancelled" => GenerationError::Cancelled,
        "device-lost" => GenerationError::DeviceLost(message.into()),
        _ => GenerationError::EngineFailure(format!("{code}: {message}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_builder_composes() {
        let t = WebSocketTransport::new("ws://example.com/")
            .with_api_key("secret")
            .with_subprotocol("cognition.chat.v1");
        assert_eq!(t.id(), "websocket");
        assert_eq!(t.subprotocol(), "cognition.chat.v1");
        assert_eq!(t.url(), "ws://example.com/");
    }

    #[test]
    fn client_frame_serializes_with_kind_tag() {
        let f = ClientFrame::Hello {
            protocol: "cognition.chat.v1".into(),
        };
        let s = serde_json::to_string(&f).unwrap();
        assert!(s.contains("\"kind\":\"hello\""));
        assert!(s.contains("cognition.chat.v1"));
    }

    #[test]
    fn generate_frame_carries_id_model_and_messages() {
        let f = ClientFrame::Generate {
            id: "req-1".into(),
            model: "qwen".into(),
            messages: vec![cognition_llm::Message::text(
                cognition_llm::Role::User,
                "hi",
            )],
            options: cognition_llm::GenerationOptions::default(),
        };
        let s = serde_json::to_string(&f).unwrap();
        assert!(s.contains("\"kind\":\"generate\""));
        assert!(s.contains("\"id\":\"req-1\""));
        assert!(s.contains("\"model\":\"qwen\""));
    }

    #[test]
    fn embed_multimodal_frame_serializes_with_modality_mime_and_b64() {
        let f = ClientFrame::EmbedMultimodal {
            id: "req-42".into(),
            model: "clip-vit".into(),
            modality: "image".into(),
            mime: "image/png".into(),
            payload_b64: "iVBORw0KGgo=".into(), // "PNG.." base64
            options: cognition_llm::EmbedOptions::default(),
        };
        let s = serde_json::to_string(&f).unwrap();
        assert!(s.contains("\"kind\":\"embed-multimodal\""));
        assert!(s.contains("\"modality\":\"image\""));
        assert!(s.contains("\"mime\":\"image/png\""));
        assert!(s.contains("iVBORw0KGgo="));
    }

    #[test]
    fn embed_frame_carries_id_model_and_input() {
        let f = ClientFrame::Embed {
            id: "req-9".into(),
            model: "gte".into(),
            input: "hello world".into(),
            options: cognition_llm::EmbedOptions {
                normalize: true,
                ..cognition_llm::EmbedOptions::default()
            },
        };
        let s = serde_json::to_string(&f).unwrap();
        assert!(s.contains("\"kind\":\"embed\""));
        assert!(s.contains("\"model\":\"gte\""));
        assert!(s.contains("\"input\":\"hello world\""));
    }

    #[test]
    fn server_frame_deserializes_embedded() {
        let json = r#"{
            "kind":"embedded",
            "id":"req-1",
            "vector":[0.1, 0.2, 0.3, 0.4],
            "dimensions":4,
            "input_tokens":2
        }"#;
        let f: ServerFrame = serde_json::from_str(json).unwrap();
        match f {
            ServerFrame::Embedded {
                id,
                vector,
                dimensions,
                input_tokens,
            } => {
                assert_eq!(id, "req-1");
                assert_eq!(dimensions, 4);
                assert_eq!(vector.len(), 4);
                assert_eq!(input_tokens, 2);
            }
            other => panic!("expected Embedded, got {other:?}"),
        }
    }

    #[test]
    fn embed_supports_declared_true() {
        let t = WebSocketTransport::new("ws://example.com/");
        assert!(t.supports_embeddings());
    }

    #[test]
    fn server_frame_deserializes_event() {
        let json = r#"{
            "kind":"event",
            "id":"req-1",
            "event":{"kind":"text","value":{"text":"hi"}}
        }"#;
        let f: ServerFrame = serde_json::from_str(json).unwrap();
        match f {
            ServerFrame::Event { id, event } => {
                assert_eq!(id, "req-1");
                assert!(matches!(event, cognition_llm::GenerationEvent::Text(_)));
            }
            other => panic!("expected Event, got {other:?}"),
        }
    }

    #[test]
    fn server_frame_deserializes_done() {
        let json = r#"{"kind":"done","id":"req-1","reason":"stop"}"#;
        let f: ServerFrame = serde_json::from_str(json).unwrap();
        assert!(matches!(f, ServerFrame::Done { .. }));
    }

    #[test]
    fn server_frame_deserializes_hello_ack() {
        let json = r#"{"kind":"hello-ack","protocol":"cognition.chat.v1","server_id":"srv-1"}"#;
        let f: ServerFrame = serde_json::from_str(json).unwrap();
        match f {
            ServerFrame::HelloAck { protocol, server_id } => {
                assert_eq!(protocol, "cognition.chat.v1");
                assert_eq!(server_id, "srv-1");
            }
            other => panic!("expected HelloAck, got {other:?}"),
        }
    }

    #[cfg(feature = "websocket")]
    #[test]
    fn map_server_error_translates_categories() {
        let e = map_server_error("context-overflow", "too big");
        assert!(matches!(e, GenerationError::ContextOverflow(_)));
        let e = map_server_error("cancelled", "");
        assert!(matches!(e, GenerationError::Cancelled));
        let e = map_server_error("bogus", "wat");
        assert!(matches!(e, GenerationError::EngineFailure(_)));
    }

    #[cfg(not(feature = "websocket"))]
    #[test]
    fn generate_without_feature_returns_engine_failure() {
        let t = WebSocketTransport::new("ws://x/");
        let err = t
            .generate("m", &[], &cognition_llm::GenerationOptions::default())
            .unwrap_err();
        assert!(matches!(err, GenerationError::EngineFailure(_)));
    }
}
