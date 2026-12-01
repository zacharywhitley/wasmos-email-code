//! # TCP + TLS transport provider
//!
//! Gap resolution **G1** per `audit/00-e0-synthesis.md`: supply a
//! bare-TCP + TLS transport provider plugging into the existing
//! `wasmos_transport_trait::TransportProvider` machinery so IMAP and
//! SMTP submission can run over the authorized-connections substrate.
//!
//! ## Modes
//!
//! Three dial modes are exposed on the concrete [`TcpTlsTransport`]
//! facade; the [`TransportProvider`] seam routes them by URL scheme:
//!
//! - `tcp://host:port` — plain TCP, no TLS. Used as the first step
//!   of STARTTLS negotiation (IMAP 143, SMTP submission 587) before
//!   a protocol-specific upgrade is performed through
//!   [`TcpTlsTransport::upgrade_to_tls`].
//! - `tcp+tls://host:port` — implicit TLS, handshake-on-connect.
//!   Used by IMAP 993 (IMAPS) and SMTP submission 465 (SMTPS).
//! - `tcp+starttls://host:port` — convenience alias for `tcp://`
//!   that signals the caller intends to upgrade. The initial return
//!   is identical to plain TCP; the caller performs the protocol-
//!   specific `STARTTLS` exchange then calls
//!   [`TcpTlsTransport::upgrade_to_tls`].
//!
//! Server-name verification uses rustls' `WebPkiServerVerifier` with
//! roots loaded from `rustls-native-certs` 0.7.
//!
//! ## D3 provider pin
//!
//! `rustls` 0.23 is pinned with `features = ["ring", ...]` and
//! `default-features = false`. The `aws-lc-rs` backend is avoided
//! because it breaks `wasm32-wasip2` (R0-16). The workspace-wide
//! flip is still ahead; this crate pins locally meanwhile.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use wasmos_transport_trait::{BoxConnection, Connection, NetworkError, TransportProvider};

pub use rustls::ClientConfig;
pub use rustls_pki_types::ServerName;

/// Phase marker kept for API compatibility with the scaffold-era
/// crate exports.
pub const PHASE: Phase = Phase::Live;

/// Lifecycle marker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Empty surface; crate compiles, no runtime behaviour.
    Scaffold,
    /// `TransportProvider` impl live; TLS negotiated end-to-end.
    Live,
}

/// Concrete transport facade. Holds a shared rustls [`ClientConfig`]
/// so repeated dials share the trust store + session cache.
#[derive(Clone)]
pub struct TcpTlsTransport {
    tls: Arc<ClientConfig>,
}

impl TcpTlsTransport {
    /// Construct a new transport with the default native root cert
    /// store. Reads `/etc/ssl/certs` (or platform equivalent) via
    /// `rustls-native-certs` 0.7.
    pub fn new() -> io::Result<Self> {
        let certs = rustls_native_certs::load_native_certs()?;
        let mut roots = rustls::RootCertStore::empty();
        for cert in certs {
            roots.add(cert).map_err(io::Error::other)?;
        }
        if roots.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no native root certificates loaded",
            ));
        }
        let tls = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(Self { tls: Arc::new(tls) })
    }

    /// Construct a transport with a caller-supplied [`ClientConfig`].
    /// Used by tests that pin a self-signed root.
    pub fn with_client_config(tls: Arc<ClientConfig>) -> Self {
        Self { tls }
    }

    /// Dial plain TCP. Used as the first step of a STARTTLS
    /// negotiation.
    pub async fn dial_plain(&self, host: &str, port: u16) -> io::Result<TcpStream> {
        TcpStream::connect((host, port)).await
    }

    /// Dial with implicit TLS: handshake-on-connect.
    pub async fn dial_tls(&self, host: &str, port: u16) -> io::Result<TlsStream> {
        let tcp = self.dial_plain(host, port).await?;
        self.wrap_tls(tcp, host).await
    }

    /// Upgrade an already-established plain TCP stream to TLS. The
    /// caller is responsible for having completed the protocol-
    /// specific STARTTLS exchange on the plaintext channel before
    /// calling this.
    pub async fn upgrade_to_tls(&self, tcp: TcpStream, host: &str) -> io::Result<TlsStream> {
        self.wrap_tls(tcp, host).await
    }

    async fn wrap_tls(&self, tcp: TcpStream, host: &str) -> io::Result<TlsStream> {
        let name =
            ServerName::try_from(host.to_owned()).map_err(|e| io::Error::other(e.to_string()))?;
        let connector = tokio_rustls::TlsConnector::from(self.tls.clone());
        let stream = connector.connect(name, tcp).await?;
        Ok(TlsStream(stream))
    }
}

/// Owned TLS stream handed back by [`TcpTlsTransport::dial_tls`] and
/// [`TcpTlsTransport::upgrade_to_tls`]. Implements `AsyncRead`/
/// `AsyncWrite` via `tokio-rustls`.
pub struct TlsStream(pub tokio_rustls::client::TlsStream<TcpStream>);

