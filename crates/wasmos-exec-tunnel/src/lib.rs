//! ADR-0035 honest-limits plan D6: tunnel trait + reference impls.
//!
//! The problem: the Firecracker provider's `open_vsock` returns a
//! `tokio::net::UnixStream`. Cloud providers (D1-D5) each have a
//! different native primitive for reaching the build-agent — a
//! WireGuard tunnel to a Fly machine, Google IAP TCP forwarding to
//! a GCE instance, ECS Exec to a Fargate task, ACI Exec to an
//! Azure Container Instance, SSH port-forward to a DigitalOcean
//! droplet. Each of those produces a different concrete stream
//! type.
//!
//! The build-agent protocol operates on anything that is
//! `AsyncRead + AsyncWrite + Send + Unpin`. The `Tunnel` trait in
//! this crate normalizes those concrete transports into one
//! produce-a-stream shape so a provider can swap transports
//! without disturbing the protocol loop.
//!
//! Reference impl: `TcpTunnel` — a plain TCP connect. Useful for
//! integration tests, dev workflows, and cloud providers that have
//! established their own tunnel out-of-band and want to feed the
//! build-agent the resulting host:port.

use std::net::SocketAddr;

use async_trait::async_trait;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};

/// What a provider receives when it asks a Tunnel to open a
/// connection. Any boxed Async stream that satisfies the base
/// traits.
pub type TunnelStream = Box<dyn AsyncReadWrite>;

/// Minimum trait a Tunnel's output must satisfy. Blanket impl
/// below covers every concrete type that already satisfies
/// AsyncRead + AsyncWrite + Send + Unpin.
pub trait AsyncReadWrite: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T> AsyncReadWrite for T where T: AsyncRead + AsyncWrite + Send + Unpin {}

/// Opens a byte-stream from the host side to the build-agent.
/// Each `open` call produces a fresh stream — tunnels don't try
/// to multiplex over one connection in Phase-3.
#[async_trait]
pub trait Tunnel: Send + Sync + 'static {
    /// Operator-friendly name for diagnostics. "flyio-wg",
    /// "gcp-iap", "tcp:127.0.0.1:1024", …
    fn label(&self) -> &str;

    /// Open one stream to the build-agent. Phase-3 agents are
    /// one-connection-per-lease, so repeated calls against the
    /// same lease are atypical — but if a provider needs to
    /// retry after an auth failure, the trait doesn't stop it.
    async fn open(&self) -> Result<TunnelStream, TunnelError>;
}

#[derive(Debug, Error)]
pub enum TunnelError {
    #[error("tunnel io: {0}")]
    Io(#[from] std::io::Error),
    #[error("tunnel {label}: handshake failed: {reason}")]
    Handshake { label: String, reason: String },
    #[error("tunnel {label}: unavailable: {reason}")]
    Unavailable { label: String, reason: String },
    #[error("tunnel: {0}")]
    Other(String),
}

/// Plain TCP tunnel. Useful for:
///
/// - Integration tests where the build-agent is a native binary
///   bound to 127.0.0.1.
/// - Cloud providers that have already set up their own transport
///   (e.g. kubectl port-forward, ngrok, bastion ssh with -L) and
///   want to feed the broker the resulting host:port.
pub struct TcpTunnel {
    addr: SocketAddr,
    label: String,
}

impl TcpTunnel {
    pub fn new(addr: SocketAddr) -> Self {
        let label = format!("tcp:{addr}");
        Self { addr, label }
    }
    pub fn with_label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }
}

#[async_trait]
impl Tunnel for TcpTunnel {
    fn label(&self) -> &str {
        &self.label
    }
    async fn open(&self) -> Result<TunnelStream, TunnelError> {
        let s = tokio::net::TcpStream::connect(self.addr).await?;
        tracing::debug!(label = %self.label, "TcpTunnel connected");
        Ok(Box::new(s))
    }
}

/// Scaffold for the WireGuard-style tunnel each cloud provider's
/// D-slice will fill in. Takes a connect-fn so Phase-3 can type
/// the shape without pulling in boringtun or wireguard-rs.
pub struct FnTunnel<F> {
    label: String,
    connect: F,
}

impl<F, Fut, S> FnTunnel<F>
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<S, TunnelError>> + Send,
    S: AsyncReadWrite + 'static,
{
    pub fn new(label: impl Into<String>, connect: F) -> Self {
        Self {
            label: label.into(),
            connect,
        }
    }
}

#[async_trait]
impl<F, Fut, S> Tunnel for FnTunnel<F>
where
    F: Fn() -> Fut + Send + Sync + 'static,
    Fut: std::future::Future<Output = Result<S, TunnelError>> + Send,
    S: AsyncReadWrite + 'static,
{
    fn label(&self) -> &str {
        &self.label
    }
    async fn open(&self) -> Result<TunnelStream, TunnelError> {
        let s = (self.connect)().await?;
        Ok(Box::new(s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn tcp_tunnel_round_trip() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 32];
            let n = sock.read(&mut buf).await.unwrap();
            sock.write_all(&buf[..n]).await.unwrap();
        });
        let tunnel = TcpTunnel::new(addr).with_label("test-tcp");
        assert_eq!(tunnel.label(), "test-tcp");
        let mut stream = tunnel.open().await.unwrap();
        stream.write_all(b"ping").await.unwrap();
        stream.flush().await.unwrap();
        let mut buf = [0u8; 4];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
    }

    #[tokio::test]
    async fn fn_tunnel_delegates_connect() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            sock.write_all(b"OK").await.unwrap();
        });
        let tunnel = FnTunnel::new("test-fn", move || {
            let addr = addr;
            async move {
                let s = tokio::net::TcpStream::connect(addr).await?;
                Ok(s)
            }
        });
        let mut stream = tunnel.open().await.unwrap();
        let mut buf = [0u8; 2];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"OK");
    }

    #[tokio::test]
    async fn tcp_tunnel_connect_failure_surfaces_io() {
        // Pick an unlikely-bound port.
        let bad = "127.0.0.1:1".parse().unwrap();
        let tunnel = TcpTunnel::new(bad);
        match tunnel.open().await {
            Ok(_) => panic!("expected open() to fail on port 1"),
            Err(e) => assert!(matches!(e, TunnelError::Io(_))),
        }
    }
}
