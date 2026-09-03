//! TLS termination for `wasmos http serve` and `wasmos http gateway`.
//!
//! Both subcommands take mutually-required `--tls-cert` / `--tls-key`
//! flags. When set, [`load_server_config`] parses the PEM cert chain +
//! PKCS8/SEC1 private key off disk and returns an `Arc<ServerConfig>`.
//! The caller wraps that in a [`SharedServerConfig`] (an
//! `Arc<ArcSwap<ServerConfig>>`) so the accept loop can pull the
//! currently-installed config per new TCP connection and a SIGHUP
//! handler can atomically swap in a freshly-parsed one — see
//! [`spawn_reload_on_sighup`]. When neither flag is set the accept
//! loop keeps the plain-TCP path (identical behavior to pre-TLS
//! builds) and no signal handler is registered — SIGHUP falls through
//! to the process default.
//!
//! Guest-side TLS termination (case-2b/2c: handing the raw handshake
//! bytes to a component that owns its own TLS stack) is a separate
//! future workstream — this module only wires the host-side path used
//! by the wasi:http/proxy dispatchers.

use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};

use anyhow::{Context, Result};
use arc_swap::ArcSwap;
use rustls::pki_types::PrivateKeyDer;
use rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;
use tracing::{error, info};

/// Which HTTP protocols the listener advertises via TLS ALPN.
///
/// `On` (the default) offers both `h2` and `http/1.1`, letting the
/// client pick — hyper's `http2::Builder` / `http1::Builder` handle the
/// selected wire format after the handshake completes. `Off` restricts
/// the advertisement to `http/1.1` only (pre-HTTP/2 behavior of this
/// binary). `Only` advertises `h2` alone — a client that can't speak
/// HTTP/2 is rejected at the ALPN stage of the TLS handshake, useful
/// for perf / conformance experiments where every accepted connection
/// must be HTTP/2.
///
/// The same mode is consulted on the plain-TCP path to decide whether
/// to attempt h2c "prior knowledge" preface detection — see
/// [`detect_h2c_preface`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Http2Mode {
    /// Advertise `h2` then `http/1.1`; accept whichever the client picks.
    On,
    /// Advertise `http/1.1` only. Pre-HTTP/2 behavior of this binary.
    Off,
    /// Advertise `h2` only; HTTP/1.1 clients are rejected at ALPN.
    Only,
}

impl Http2Mode {
    /// Parse the CLI flag value. Accepts exactly `on`, `off`, or `only`
    /// (lowercase). Anything else is a startup error with a message
    /// naming the offending token — same shape as the other short-enum
    /// flag parsers in this crate.
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "on" => Ok(Self::On),
            "off" => Ok(Self::Off),
            "only" => Ok(Self::Only),
            other => Err(anyhow::anyhow!(
                "--http2 {other:?}: expected 'on', 'off', or 'only'"
            )),
        }
    }

    /// The ALPN protocol list to advertise for this mode. `h2` is listed
    /// first when both are offered so a client that speaks both picks
    /// HTTP/2 — the preferred protocol.
    pub fn alpn_protocols(&self) -> Vec<Vec<u8>> {
        match self {
            Self::On => vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            Self::Off => vec![b"http/1.1".to_vec()],
            Self::Only => vec![b"h2".to_vec()],
        }
    }

    /// Whether HTTP/2 dispatch is possible at all for this mode. Drives
    /// the plain-TCP h2c preface peek: skipped entirely when h2 is off.
    pub fn accepts_h2(&self) -> bool {
        matches!(self, Self::On | Self::Only)
    }
}

