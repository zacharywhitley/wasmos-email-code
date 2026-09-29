//! Live-TLS mutual-TLS end-to-end test for `wasmos_oidc::mtls`
//! (RFC 8705 §3 `x5t#S256` client-certificate binding).
//!
//! Complements `tests/mtls.rs` — that suite hashes synthetic byte
//! strings; this one runs a real rustls handshake between an
//! in-process server and client, has the server pull the peer
//! certificate from the completed TLS session, and compares the
//! server's computed thumbprint against the client's locally
//! computed one. Two tests:
//!
//! - `mtls_live_thumbprint_matches_client_cert` — happy path,
//!   thumbprints agree.
//! - `mtls_live_thumbprint_differs_for_different_client_cert` —
//!   generate a *second* client cert, run the same handshake with it,
//!   and confirm the server's thumbprint no longer matches the
//!   *first* cert's thumbprint (proof that the helper is
//!   cert-specific, not a constant).
//!
//! Self-signed certs generated at test time via `rcgen`. rustls
//! 0.23 + tokio-rustls 0.26 align with what `reqwest 0.12` already
//! pulls in transitively.

use std::io::Write as _;
use std::sync::Arc;

use rcgen::{CertificateParams, DnType, IsCa, KeyPair, KeyUsagePurpose};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, RootCertStore, ServerConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

use wasmos_oidc::mtls::{compute_x5t_s256, verify_x5t_s256};

// -----------------------------------------------------------------------------
// Cert generation
// -----------------------------------------------------------------------------

/// A CA + one endpoint certificate signed by it. Owns the DER bytes
/// and the matching private key.
struct SignedCert {
    /// The signed leaf certificate in DER form (what a TLS handshake
    /// puts on the wire). Also the input to `compute_x5t_s256`.
    cert_der: CertificateDer<'static>,
    /// The leaf's private key (rustls format).
    key_der: PrivateKeyDer<'static>,
}

/// A test CA plus a server + client pair signed by it.
struct TestPki {
    ca_der: CertificateDer<'static>,
    server: SignedCert,
    client: SignedCert,
}

/// Generate an rcgen self-signed CA + a server cert (SAN=localhost) +
/// a client cert (CN=`wasmos-mtls-test-client`).
fn generate_pki(client_cn: &str) -> TestPki {
    // --- CA ---------------------------------------------------------------
    let ca_key = KeyPair::generate().expect("rcgen ca keypair");
    let mut ca_params = CertificateParams::new(Vec::<String>::new()).expect("ca params");
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "wasmos-mtls-test-ca");
    ca_params.is_ca = IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    ca_params.key_usages.push(KeyUsagePurpose::KeyCertSign);
    ca_params.key_usages.push(KeyUsagePurpose::CrlSign);
    let ca_cert = ca_params.self_signed(&ca_key).expect("self-sign ca");
    let ca_der = ca_cert.der().clone();

    // --- Server (SAN = localhost) -----------------------------------------
    let server_key = KeyPair::generate().expect("rcgen server keypair");
    let mut server_params =
        CertificateParams::new(vec!["localhost".into()]).expect("server params");
    server_params
        .distinguished_name
        .push(DnType::CommonName, "wasmos-mtls-test-server");
    let server_cert = server_params
        .signed_by(&server_key, &ca_cert, &ca_key)
        .expect("sign server");
    let server = SignedCert {
        cert_der: server_cert.der().clone(),
        key_der: PrivateKeyDer::Pkcs8(server_key.serialize_der().into()),
    };

    // --- Client -----------------------------------------------------------
    let client_key = KeyPair::generate().expect("rcgen client keypair");
    let mut client_params =
        CertificateParams::new(Vec::<String>::new()).expect("client params");
    client_params
        .distinguished_name
        .push(DnType::CommonName, client_cn);
    let client_cert = client_params
        .signed_by(&client_key, &ca_cert, &ca_key)
        .expect("sign client");
    let client = SignedCert {
        cert_der: client_cert.der().clone(),
        key_der: PrivateKeyDer::Pkcs8(client_key.serialize_der().into()),
    };

    TestPki {
        ca_der,
        server,
        client,
    }
}

// -----------------------------------------------------------------------------
// rustls config wiring
// -----------------------------------------------------------------------------

/// Build a `ServerConfig` that (a) presents the given server cert and
/// (b) requires + verifies a client cert against the given CA.
fn server_config(pki: &TestPki) -> ServerConfig {
    let mut root = RootCertStore::empty();
    root.add(pki.ca_der.clone()).expect("add ca to store");

    let verifier = WebPkiClientVerifier::builder(Arc::new(root))
        .build()
        .expect("build client verifier");

    ServerConfig::builder()
        .with_client_cert_verifier(verifier)
        .with_single_cert(
            vec![pki.server.cert_der.clone()],
            pki.server.key_der.clone_key(),
        )
        .expect("server single_cert")
}

