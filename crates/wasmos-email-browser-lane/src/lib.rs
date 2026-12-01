//! # Browser lane transport provider (R0-09 resolution)
//!
//! When WasmOS deploys to a browser target, `wasmos:host/network`
//! exposes no raw TCP — only WebSocket (`wss://`). This crate
//! supplies a `TransportProvider` that routes IMAP / SMTP over an
//! operator-owned WebSocket relay. The relay exposes a `wss://`
//! endpoint; each client connection opens a new WebSocket and
//! the relay forwards bytes to the real IMAP/SMTP server.
//!
//! Scheme mapping:
//!
//! - `tcp://host:port` → relay URL
//!   `wss://<relay>/connect?target=host&port=port`
//! - `tcp+tls://host:port` → `wss://<relay>/connect-tls?target=host&port=port`
//!
//! The browser lane is deployment-switched: the native `TcpTlsTransport`
//! is registered on server + desktop; this browser-lane provider
//! is registered on browser WASI. First match wins per ADR-0025.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use tokio::sync::Mutex as TokioMutex;

use wasmos_transport_trait::{
    BoxConnection, Connection, NetworkError, TransportProvider,
};

/// Browser-lane transport provider.
pub struct BrowserLaneTransport {
    /// Base URL of the operator's WebSocket relay (e.g.
    /// `wss://relay.example.com`).
    relay: String,
}

impl BrowserLaneTransport {
    /// Construct with the given relay base URL.
    pub fn new(relay: impl Into<String>) -> Self {
        Self {
            relay: relay.into(),
        }
    }

    /// Build the relay URL for `peer`. Returns `None` if the
    /// scheme is not one this lane handles.
    pub fn relay_url(&self, peer: &str) -> Option<String> {
        let (scheme, rest) = peer.split_once("://")?;
        let (host, port) = rest.rsplit_once(':')?;
        let port: u16 = port.parse().ok()?;
        match scheme {
            "tcp" => Some(format!(
                "{}/connect?target={}&port={}",
                self.relay.trim_end_matches('/'),
                urlencode(host),
                port
            )),
            "tcp+tls" => Some(format!(
                "{}/connect-tls?target={}&port={}",
                self.relay.trim_end_matches('/'),
                urlencode(host),
                port
            )),
            _ => None,
        }
    }
}

/// Minimal URL-encoding: `host` is a DNS name or IP, so only a
/// handful of chars need escaping.
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~') {
            out.push(c);
        } else {
            for b in c.to_string().as_bytes() {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

/// Mock `Connection` backed by an in-memory duplex. Used by tests
/// and by the pre-WebSocket browser deployment that routes through
/// a wasmos-host duplex rather than a real `wss://`.
pub struct DuplexConnection {
    inbound: Mutex<Vec<u8>>,
    outbound: Mutex<Vec<u8>>,
}

impl DuplexConnection {
    /// Construct empty.
    pub fn new() -> Self {
        Self {
            inbound: Mutex::new(Vec::new()),
            outbound: Mutex::new(Vec::new()),
        }
    }

    /// Simulate incoming bytes the "peer" sends.
    pub fn push_inbound(&self, data: &[u8]) {
        self.inbound.lock().unwrap().extend_from_slice(data);
    }

    /// Drain what the caller has sent so far.
    pub fn drain_outbound(&self) -> Vec<u8> {
        std::mem::take(&mut *self.outbound.lock().unwrap())
    }
}

impl Default for DuplexConnection {
    fn default() -> Self {
        Self::new()
    }
}

impl Connection for DuplexConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            self.outbound.lock().unwrap().extend_from_slice(data);
            Ok(())
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut g = self.inbound.lock().unwrap();
            if g.is_empty() {
                return Err(NetworkError::Closed);
            }
            Ok(std::mem::take(&mut *g))
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
}

/// Live WebSocket connection: each `send` sends a binary frame,
/// each `recv` awaits the next binary frame. Caller + peer agree
/// to use binary frames only (the relay forwards bytes verbatim).
pub struct WebSocketConnection {
    inner: TokioMutex<
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    >,
}

impl WebSocketConnection {
    /// Open a new WebSocket connection to `ws_url` (`ws://` or
    /// `wss://`).
    pub async fn connect(ws_url: &str) -> Result<Self, NetworkError> {
        let (stream, _resp) = tokio_tungstenite::connect_async(ws_url)
            .await
            .map_err(|e| NetworkError::Transport(e.to_string()))?;
        Ok(Self {
            inner: TokioMutex::new(stream),
        })
    }
}

impl Connection for WebSocketConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut g = self.inner.lock().await;
            g.send(tokio_tungstenite::tungstenite::Message::Binary(data.to_vec().into()))
                .await
                .map_err(|e| NetworkError::Transport(e.to_string()))
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut g = self.inner.lock().await;
            loop {
                match g.next().await {
                    Some(Ok(tokio_tungstenite::tungstenite::Message::Binary(b))) => {
                        return Ok(b.to_vec());
                    }
                    Some(Ok(tokio_tungstenite::tungstenite::Message::Text(s))) => {
                        return Ok(s.as_bytes().to_vec());
                    }
                    Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))) => {
                        return Err(NetworkError::Closed);
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => {
                        return Err(NetworkError::Transport(e.to_string()));
                    }
                    None => return Err(NetworkError::Closed),
                }
            }
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let mut g = self.inner.lock().await;
            let _ = g.close(None).await;
        })
    }
}

#[async_trait]
impl TransportProvider for BrowserLaneTransport {
    fn name(&self) -> &str {
        "browser-lane"
    }

    fn dial<'a>(
        &'a self,
        peer: &'a str,
        _protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
    {
        Box::pin(async move {
            let url = self.relay_url(peer)?;
            match WebSocketConnection::connect(&url).await {
                Ok(conn) => Some(Ok(Box::new(conn) as BoxConnection)),
                Err(e) => Some(Err(e)),
            }
        })
    }
}