/// Load a `rustls::ServerConfig` from a PEM cert chain + a PKCS8/SEC1
/// private key on disk.
///
/// The returned config is:
///   * built with the `ring` crypto provider (rustls' default feature),
///   * client-cert authentication disabled (`with_no_client_auth`),
///   * ALPN advertising the protocols dictated by `http2_mode` (see
///     [`Http2Mode`]). Default (`On`) offers both `h2` and `http/1.1`;
///     the per-connection dispatch reads the negotiated protocol off
///     the completed handshake to pick the hyper serve loop.
///
/// Errors are contextualized with the offending file path so a startup
/// failure ("no private key found in /etc/wasmos/tls.key") points the
/// operator at the right file.
pub fn load_server_config(
    cert_path: &Path,
    key_path: &Path,
    http2_mode: Http2Mode,
) -> Result<Arc<ServerConfig>> {
    install_default_crypto_provider();

    let cert_file = File::open(cert_path)
        .with_context(|| format!("opening TLS certificate {}", cert_path.display()))?;
    let mut reader = BufReader::new(cert_file);
    let certs = rustls_pemfile::certs(&mut reader)
        .collect::<std::result::Result<Vec<_>, _>>()
        .with_context(|| format!("parsing TLS certificate {}", cert_path.display()))?;
    if certs.is_empty() {
        return Err(anyhow::anyhow!(
            "no certificates found in {} (expected one or more PEM CERTIFICATE blocks)",
            cert_path.display()
        ));
    }

    let key_file = File::open(key_path)
        .with_context(|| format!("opening TLS private key {}", key_path.display()))?;
    let mut reader = BufReader::new(key_file);
    // `private_key` returns Ok(Some) for PKCS8 or SEC1 (EC), Ok(None) if
    // it scanned the whole file without seeing a recognized PEM block.
    let key: PrivateKeyDer<'static> = rustls_pemfile::private_key(&mut reader)
        .with_context(|| format!("parsing TLS private key {}", key_path.display()))?
        .ok_or_else(|| {
            anyhow::anyhow!(
                "no private key found in {} (expected PKCS8 or SEC1 PEM block)",
                key_path.display()
            )
        })?;

    let mut config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| anyhow::anyhow!("building rustls ServerConfig: {e}"))?;
    // ALPN: dictated by the operator's `--http2` mode. Default is
    // `On` — both `h2` and `http/1.1` advertised, client picks; hyper
    // dispatches to `http2::Builder` or `http1::Builder` per the
    // negotiated value read off the completed handshake.
    config.alpn_protocols = http2_mode.alpn_protocols();
    Ok(Arc::new(config))
}

/// Install the `ring` crypto provider as the process-wide default the
/// first time we're asked to load a config.
///
/// rustls 0.23 refuses to build a `ServerConfig` (or client config)
/// via `builder()` without a process-wide provider installed, and it
/// picks that up lazily on first use. We call this exactly once
/// (`Once::call_once`) from every entry point that instantiates a
/// config so callers don't need to remember to do it themselves and
/// so unit tests here work in isolation as well as combined with any
/// future test that also installs one.
fn install_default_crypto_provider() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // The install returns Err iff a provider is already installed —
        // benign either way for our purposes (we get to serve requests).
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Public wrapper around the process-wide `ring` crypto provider
/// install used by [`load_server_config`].
///
/// Exists so sibling modules that build a `rustls::ServerConfig` from
/// something other than PEM files on disk (see `crate::acme`, which
/// wires an ACME-driven cert resolver directly into a
/// `ServerConfig::builder()`) can guarantee the same provider install
/// invariant without duplicating the `Once`-guarded call. Idempotent —
/// safe to call from any number of entry points.
pub fn ensure_default_crypto_provider_installed() {
    install_default_crypto_provider();
}

// ---------------------------------------------------------------------
// Reloadable config plumbing.
//
// The accept loop holds an `Arc<ArcSwap<ServerConfig>>`; each new TCP
// accept calls [`current_acceptor`] which `load_full()`s the current
// `Arc<ServerConfig>` and wraps it in a fresh [`TlsAcceptor`] (cheap —
// `TlsAcceptor::from(Arc<ServerConfig>)` just holds the Arc). In-flight
// TLS sessions continue to use whichever `Arc<ServerConfig>` they were
// handed at accept time; a swap does not evict them, rustls owns the
// session state per-connection.
//
// [`spawn_reload_on_sighup`] wires the SIGHUP signal to a reload
// action: on each hangup, re-parse the two files and `store()` the new
// config. On parse error the old config stays in place — the accept
// loop keeps serving on the last-known-good cert rather than aborting.
// ---------------------------------------------------------------------