/// Build a `ClientConfig` that presents the given client cert and
/// trusts the given CA as the server-cert root.
fn client_config(pki: &TestPki, client: &SignedCert) -> ClientConfig {
    let mut root = RootCertStore::empty();
    root.add(pki.ca_der.clone()).expect("add ca to store");

    ClientConfig::builder()
        .with_root_certificates(root)
        .with_client_auth_cert(vec![client.cert_der.clone()], client.key_der.clone_key())
        .expect("client auth cert")
}

// -----------------------------------------------------------------------------
// Handshake driver — runs the mTLS handshake and returns the
// thumbprint the server computed from the peer cert.
// -----------------------------------------------------------------------------

/// Run one mTLS handshake against an ephemeral loopback listener,
/// have the server compute `x5t#S256` on the peer cert, and return
/// what the server sent back.
async fn round_trip_thumbprint(pki: &TestPki, override_client: Option<&SignedCert>) -> String {
    // rustls's aws_lc_rs provider needs to be installed process-wide.
    // Ignore the "already installed" error if a previous test set it.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let server_cfg = Arc::new(server_config(pki));
    let client_cfg = Arc::new(client_config(
        pki,
        override_client.unwrap_or(&pki.client),
    ));

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let addr = listener.local_addr().expect("local_addr");

    // Server task — accept one connection, complete handshake, extract
    // peer cert, compute thumbprint, write it back as the connection
    // body.
    let server_task = tokio::spawn(async move {
        let acceptor = TlsAcceptor::from(server_cfg);
        let (stream, _peer) = listener.accept().await.expect("accept");
        let mut tls = acceptor.accept(stream).await.expect("server handshake");

        let peer_der: CertificateDer<'static> = tls
            .get_ref()
            .1
            .peer_certificates()
            .and_then(|chain| chain.first().cloned())
            .expect("peer certificate present");

        let thumbprint = compute_x5t_s256(peer_der.as_ref());

        // Sanity: the DER we hashed is the same DER rustls received on
        // the wire. Ship the thumbprint back for the client to
        // compare.
        let payload = thumbprint.as_bytes();
        tls.write_all(&(payload.len() as u32).to_be_bytes())
            .await
            .expect("server write len");
        tls.write_all(payload).await.expect("server write body");
        tls.shutdown().await.ok();
    });

    // Client task — connect, complete handshake, read the thumbprint
    // the server sent back.
    let stream = TcpStream::connect(addr).await.expect("client connect");
    let connector = TlsConnector::from(client_cfg);
    let dns_name = ServerName::try_from("localhost")
        .expect("server-name parse")
        .to_owned();
    let mut tls = connector
        .connect(dns_name, stream)
        .await
        .expect("client handshake");

    let mut len_buf = [0u8; 4];
    tls.read_exact(&mut len_buf).await.expect("read len");
    let len = u32::from_be_bytes(len_buf) as usize;
    let mut body = vec![0u8; len];
    tls.read_exact(&mut body).await.expect("read body");

    server_task.await.expect("server task");
    String::from_utf8(body).expect("thumbprint utf-8")
}

// -----------------------------------------------------------------------------
// Tests
// -----------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mtls_live_thumbprint_matches_client_cert() {
    let pki = generate_pki("wasmos-mtls-test-client");

    // Independently compute the expected thumbprint from the client
    // cert DER we handed rustls.
    let expected = compute_x5t_s256(pki.client.cert_der.as_ref());

    let server_seen = round_trip_thumbprint(&pki, None).await;
    assert_eq!(
        expected, server_seen,
        "server-side compute_x5t_s256 must match client-side thumbprint over a real TLS handshake"
    );
    assert_eq!(expected.len(), 43, "base64url no-pad sha256 = 43 chars");
    assert!(verify_x5t_s256(&server_seen, pki.client.cert_der.as_ref()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mtls_live_thumbprint_differs_for_different_client_cert() {
    let pki = generate_pki("wasmos-mtls-test-client-A");

    // Generate a SECOND client cert under the same CA. Different key,
    // different DN → different DER → different thumbprint.
    let other_pki = generate_pki("wasmos-mtls-test-client-B");
    let other_client = &other_pki.client;

    // For the mismatch check the server-facing PKI must trust the
    // second client's cert too. Build a new PKI whose CA signed BOTH
    // clients by reusing `pki`'s CA on the second cert. Simplest
    // route: run the round-trip with `other_pki` (its own CA signs
    // its own client), but assert the returned thumbprint does NOT
    // match `pki.client`'s thumbprint.
    let expected_for_first = compute_x5t_s256(pki.client.cert_der.as_ref());

    let server_seen = round_trip_thumbprint(&other_pki, Some(other_client)).await;

    assert_ne!(
        expected_for_first, server_seen,
        "thumbprint must depend on the actual cert DER, not be a constant"
    );
    assert!(
        !verify_x5t_s256(&expected_for_first, other_client.cert_der.as_ref()),
        "cross-cert verify_x5t_s256 must return false"
    );
    // ...and that the actually-presented cert *does* verify.
    assert!(verify_x5t_s256(&server_seen, other_client.cert_der.as_ref()));

    // Silence unused-import: keep the write shim satisfied for msrv.
    let _ = std::io::sink().write_all(b"");
}
