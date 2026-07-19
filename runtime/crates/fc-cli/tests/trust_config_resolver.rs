//! Integration tests for the wave-23 `[[principal_resolver]]` TOML
//! schema.
//!
//! These tests exercise the parser + registry build in
//! [`fc_cli::trust_config_resolver::build_registry_from_str`] directly
//! rather than driving the whole `fc verify` binary — the resolver
//! surface is a library-level admission-time check and every failure
//! case wants to land on a specific error variant.
//!
//! The CLI-facing wiring is covered by the existing `tests/verify.rs`
//! `--trust-config` end-to-end suite; those already spawn the compiled
//! `fc` binary and confirm the `ExitCode::Config` mapping. What the
//! parser-level tests here add is fine-grained coverage of the six
//! shapes wave-23 must accept or reject.

use std::io::{sink, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use fc_cli::trust_config_resolver::{
    build_blocking_https_transport, build_registry_from_str,
    TrustConfigResolverError, DID_WEB_MAX_BODY_BYTES,
};

use rcgen::{
    date_time_ymd, BasicConstraints as RcBasicConstraints, CertificateParams, DnType,
    IsCa, KeyPair, PKCS_ED25519,
};

/// Ephemeral scratch dir path — everything under here is cleaned up at
/// the end of each test.
fn tempdir(name: &str) -> std::path::PathBuf {
    let mut base = std::env::temp_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.push(format!("{name}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

/// Build a self-signed CA and write its PEM to `path`. Returns the DER
/// bytes so callers who want to build the same anchor in memory (e.g.
/// pin `TrustStore::from_ders` against the on-disk file) can.
fn write_self_signed_ca_pem(path: &std::path::Path, cn: &str) -> Vec<u8> {
    let mut params = CertificateParams::new(Vec::<String>::new()).unwrap();
    params.is_ca = IsCa::Ca(RcBasicConstraints::Unconstrained);
    params.not_before = date_time_ymd(2000, 1, 1);
    params.not_after = date_time_ymd(2100, 1, 1);
    params.distinguished_name.push(DnType::CommonName, cn);
    let key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
    let cert = params.self_signed(&key).unwrap();
    let der = cert.der().as_ref().to_vec();
    let pem_text = pem::encode(&pem::Pem::new("CERTIFICATE", der.clone()));
    std::fs::write(path, pem_text).unwrap();
    der
}

#[test]
fn trust_config_registers_pkcs11_x509_with_stub_fetcher() {
    let dir = tempdir("trust-config-resolver-pkcs11-stub");
    let anchor_path = dir.join("root-ca.pem");
    write_self_signed_ca_pem(&anchor_path, "Root CA");

    let toml = format!(
        r#"
[[principal_resolver]]
scheme = "pkcs11"
type = "pkcs11-x509"
trust_anchors = ["{}"]
cert_fetcher = {{ type = "stub" }}
"#,
        anchor_path.display(),
    );

    let mut warnings: Vec<u8> = Vec::new();
    let registry = build_registry_from_str(&toml, &mut warnings)
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("pkcs11").expect("pkcs11 scheme registered");
    assert_eq!(resolver.scheme(), "pkcs11");

    // The stub cert_fetcher documented behaviour is a stderr warning at
    // start-up. The wave-23 impl writes exactly one warning line.
    let warnings = String::from_utf8(warnings).unwrap();
    assert!(
        warnings.contains("stub cert_fetcher"),
        "expected stub-cert_fetcher warning; got {warnings:?}",
    );

    let _ = std::fs::remove_file(&anchor_path);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn trust_config_registers_did_web_with_stub_transport() {
    let toml = r#"
[[principal_resolver]]
scheme = "did:web"
type = "did-web"
transport = { type = "stub", canned_json = "{}" }
"#;

    let registry = build_registry_from_str(toml, &mut sink())
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("did:web").expect("did:web registered");
    assert_eq!(resolver.scheme(), "did:web");
}

#[test]
fn trust_config_registers_did_key() {
    let toml = r#"
[[principal_resolver]]
scheme = "did:key"
type = "did-key"
"#;

    let registry = build_registry_from_str(toml, &mut sink())
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("did:key").expect("did:key registered");
    assert_eq!(resolver.scheme(), "did:key");
}

#[test]
fn trust_config_unknown_resolver_kind_returns_config_error() {
    // The parser flags unknown `type` values. Serde's default handling
    // for a tagged enum surfaces the error as `Toml` (parser can't
    // route the tag) — either shape is a config error the CLI maps to
    // ExitCode::Config.
    let toml = r#"
[[principal_resolver]]
scheme = "did:whatever"
type = "not-a-real-kind"
"#;

    match build_registry_from_str(toml, &mut sink()) {
        Err(TrustConfigResolverError::Toml(msg)) => {
            assert!(
                msg.to_lowercase().contains("not-a-real-kind")
                    || msg.to_lowercase().contains("unknown variant")
                    || msg.to_lowercase().contains("variant"),
                "diagnostic should mention the bad `type` value or unknown-variant; got {msg}",
            );
        }
        Err(TrustConfigResolverError::UnknownKind { ty, .. }) => {
            assert_eq!(ty, "not-a-real-kind");
        }
        other => panic!("expected UnknownKind or Toml, got {other:?}"),
    }
}

#[test]
fn trust_config_pkcs11_x509_missing_trust_anchors_returns_config_error() {
    let toml = r#"
[[principal_resolver]]
scheme = "pkcs11"
type = "pkcs11-x509"
cert_fetcher = { type = "stub" }
"#;

    match build_registry_from_str(toml, &mut sink()) {
        Err(TrustConfigResolverError::Pkcs11MissingTrustAnchors(0)) => {}
        other => panic!("expected Pkcs11MissingTrustAnchors, got {other:?}"),
    }
}

#[test]
fn trust_config_did_web_reqwest_transport_parses() {
    // Wave-24 shipped `transport = { type = "reqwest", ... }` as a
    // parse-only shape. This wave renames the type to `blocking-https`
    // (the impl is now ureq-backed) AND wires the closure end-to-end,
    // so the test's asserted behaviour widens: the shape must still
    // parse and yield a registered resolver, AND the transport closure
    // must actually fire against a stubbed URL.
    let toml = r#"
[[principal_resolver]]
scheme = "did:web"
type = "did-web"
transport = { type = "blocking-https", user_agent = "fc/0.1", timeout_ms = 5000 }
"#;

    let registry = build_registry_from_str(toml, &mut sink())
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("did:web").expect("did:web registered");
    assert_eq!(resolver.scheme(), "did:web");

    // The resolver's transport field is private — call the public
    // helper `build_blocking_https_transport` with the same config the
    // TOML uses and confirm the closure round-trips a canned body from
    // a local `TcpListener`-backed stub. `build_did_web_transport`
    // dispatches to the identical helper for the `blocking-https`
    // arm, so verifying the helper here verifies the wired closure.
    let server = HttpServer::spawn(ok_response(b"{\"stub\": true}"));
    let transport = build_blocking_https_transport("fc/0.1".to_string(), 5_000);
    let body = transport(&server.url)
        .expect("blocking-https closure returns body bytes");
    assert_eq!(body, b"{\"stub\": true}");
}

#[test]
fn trust_config_did_web_blocking_https_returns_body_bytes() {
    // Happy path: 200 + canned JSON. The closure hands the bytes back
    // verbatim so `DidWebResolver` can parse them.
    let server = HttpServer::spawn(ok_response(b"{\"verificationMethod\":[]}"));
    let transport = build_blocking_https_transport("fc/0.1".to_string(), 5_000);
    let body = transport(&server.url).expect("200 body must return bytes");
    assert_eq!(body, b"{\"verificationMethod\":[]}");
}

#[test]
fn trust_config_did_web_blocking_https_timeout_returns_transport_error() {
    // Server accepts the connection, drains headers, then sleeps past
    // the client's 200 ms timeout without writing anything. ureq
    // normalises the socket-read timeout (either `TimedOut` on Linux
    // or `WouldBlock` on macOS) into a Transport error whose message
    // contains "timed out"; the closure re-formats that as
    // "timed out: <ureq msg>".
    let server = HttpServer::spawn_delayed(
        ok_response(b"unused"),
        Duration::from_secs(2),
    );
    let transport = build_blocking_https_transport("fc/0.1".to_string(), 200);
    let err = transport(&server.url).expect_err("timeout must surface as Err");
    assert!(
        err.contains("timed out"),
        "expected 'timed out' in transport error, got {err:?}",
    );
}

#[test]
fn trust_config_did_web_blocking_https_404_returns_transport_error() {
    // 404 responses must land on an error string whose diagnostic
    // starts with "404", so that `DidWebResolver`'s convention
    // (`starts_with("404")` → NotFound) maps cleanly.
    let server = HttpServer::spawn(status_response(404, "Not Found"));
    let transport = build_blocking_https_transport("fc/0.1".to_string(), 5_000);
    let err = transport(&server.url).expect_err("404 must surface as Err");
    assert!(
        err.starts_with("404"),
        "expected leading '404' in transport error, got {err:?}",
    );
}

#[test]
fn trust_config_did_web_blocking_https_body_over_cap_returns_transport_error() {
    // A response one byte larger than the cap must land on the "body
    // exceeded" diagnostic. Serving exactly cap + 1 bytes keeps the
    // test fast (no need to actually push a full 1 MiB body) while
    // still exercising the >-cap comparison.
    let over = vec![b'x'; DID_WEB_MAX_BODY_BYTES + 1];
    let server = HttpServer::spawn(ok_response(&over));
    let transport = build_blocking_https_transport("fc/0.1".to_string(), 5_000);
    let err = transport(&server.url).expect_err("over-cap must surface as Err");
    assert!(
        err.contains("body exceeded"),
        "expected 'body exceeded' in transport error, got {err:?}",
    );
}

// ── Tiny in-test HTTP server ──────────────────────────────────────────
//
// Mirrors the wave-3 `fc-revocation` poller test pattern: bind to
// `127.0.0.1:0`, accept one connection, drain the request, write a
// canned response, then close. Enough to drive `ureq` through every
// success and error path this suite cares about without pulling in a
// real HTTP-server dep.

struct HttpServer {
    url: String,
    _handle: JoinHandle<()>,
}

impl HttpServer {
    fn spawn(response: Vec<u8>) -> Self {
        Self::spawn_inner(response, None)
    }

    fn spawn_delayed(response: Vec<u8>, delay: Duration) -> Self {
        Self::spawn_inner(response, Some(delay))
    }

    fn spawn_inner(response: Vec<u8>, delay: Option<Duration>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let url = format!("http://{addr}/.well-known/did.json");
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                drain_request(&mut stream);
                if let Some(d) = delay {
                    thread::sleep(d);
                }
                let _ = stream.write_all(&response);
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        Self {
            url,
            _handle: handle,
        }
    }
}

/// Read a whole HTTP request from `stream` — headers only, we drop
/// any body. Enough to make the client believe we are a real server.
fn drain_request(stream: &mut TcpStream) {
    let mut buf = [0u8; 4096];
    let mut total = Vec::new();
    while total.windows(4).all(|w| w != b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => total.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
        if total.len() > 16 * 1024 {
            break;
        }
    }
}

fn ok_response(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    write!(
        out,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    out.extend_from_slice(body);
    out
}

fn status_response(code: u16, reason: &str) -> Vec<u8> {
    let mut out = Vec::new();
    write!(
        out,
        "HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    out
}

#[test]
fn trust_config_registers_spiffe() {
    // Optional but exercises the fourth wave-23 kind. Both the parse
    // and the registration must succeed.
    let toml = r#"
[[principal_resolver]]
scheme = "spiffe"
type = "spiffe"
"#;

    let registry = build_registry_from_str(toml, &mut sink())
        .expect("resolver parses")
        .expect("registry populated");
    let resolver = registry.get("spiffe").expect("spiffe registered");
    assert_eq!(resolver.scheme(), "spiffe");
}

#[test]
fn trust_config_signer_only_yields_empty_registry() {
    // The existing `[[signer]]` blocks in a trust-config file must not
    // trigger a resolver registration on their own — an operator who
    // has not opted into wave-23 keeps the wave-22 verifier posture.
    let toml = r#"
[[signer]]
principal = { type = "did-web", value = "auth.example.com" }
algorithm = "EdDSA"
key = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
"#;

    let registry = build_registry_from_str(toml, &mut sink()).expect("parse");
    assert!(registry.is_none(), "signer-only file must yield no registry");
}

#[test]
fn trust_config_pkcs11_missing_trust_anchor_file_returns_config_error() {
    // If `trust_anchors` names a path that does not exist on disk, the
    // parser surfaces `Pkcs11File` with source_kind = "trust_anchor" so
    // an operator sees exactly which anchor is broken.
    let toml = r#"
[[principal_resolver]]
scheme = "pkcs11"
type = "pkcs11-x509"
trust_anchors = ["/definitely/does/not/exist/ca.pem"]
cert_fetcher = { type = "stub" }
"#;

    match build_registry_from_str(toml, &mut sink()) {
        Err(TrustConfigResolverError::Pkcs11File {
            source_kind: "trust_anchor",
            ..
        }) => {}
        other => panic!("expected Pkcs11File(trust_anchor), got {other:?}"),
    }
}