/// The shared TLS config the accept loop reads from and the SIGHUP
/// handler writes to. Wrapped in `Arc<ArcSwap<...>>` so:
///
/// - the accept loop can `load_full()` per new TCP connection without
///   blocking a writer,
/// - a SIGHUP handler can `store(new_config)` atomically without
///   evicting in-flight TLS sessions (they hold their own `Arc` to
///   the previous config until their session ends).
pub type SharedServerConfig = Arc<ArcSwap<ServerConfig>>;

/// Wrap a freshly-loaded `Arc<ServerConfig>` in a [`SharedServerConfig`]
/// so it can be swapped in place later. Kept as a helper (rather than
/// asking callers to construct `Arc::new(ArcSwap::from(cfg))` inline)
/// so the storage type stays private to this module.
pub fn make_shared(config: Arc<ServerConfig>) -> SharedServerConfig {
    Arc::new(ArcSwap::from(config))
}

/// Build a fresh [`TlsAcceptor`] from the currently-installed config.
///
/// Called from the accept-loop hot path on every new TCP connection.
/// The cost is a single `Arc::clone` (via `ArcSwap::load_full`) plus a
/// wrapper `TlsAcceptor::from(Arc<ServerConfig>)` — no cryptographic
/// work. If a reload has just happened, connections accepted after the
/// swap see the new config; connections accepted before continue to
/// hold the previous one via their own `Arc` and finish naturally.
pub fn current_acceptor(shared: &SharedServerConfig) -> TlsAcceptor {
    TlsAcceptor::from(shared.load_full())
}

/// Spawn a background task on the current tokio runtime that listens
/// for SIGHUP and swaps `shared` in place with a freshly-parsed
/// `ServerConfig` on each receipt.
///
/// Behavior on reload:
///   * success → INFO log naming the cert + key paths, new config live
///     for connections accepted after the swap;
///   * failure → ERROR log with the parse error, previous config
///     stays in place, server keeps serving; no abort.
///
/// The `signal(SignalKind::hangup())` call itself can fail (e.g. the
/// tokio runtime lacks the "signal" feature or the process has already
/// been detached from its terminal in a way that prevents signal
/// registration); we propagate that as an anyhow error rather than
/// silently swallowing it, so a mis-configured build fails at startup
/// instead of quietly refusing to reload.
///
/// Non-unix targets: SIGHUP does not exist; this becomes a no-op with
/// an informational log line. See [`spawn_reload_on_sighup`] below.
#[cfg(unix)]
pub fn spawn_reload_on_sighup(
    shared: SharedServerConfig,
    cert_path: PathBuf,
    key_path: PathBuf,
    http2_mode: Http2Mode,
) -> Result<()> {
    use tokio::signal::unix::{signal, SignalKind};
    let mut hup = signal(SignalKind::hangup())
        .context("registering SIGHUP handler for TLS cert/key reload")?;
    tokio::spawn(async move {
        while hup.recv().await.is_some() {
            match load_server_config(&cert_path, &key_path, http2_mode) {
                Ok(cfg) => {
                    shared.store(cfg);
                    info!(
                        cert = %cert_path.display(),
                        key = %key_path.display(),
                        "TLS config reloaded on SIGHUP"
                    );
                }
                Err(e) => {
                    // Anyhow's `{:#}` unspools the context chain so the
                    // operator sees both the outer "parsing TLS
                    // certificate <path>" and the underlying io/parse
                    // error. Keep serving on the last-known-good config.
                    error!(
                        error = %format!("{e:#}"),
                        cert = %cert_path.display(),
                        key = %key_path.display(),
                        "TLS reload on SIGHUP failed; keeping previous config"
                    );
                }
            }
        }
    });
    Ok(())
}