/// Boxed [`Connection`] wrapper over a `tokio::net::TcpStream`.
pub struct PlainTcpConnection {
    inner: Mutex<TcpStream>,
}

impl PlainTcpConnection {
    /// Box a plain TCP stream as a transport-trait `Connection`.
    pub fn new(stream: TcpStream) -> Self {
        Self {
            inner: Mutex::new(stream),
        }
    }
}

impl Connection for PlainTcpConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut g = self.inner.lock().await;
            g.write_all(data)
                .await
                .map_err(|e| NetworkError::Transport(e.to_string()))
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut g = self.inner.lock().await;
            let mut buf = vec![0u8; 8192];
            let n = g
                .read(&mut buf)
                .await
                .map_err(|e| NetworkError::Transport(e.to_string()))?;
            if n == 0 {
                return Err(NetworkError::Closed);
            }
            buf.truncate(n);
            Ok(buf)
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if let Ok(mut g) = self.inner.try_lock() {
                let _ = g.shutdown().await;
            }
        })
    }
}

/// Boxed [`Connection`] wrapper over a TLS-wrapped stream.
pub struct TlsConnection {
    inner: Mutex<tokio_rustls::client::TlsStream<TcpStream>>,
}

impl TlsConnection {
    /// Box a TLS stream as a transport-trait `Connection`.
    pub fn new(stream: TlsStream) -> Self {
        Self {
            inner: Mutex::new(stream.0),
        }
    }
}

impl Connection for TlsConnection {
    fn send<'a>(
        &'a self,
        data: &'a [u8],
    ) -> Pin<Box<dyn Future<Output = Result<(), NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut g = self.inner.lock().await;
            g.write_all(data)
                .await
                .map_err(|e| NetworkError::Transport(e.to_string()))
        })
    }

    fn recv<'a>(
        &'a self,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<u8>, NetworkError>> + Send + 'a>> {
        Box::pin(async move {
            let mut g = self.inner.lock().await;
            let mut buf = vec![0u8; 8192];
            let n = g
                .read(&mut buf)
                .await
                .map_err(|e| NetworkError::Transport(e.to_string()))?;
            if n == 0 {
                return Err(NetworkError::Closed);
            }
            buf.truncate(n);
            Ok(buf)
        })
    }

    fn close<'a>(&'a self) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            let mut g = self.inner.lock().await;
            let _ = g.shutdown().await;
        })
    }
}

impl TransportProvider for TcpTlsTransport {
    fn name(&self) -> &str {
        "tcp+tls"
    }

    fn dial<'a>(
        &'a self,
        peer: &'a str,
        _protocol: &'a str,
    ) -> Pin<Box<dyn Future<Output = Option<Result<BoxConnection, NetworkError>>> + Send + 'a>>
    {
        Box::pin(async move {
            let parsed = parse_peer(peer)?;
            match parsed.scheme {
                Scheme::Plain | Scheme::StartTls => {
                    match self.dial_plain(&parsed.host, parsed.port).await {
                        Ok(tcp) => Some(Ok(Box::new(PlainTcpConnection::new(tcp)) as BoxConnection)),
                        Err(e) => Some(Err(NetworkError::Transport(e.to_string()))),
                    }
                }
                Scheme::Tls => match self.dial_tls(&parsed.host, parsed.port).await {
                    Ok(stream) => Some(Ok(Box::new(TlsConnection::new(stream)) as BoxConnection)),
                    Err(e) => Some(Err(NetworkError::Transport(e.to_string()))),
                },
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    Plain,
    Tls,
    StartTls,
}

struct ParsedPeer {
    scheme: Scheme,
    host: String,
    port: u16,
}

fn parse_peer(peer: &str) -> Option<ParsedPeer> {
    let (scheme_str, rest) = peer.split_once("://")?;
    let scheme = match scheme_str {
        "tcp" => Scheme::Plain,
        "tcp+tls" => Scheme::Tls,
        "tcp+starttls" => Scheme::StartTls,
        _ => return None,
    };
    let (host, port_str) = rest.rsplit_once(':')?;
    let port: u16 = port_str.parse().ok()?;
    if host.is_empty() {
        return None;
    }
    Some(ParsedPeer {
        scheme,
        host: host.to_owned(),
        port,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_peer_accepts_known_schemes() {
        let a = parse_peer("tcp://host.example:143").unwrap();
        assert_eq!(a.host, "host.example");
        assert_eq!(a.port, 143);
        assert_eq!(a.scheme, Scheme::Plain);

        let b = parse_peer("tcp+tls://imap.example.com:993").unwrap();
        assert_eq!(b.scheme, Scheme::Tls);

        let c = parse_peer("tcp+starttls://smtp.example.com:587").unwrap();
        assert_eq!(c.scheme, Scheme::StartTls);

        assert!(parse_peer("https://host:443").is_none());
        assert!(parse_peer("tcp://:143").is_none());
        assert!(parse_peer("garbage").is_none());
    }
}
