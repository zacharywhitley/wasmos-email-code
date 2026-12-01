//! Integration tests for `TcpTlsTransport`. Everything runs
//! in-process — no Dovecot or Mailpit needed. A `rcgen`-minted
//! self-signed cert anchors a test-only root store so the TLS
//! handshake exercises the real `WebPkiServerVerifier` code path.

use std::sync::Arc;

use rcgen::{CertificateParams, DistinguishedName, DnType, KeyPair, SanType};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use wasmos_email_transport_tcp::{ClientConfig, PlainTcpConnection, TcpTlsTransport};
use wasmos_transport_trait::{Connection, TransportProvider};

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::RootCertStore;

struct ServerCert {
    cert_der: CertificateDer<'static>,
    key_der: PrivateKeyDer<'static>,
}

fn mint_self_signed(host: &str) -> ServerCert {
    let key = KeyPair::generate().unwrap();
    let mut params = CertificateParams::default();
    params.subject_alt_names = vec![SanType::DnsName(host.try_into().unwrap())];
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, host);
    params.distinguished_name = dn;
    let cert = params.self_signed(&key).unwrap();
    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.serialize_der()));
    ServerCert { cert_der, key_der }
}

fn client_config_trusting(cert: &CertificateDer<'static>) -> Arc<ClientConfig> {
    let mut roots = RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    let cfg = ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(cfg)
}

async fn spawn_echo_server() -> (std::net::SocketAddr, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = oneshot::channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accept = listener.accept() => {
                    let (mut socket, _) = match accept {
                        Ok(s) => s,
                        Err(_) => continue,
                    };
                    tokio::spawn(async move {
                        let mut buf = [0u8; 4096];
                        while let Ok(n) = socket.read(&mut buf).await {
                            if n == 0 { break; }
                            if socket.write_all(&buf[..n]).await.is_err() { break; }
                        }
                    });
                }
            }
        }
    });
    (addr, tx)
}

async fn spawn_tls_echo_server(host: &str) -> (std::net::SocketAddr, Arc<ClientConfig>, oneshot::Sender<()>) {
    let server_cert = mint_self_signed(host);
    let client_cfg = client_config_trusting(&server_cert.cert_der);

    let server_cfg = Arc::new(
        rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![server_cert.cert_der.clone()], server_cert.key_der)
            .unwrap(),
    );
    let acceptor = tokio_rustls::TlsAcceptor::from(server_cfg);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = oneshot::channel();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accept = listener.accept() => {
                    let (socket, _) = match accept { Ok(s) => s, Err(_) => continue };
                    let acceptor = acceptor.clone();
                    tokio::spawn(async move {
                        let Ok(mut tls) = acceptor.accept(socket).await else { return };
                        let mut buf = [0u8; 4096];
                        while let Ok(n) = tls.read(&mut buf).await {
                            if n == 0 { break; }
                            if tls.write_all(&buf[..n]).await.is_err() { break; }
                        }
                    });
                }
            }
        }
    });
    (addr, client_cfg, tx)
}

#[tokio::test]
async fn plain_tcp_echo() {
    // Use rustls' aws-lc-rs-free default provider; we installed ring.
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (addr, _stop) = spawn_echo_server().await;
    let transport = TcpTlsTransport::with_client_config(client_config_trusting(
        &mint_self_signed("ignored").cert_der,
    ));
    let tcp = transport
        .dial_plain("127.0.0.1", addr.port())
        .await
        .expect("dial plain");
    let conn = PlainTcpConnection::new(tcp);
    conn.send(b"hello").await.unwrap();
    let back = conn.recv().await.unwrap();
    assert_eq!(back, b"hello");
    conn.close().await;
}

#[tokio::test]
async fn implicit_tls_echo() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (addr, client_cfg, _stop) = spawn_tls_echo_server("localhost").await;
    let transport = TcpTlsTransport::with_client_config(client_cfg);
    let stream = transport
        .dial_tls("localhost", addr.port())
        .await
        .expect("tls handshake");
    // Send via raw AsyncWrite to confirm end-to-end round-trip over TLS.
    let mut inner = stream.0;
    inner.write_all(b"ping").await.unwrap();
    let mut buf = [0u8; 4];
    inner.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping");
}

#[tokio::test]
async fn invalid_sni_fails_handshake() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (addr, _client_cfg, _stop) = spawn_tls_echo_server("localhost").await;
    // Trust only an unrelated cert so the handshake must fail.
    let unrelated = mint_self_signed("different.example");
    let strict_cfg = client_config_trusting(&unrelated.cert_der);
    let transport = TcpTlsTransport::with_client_config(strict_cfg);
    let err = transport
        .dial_tls("localhost", addr.port())
        .await
        .err()
        .expect("expected TLS failure");
    let msg = err.to_string().to_lowercase();
    assert!(
        msg.contains("cert") || msg.contains("trust") || msg.contains("unknown"),
        "expected cert/trust error, got: {}",
        msg
    );
}

#[tokio::test]
async fn provider_dial_routes_by_scheme() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let (addr, _stop) = spawn_echo_server().await;
    let transport = TcpTlsTransport::with_client_config(client_config_trusting(
        &mint_self_signed("ignored").cert_der,
    ));
    let peer = format!("tcp://127.0.0.1:{}", addr.port());
    let result = transport.dial(&peer, "any").await.expect("dial returned Some");
    let conn = result.expect("dial succeeded");
    conn.send(b"ping").await.unwrap();
    let back = conn.recv().await.unwrap();
    assert_eq!(back, b"ping");
}

#[tokio::test]
async fn provider_dial_rejects_unknown_scheme() {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let transport = TcpTlsTransport::with_client_config(client_config_trusting(
        &mint_self_signed("ignored").cert_der,
    ));
    let result = transport.dial("https://example.com:443", "any").await;
    assert!(result.is_none(), "unknown scheme must decline, not error");
}