/// Non-unix stub — the platform has no SIGHUP so runtime reload is
/// not offered. The caller still passes the paths (so the signature
/// stays the same across platforms); we log a single INFO line so an
/// operator on Windows understands why sending a signal did nothing.
#[cfg(not(unix))]
pub fn spawn_reload_on_sighup(
    _shared: SharedServerConfig,
    _cert_path: PathBuf,
    _key_path: PathBuf,
    _http2_mode: Http2Mode,
) -> Result<()> {
    tracing::warn!(
        "SIGHUP-based TLS reload is not available on this platform; \
         restart the process to pick up new cert/key material"
    );
    Ok(())
}

// ---------------------------------------------------------------------
// HTTP/2 negotiation helpers — shared between the TLS accept path
// (ALPN) and the plain-TCP accept path (h2c "prior knowledge" preface).
// Both `serve` and `gateway` dispatchers consult these before choosing
// between hyper's `http1::Builder` and `http2::Builder`.
// ---------------------------------------------------------------------

/// The wire protocol negotiated (or peeked) for a single accepted
/// connection. Only two possibilities today — HTTP/1.1 or HTTP/2. The
/// dispatcher uses it to pick the hyper serve loop; either variant can
/// come from either the TLS-ALPN path or the plain-TCP preface path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NegotiatedProtocol {
    Http1,
    Http2,
}

/// The exact 24-byte HTTP/2 client connection preface from RFC 7540
/// §3.5. A client speaking h2c "prior knowledge" (unencrypted HTTP/2,
/// no HTTP/1.1 Upgrade dance) sends these bytes verbatim as the first
/// application data on the TCP connection.
///
/// Public so tests in dependent modules can pin its exact bytes without
/// re-deriving the constant. Kept as `&[u8; 24]` (fixed size) so the
/// comparison in `detect_h2c_preface` stays a byte-array equality check
/// rather than a slice compare with runtime length reasoning.
pub const H2_PREFACE: &[u8; 24] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";

/// Given the first 24 bytes read off the wire, decide whether this
/// connection is HTTP/2 (h2c "prior knowledge"). Kept as a pure
/// function so unit tests exercise it without spinning a listener; the
/// I/O read is the caller's responsibility (see the accept-loop wrappers
/// in `serve.rs` / `gateway.rs`).
///
/// Returns `true` iff the bytes match the exact preface byte-for-byte.
/// Any deviation — a leading `GET`, a truncated `PRI * HTTP/2.0`, or
/// even a valid preamble followed by wrong terminator — returns `false`.
pub fn detect_h2c_preface(first_bytes: &[u8; 24]) -> bool {
    first_bytes == H2_PREFACE
}

// ---------------------------------------------------------------------
// Tests — synthesize a fresh keypair with rcgen (dev-dep) and confirm
// the loader accepts what it writes.
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Write `bytes` to `dir/name` and return the path. Panics on any
    /// I/O error — the caller is a test that would want to fail loudly.
    fn write_file(dir: &Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = dir.join(name);
        let mut f = File::create(&p).expect("create tmp file");
        f.write_all(bytes).expect("write tmp file");
        p
    }

    /// Happy path: a self-signed keypair round-trips through the loader
    /// and comes back with the expected ALPN and no client-cert auth.
    #[test]
    fn loads_pkcs8_pem_pair_generated_by_rcgen() {
        let cert_key =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
                .expect("generate self-signed");
        let cert_pem = cert_key.cert.pem();
        // rcgen 0.13 emits PKCS8 for the default keypair, exactly what
        // the loader's `private_key` scanner expects to find first.
        let key_pem = cert_key.key_pair.serialize_pem();

        let tmp = tempfile::tempdir().expect("tmpdir");
        let cert_path = write_file(tmp.path(), "cert.pem", cert_pem.as_bytes());
        let key_path = write_file(tmp.path(), "key.pem", key_pem.as_bytes());

        let cfg = load_server_config(&cert_path, &key_path, Http2Mode::On)
            .expect("load_server_config");
        assert_eq!(
            cfg.alpn_protocols,
            vec![b"h2".to_vec(), b"http/1.1".to_vec()],
            "default (Http2Mode::On) must advertise both h2 and http/1.1, h2 first"
        );
    }

    /// `Http2Mode::Off` restricts ALPN to `http/1.1` — the pre-HTTP/2
    /// behavior of this binary. Pin this shape so a future refactor of
    /// [`Http2Mode::alpn_protocols`] can't silently start advertising
    /// h2 when the operator asked us not to.
    #[test]
    fn loads_pem_pair_with_http2_off_advertises_h1_only() {
        let cert_key =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
                .expect("generate self-signed");
        let tmp = tempfile::tempdir().expect("tmpdir");
        let cert_path = write_file(tmp.path(), "cert.pem", cert_key.cert.pem().as_bytes());
        let key_path = write_file(
            tmp.path(),
            "key.pem",
            cert_key.key_pair.serialize_pem().as_bytes(),
        );
        let cfg = load_server_config(&cert_path, &key_path, Http2Mode::Off)
            .expect("load_server_config");
        assert_eq!(cfg.alpn_protocols, vec![b"http/1.1".to_vec()]);
    }

    /// `Http2Mode::Only` restricts ALPN to `h2`; an HTTP/1.1 client
    /// that doesn't include `h2` in its ALPN offer will be rejected at
    /// the handshake stage by rustls itself.
    #[test]
    fn loads_pem_pair_with_http2_only_advertises_h2_only() {
        let cert_key =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
                .expect("generate self-signed");
        let tmp = tempfile::tempdir().expect("tmpdir");
        let cert_path = write_file(tmp.path(), "cert.pem", cert_key.cert.pem().as_bytes());
        let key_path = write_file(
            tmp.path(),
            "key.pem",
            cert_key.key_pair.serialize_pem().as_bytes(),
        );
        let cfg = load_server_config(&cert_path, &key_path, Http2Mode::Only)
            .expect("load_server_config");
        assert_eq!(cfg.alpn_protocols, vec![b"h2".to_vec()]);
    }

    /// A cert file with no PEM blocks (empty, or comments only) must
    /// error rather than silently produce an unusable config.
    #[test]
    fn empty_cert_file_errors_with_path_context() {
        let tmp = tempfile::tempdir().expect("tmpdir");
        let cert_path = write_file(tmp.path(), "empty-cert.pem", b"");
        // Fresh key — the failure must come from the empty cert, not
        // from a follow-on parse of the key.
        let cert_key =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
                .expect("generate self-signed");
        let key_path = write_file(
            tmp.path(),
            "key.pem",
            cert_key.key_pair.serialize_pem().as_bytes(),
        );

        let err = load_server_config(&cert_path, &key_path, Http2Mode::On)
            .expect_err("empty cert file must error");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("no certificates found"),
            "error must mention missing certificates: {msg}"
        );
        assert!(
            msg.contains("empty-cert.pem"),
            "error must include the offending path: {msg}"
        );
    }

    // -----------------------------------------------------------------
    // Idempotency across two successive loads of the same fixture.
    //
    // The reload path calls `load_server_config` every SIGHUP. If two
    // consecutive loads of the same on-disk bytes produced configs
    // that differed in some observable-on-the-wire way (advertised a
    // different leaf cert, negotiated a different cipher class), an
    // operator watching cert fingerprints across a "reload with no
    // file change" would see churn. We assert instead: two loads → same
    // leaf cert bytes observed on the wire by a client that completes
    // the handshake. Memory identity is NOT asserted (the reload path
    // deliberately allocates a fresh `Arc<ServerConfig>`).
    // -----------------------------------------------------------------

    /// A `ServerCertVerifier` that trusts everything — the handshake
    /// test wants to inspect the presented cert, not enforce a PKI.
    /// Every trait method is required by rustls; we implement each as
    /// the minimum "accept" answer.
    #[derive(Debug)]
    struct AcceptAnyServerCert;

    impl rustls::client::danger::ServerCertVerifier for AcceptAnyServerCert {
        fn verify_server_cert(
            &self,
            _end_entity: &rustls::pki_types::CertificateDer<'_>,
            _intermediates: &[rustls::pki_types::CertificateDer<'_>],
            _server_name: &rustls::pki_types::ServerName<'_>,
            _ocsp_response: &[u8],
            _now: rustls::pki_types::UnixTime,
        ) -> std::result::Result<
            rustls::client::danger::ServerCertVerified,
            rustls::Error,
        > {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            _message: &[u8],
            _cert: &rustls::pki_types::CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> std::result::Result<
            rustls::client::danger::HandshakeSignatureValid,
            rustls::Error,
        > {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }

        fn verify_tls13_signature(
            &self,
            _message: &[u8],
            _cert: &rustls::pki_types::CertificateDer<'_>,
            _dss: &rustls::DigitallySignedStruct,
        ) -> std::result::Result<
            rustls::client::danger::HandshakeSignatureValid,
            rustls::Error,
        > {
            Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            rustls::crypto::ring::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    /// Run one TLS handshake against `cfg` on 127.0.0.1:0 and return
    /// the leaf certificate bytes the server presented. Both sides run
    /// on the current tokio runtime; the server task exits after the
    /// handshake completes.
    async fn leaf_cert_from_handshake(cfg: Arc<ServerConfig>) -> Vec<u8> {
        use tokio::io::AsyncWriteExt;
        use tokio::net::{TcpListener, TcpStream};
        use tokio_rustls::TlsConnector;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let acceptor = TlsAcceptor::from(cfg);
        let server = tokio::spawn(async move {
            let (sock, _peer) = listener.accept().await.expect("accept");
            let mut tls = acceptor.accept(sock).await.expect("server handshake");
            // Close cleanly so the client's read after handshake resolves.
            let _ = tls.shutdown().await;
        });

        let mut client_cfg = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyServerCert))
            .with_no_client_auth();
        // Match the server's ALPN so the negotiation succeeds cleanly.
        client_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = TlsConnector::from(Arc::new(client_cfg));
        let sock = TcpStream::connect(addr).await.expect("client connect");
        let stream = connector
            .connect(
                rustls::pki_types::ServerName::try_from("localhost").expect("server_name"),
                sock,
            )
            .await
            .expect("client handshake");
        // `peer_certificates()` is populated after the handshake for a
        // rustls client session; the loader always installs a single
        // leaf via `with_single_cert`, so we take element 0.
        let (_, session) = stream.get_ref();
        let leaf = session
            .peer_certificates()
            .expect("peer_certificates present after handshake")
            .first()
            .expect("at least one cert in chain")
            .to_vec();
        drop(stream);
        server.await.expect("server task join");
        leaf
    }

    #[tokio::test]
    async fn load_server_config_is_idempotent_via_handshake() {
        let cert_key =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
                .expect("generate self-signed");
        let cert_pem = cert_key.cert.pem();
        let key_pem = cert_key.key_pair.serialize_pem();

        let tmp = tempfile::tempdir().expect("tmpdir");
        let cert_path = write_file(tmp.path(), "cert.pem", cert_pem.as_bytes());
        let key_path = write_file(tmp.path(), "key.pem", key_pem.as_bytes());

        let cfg_a = load_server_config(&cert_path, &key_path, Http2Mode::On)
            .expect("load a");
        let cfg_b = load_server_config(&cert_path, &key_path, Http2Mode::On)
            .expect("load b");

        // Deliberately non-identity: the reload path returns a fresh
        // Arc every time, and we don't want tests to accidentally
        // encode "the loader is memoized" as a load-bearing property.
        assert!(
            !Arc::ptr_eq(&cfg_a, &cfg_b),
            "successive loads must allocate distinct Arcs — the reload path relies on this"
        );

        let leaf_a = leaf_cert_from_handshake(cfg_a).await;
        let leaf_b = leaf_cert_from_handshake(cfg_b).await;
        assert_eq!(
            leaf_a, leaf_b,
            "two loads of the same fixture must present identical leaf certs on the wire"
        );
    }

    /// A different fixture → different leaf. Sanity check that the
    /// handshake-inspection helper actually observes cert changes;
    /// without this a broken helper could pass the idempotency test by
    /// always returning empty bytes.
    #[tokio::test]
    async fn different_fixtures_present_different_leaves() {
        let mk = || {
            let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
                .expect("generate self-signed");
            let cert_pem = ck.cert.pem();
            let key_pem = ck.key_pair.serialize_pem();
            let tmp = tempfile::tempdir().expect("tmpdir");
            let cp = write_file(tmp.path(), "cert.pem", cert_pem.as_bytes());
            let kp = write_file(tmp.path(), "key.pem", key_pem.as_bytes());
            let cfg = load_server_config(&cp, &kp, Http2Mode::On).expect("load");
            (tmp, cfg)
        };
        let (_ta, cfg_a) = mk();
        let (_tb, cfg_b) = mk();
        let leaf_a = leaf_cert_from_handshake(cfg_a).await;
        let leaf_b = leaf_cert_from_handshake(cfg_b).await;
        assert_ne!(
            leaf_a, leaf_b,
            "distinct rcgen fixtures must produce distinct leaf certs — helper sanity check"
        );
    }

    /// The `make_shared` + `current_acceptor` pair is what the accept
    /// loop uses on every new TCP connection: build a fresh acceptor
    /// off the swap. Confirm the round-trip works and the acceptor
    /// serves the config we installed.
    #[tokio::test]
    async fn current_acceptor_reflects_stored_config() {
        let cert_key =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()])
                .expect("generate self-signed");
        let cert_pem = cert_key.cert.pem();
        let key_pem = cert_key.key_pair.serialize_pem();
        let tmp = tempfile::tempdir().expect("tmpdir");
        let cp = write_file(tmp.path(), "cert.pem", cert_pem.as_bytes());
        let kp = write_file(tmp.path(), "key.pem", key_pem.as_bytes());

        let cfg = load_server_config(&cp, &kp, Http2Mode::On).expect("load");
        let shared = make_shared(cfg.clone());
        // The acceptor points at the same Arc we handed in.
        let acceptor = current_acceptor(&shared);
        // TlsAcceptor exposes no getter for its internal Arc, so this
        // test asserts by proxy: a handshake against a listener bound
        // with `acceptor` presents the same leaf bytes as a handshake
        // built directly from `cfg`.
        let leaf_direct = leaf_cert_from_handshake(cfg).await;
        let leaf_via_swap = leaf_via_acceptor(acceptor).await;
        assert_eq!(leaf_direct, leaf_via_swap);
    }

    /// Same shape as [`leaf_cert_from_handshake`], but starting from a
    /// pre-built [`TlsAcceptor`] rather than an `Arc<ServerConfig>`.
    /// Used by the `current_acceptor` round-trip test to confirm the
    /// swap-derived acceptor speaks the same cert as a directly-built
    /// one.
    async fn leaf_via_acceptor(acceptor: TlsAcceptor) -> Vec<u8> {
        use tokio::io::AsyncWriteExt;
        use tokio::net::{TcpListener, TcpStream};
        use tokio_rustls::TlsConnector;

        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("local_addr");
        let server = tokio::spawn(async move {
            let (sock, _peer) = listener.accept().await.expect("accept");
            let mut tls = acceptor.accept(sock).await.expect("server handshake");
            let _ = tls.shutdown().await;
        });

        let mut client_cfg = rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AcceptAnyServerCert))
            .with_no_client_auth();
        client_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        let connector = TlsConnector::from(Arc::new(client_cfg));
        let sock = TcpStream::connect(addr).await.expect("client connect");
        let stream = connector
            .connect(
                rustls::pki_types::ServerName::try_from("localhost").expect("server_name"),
                sock,
            )
            .await
            .expect("client handshake");
        let (_, session) = stream.get_ref();
        let leaf = session
            .peer_certificates()
            .expect("peer_certificates present after handshake")
            .first()
            .expect("at least one cert in chain")
            .to_vec();
        drop(stream);
        server.await.expect("server task join");
        leaf
    }

    // -----------------------------------------------------------------
    // Http2Mode + h2c preface — parser + detector pinning. The
    // detector is a fixed-length byte compare, but the failure modes
    // (leading-`GET`, truncated preamble, wrong terminator) are all
    // load-bearing behavior for the plain-TCP dispatcher, so each is
    // covered explicitly.
    // -----------------------------------------------------------------

    #[test]
    fn http2_mode_parses_all_three_variants() {
        assert_eq!(Http2Mode::parse("on").unwrap(), Http2Mode::On);
        assert_eq!(Http2Mode::parse("off").unwrap(), Http2Mode::Off);
        assert_eq!(Http2Mode::parse("only").unwrap(), Http2Mode::Only);
    }

    #[test]
    fn http2_mode_rejects_unknown() {
        let e = Http2Mode::parse("2").unwrap_err();
        let msg = format!("{e:#}");
        assert!(msg.contains("expected 'on', 'off', or 'only'"), "got: {msg}");
        // Non-empty case names the offending token so an operator with
        // a typo sees exactly what they wrote back.
        assert!(msg.contains("\"2\""), "got: {msg}");
    }

    #[test]
    fn http2_mode_rejects_mixed_case() {
        // Lowercase-only, mirroring the other short-enum flags in this
        // crate (`--http2 ON` is rejected).
        assert!(Http2Mode::parse("On").is_err());
        assert!(Http2Mode::parse("OFF").is_err());
    }

    #[test]
    fn http2_mode_alpn_orders_h2_first_when_both() {
        // The preference ordering is load-bearing: a client that
        // supports both must pick h2. rustls picks the FIRST protocol
        // from the server's list that also appears in the client's
        // offer, so `h2` must sit ahead of `http/1.1` in the vec.
        let alpn = Http2Mode::On.alpn_protocols();
        assert_eq!(alpn, vec![b"h2".to_vec(), b"http/1.1".to_vec()]);
    }

    #[test]
    fn http2_mode_alpn_off_is_h1_only() {
        assert_eq!(Http2Mode::Off.alpn_protocols(), vec![b"http/1.1".to_vec()]);
    }

    #[test]
    fn http2_mode_alpn_only_is_h2_only() {
        assert_eq!(Http2Mode::Only.alpn_protocols(), vec![b"h2".to_vec()]);
    }

    #[test]
    fn http2_mode_accepts_h2_matches_alpn_shape() {
        // Belt-and-braces: keep `accepts_h2()` in sync with whether
        // `h2` appears anywhere in the advertised ALPN list.
        for mode in [Http2Mode::On, Http2Mode::Off, Http2Mode::Only] {
            let has_h2_in_alpn =
                mode.alpn_protocols().iter().any(|p| p == b"h2");
            assert_eq!(mode.accepts_h2(), has_h2_in_alpn, "mode={mode:?}");
        }
    }

    #[test]
    fn detect_h2c_preface_matches_exact_bytes() {
        assert!(detect_h2c_preface(H2_PREFACE));
    }

    #[test]
    fn detect_h2c_preface_rejects_h1_get() {
        // A real HTTP/1.1 request-line + host header, exactly 24 bytes.
        let mut buf = [0u8; 24];
        let sample = b"GET / HTTP/1.1\r\nHost:x\r\n";
        assert_eq!(sample.len(), 24, "test fixture size drift");
        buf.copy_from_slice(sample);
        assert!(!detect_h2c_preface(&buf));
    }

    #[test]
    fn detect_h2c_preface_rejects_truncated_preface() {
        // First 24 bytes are `PRI * HTTP/2.0\r\n\r\n` followed by
        // padding rather than `SM\r\n\r\n`. The dispatcher must not
        // treat that as h2c.
        let mut buf = *H2_PREFACE;
        buf[20] = b'X'; // corrupt inside the trailing `SM\r\n\r\n`
        assert!(!detect_h2c_preface(&buf));
    }

    #[test]
    fn detect_h2c_preface_rejects_leading_zero_bytes() {
        // Junk that couldn't possibly be a preface. This case exists so
        // a random port-scanner's payload cannot slip through.
        let buf = [0u8; 24];
        assert!(!detect_h2c_preface(&buf));
    }
}
