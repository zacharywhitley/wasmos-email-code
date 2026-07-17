//! Integration tests for `fc revoke poll` and `fc revoke show`.
//!
//! The pattern mirrors `fc-revocation`'s poller tests: bind a
//! `TcpListener` on `127.0.0.1:0`, hand-write an HTTP response with a
//! signed `.fcrev` body, spawn the `fc` binary against that URL, and
//! then inspect the resulting cache file and the CLI's stdout summary.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::thread::{self, JoinHandle};

use assert_cmd::Command;
use ciborium::Value as CborValue;
use coset::{
    iana, CoseSignBuilder, CoseSignatureBuilder, HeaderBuilder, TaggedCborSerializable,
};
use fc_issuer::Signer as _;
use fc_manifest::Principal as ManifestPrincipal;
use fc_revocation::{
    external_aad, Principal, RevocationCache, RevocationEntry, RevocationEnvelope,
    RevocationSet, ENVELOPE_VERSION_1, REVOCATION_SET_VERSION,
};
use fc_signature::SIGNER_LABEL;
use fc_signer_software::Ed25519Signer;

// ─── Test HTTP responder ────────────────────────────────────────────

struct HttpServer {
    url: String,
    _handle: JoinHandle<()>,
}

impl HttpServer {
    /// Spawn a one-shot HTTP responder on `127.0.0.1:0` that writes
    /// `response` verbatim on the first accepted connection.
    fn spawn(response: Vec<u8>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let url = format!("http://{}", addr);
        let handle = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                drain_request(&mut stream);
                let _ = stream.write_all(&response);
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        Self { url, _handle: handle }
    }
}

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

// ─── Signed .fcrev factory ──────────────────────────────────────────

fn test_signer(host: &str) -> Ed25519Signer {
    // Deterministic seed derived from the host name — every test builds
    // its own signer, but re-runs of the same test always get the same
    // key material.
    let mut seed = [0u8; 32];
    for (i, b) in host.as_bytes().iter().take(32).enumerate() {
        seed[i] = *b;
    }
    Ed25519Signer::from_seed(seed, ManifestPrincipal::DidWeb(host.to_string()))
}

fn principal_to_cbor(p: &ManifestPrincipal) -> CborValue {
    let (ty, val) = match p {
        ManifestPrincipal::DidWeb(s) => ("did:web", s.as_str()),
        ManifestPrincipal::DidKey(s) => ("did:key", s.as_str()),
        ManifestPrincipal::Spiffe(s) => ("spiffe", s.as_str()),
        ManifestPrincipal::Opaque(s) => ("opaque", s.as_str()),
    };
    CborValue::Map(vec![
        (
            CborValue::Text("type".to_string()),
            CborValue::Text(ty.to_string()),
        ),
        (
            CborValue::Text("value".to_string()),
            CborValue::Text(val.to_string()),
        ),
    ])
}

fn sample_cookie_id(seed: u8) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = seed.wrapping_add(i as u8);
    }
    out
}

fn sample_set(host: &str, epoch: u64) -> RevocationSet {
    let now = current_unix_secs();
    RevocationSet {
        version: REVOCATION_SET_VERSION,
        issuer: Principal {
            kind: "did:web".to_string(),
            value: host.to_string(),
        },
        issued: now - 60,
        expires: now + 3_600,
        epoch,
        scope: None,
        revocations: vec![
            RevocationEntry::Cookie {
                id: sample_cookie_id(epoch as u8),
                since: None,
                reason: Some("issued in error".into()),
            },
            RevocationEntry::Cookie {
                id: sample_cookie_id((epoch as u8).wrapping_add(1)),
                since: None,
                reason: None,
            },
        ],
    }
}

fn build_signed_fcrev(set: &RevocationSet, signer: &Ed25519Signer) -> Vec<u8> {
    let payload = set.write_payload().expect("write payload");
    let aad = external_aad(ENVELOPE_VERSION_1);

    let signer_principal = signer.signer_principal();
    let sig_entry = CoseSignatureBuilder::new()
        .protected(
            HeaderBuilder::new()
                .algorithm(iana::Algorithm::EdDSA)
                .text_value(
                    SIGNER_LABEL.to_string(),
                    principal_to_cbor(&signer_principal),
                )
                .build(),
        )
        .build();

    let signed = CoseSignBuilder::new()
        .payload(payload)
        .add_created_signature(sig_entry, &aad, |tbs| signer.sign(tbs).expect("sign"))
        .build();
    let cose_bytes = signed.to_tagged_vec().expect("to_tagged_vec");

    let env = RevocationEnvelope {
        version: ENVELOPE_VERSION_1,
        cose_sign_bytes: cose_bytes,
    };
    env.write().expect("write envelope")
}

fn current_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ─── Test helpers ───────────────────────────────────────────────────

fn tempdir(name: &str) -> PathBuf {
    let mut base = std::env::temp_dir();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    base.push(format!("{name}-{}-{now}", std::process::id()));
    std::fs::create_dir_all(&base).unwrap();
    base
}

fn trust_store_toml(host: &str, pubkey_hex: &str) -> String {
    format!(
        r#"
[[signer]]
label     = "{host}"
principal = {{ type = "did-web", value = "{host}" }}
algorithm = "EdDSA"
key       = "{pubkey_hex}"
"#,
    )
}

// ─── Actual integration tests ───────────────────────────────────────

#[test]
fn revoke_poll_creates_cache_and_prints_summary() {
    let host = "auth.example.com";
    let signer = test_signer(host);
    let set = sample_set(host, 7);
    let signed = build_signed_fcrev(&set, &signer);
    let server = HttpServer::spawn(ok_response(&signed));

    let dir = tempdir("fc-cli-revoke-poll-ok");
    let cache_path = dir.join("revocation.cache");
    let trust_path = dir.join("trust-store.toml");
    std::fs::write(
        &trust_path,
        trust_store_toml(host, &hex::encode(signer.public_key_bytes())),
    )
    .unwrap();

    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("revoke")
        .arg("poll")
        .arg("--url")
        .arg(&server.url)
        .arg("--trust-store")
        .arg(&trust_path)
        .arg("--cache")
        .arg(&cache_path)
        .assert()
        .code(0);

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.contains("merged"),
        "expected merged summary, got:\n{stdout}",
    );
    assert!(
        stdout.contains("epoch=7"),
        "expected epoch=7 in summary, got:\n{stdout}",
    );
    assert!(
        stdout.contains("inserted=2"),
        "expected inserted=2 (two entries) in summary, got:\n{stdout}",
    );

    // The cache file exists and can be parsed back.
    let bytes = std::fs::read(&cache_path).expect("cache written");
    let cache = RevocationCache::parse_from_bytes(&bytes).expect("cache parses");
    assert_eq!(cache.len(), 1);
    let issuer = Principal {
        kind: "did:web".into(),
        value: host.into(),
    };
    let cached = cache.get(&issuer).expect("issuer present");
    assert_eq!(cached.epoch, 7);
    assert_eq!(cached.revocations.len(), 2);

    // `fc revoke show` reads the file back and lists the cookie ids.
    let assert = Command::cargo_bin("fc")
        .unwrap()
        .arg("revoke")
        .arg("show")
        .arg("--cache")
        .arg(&cache_path)
        .assert()
        .code(0);
    let show_stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(show_stdout.contains("revocation-cache: 1 issuer(s)"));
    assert!(show_stdout.contains(&format!("issuer=did:web:{host}")));
    assert!(show_stdout.contains("epoch=7"));
    assert!(show_stdout.contains("kind=cookie"));
    assert!(show_stdout.contains("issued in error"));

    let _ = std::fs::remove_file(&cache_path);
    let _ = std::fs::remove_file(&trust_path);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn revoke_poll_untrusted_issuer_maps_to_revocation_exit_code() {
    // Sign with an attacker; trust only the legitimate issuer. The
    // poller rejects with UntrustedIssuer, which the CLI maps to
    // ExitCode::Revocation (66).
    let real = test_signer("auth.example.com");
    let attacker = test_signer("attacker.example.com");
    let set = sample_set("attacker.example.com", 1);
    let signed = build_signed_fcrev(&set, &attacker);
    let server = HttpServer::spawn(ok_response(&signed));

    let dir = tempdir("fc-cli-revoke-poll-untrusted");
    let cache_path = dir.join("revocation.cache");
    let trust_path = dir.join("trust-store.toml");
    std::fs::write(
        &trust_path,
        trust_store_toml("auth.example.com", &hex::encode(real.public_key_bytes())),
    )
    .unwrap();

    Command::cargo_bin("fc")
        .unwrap()
        .arg("revoke")
        .arg("poll")
        .arg("--url")
        .arg(&server.url)
        .arg("--trust-store")
        .arg(&trust_path)
        .arg("--cache")
        .arg(&cache_path)
        .assert()
        .code(66);

    let _ = std::fs::remove_file(&cache_path);
    let _ = std::fs::remove_file(&trust_path);
    let _ = std::fs::remove_dir(&dir);
}

#[test]
fn revoke_show_missing_cache_file_maps_to_cache_io_code() {
    Command::cargo_bin("fc")
        .unwrap()
        .arg("revoke")
        .arg("show")
        .arg("--cache")
        .arg("/definitely/not/a/real/cache.bin")
        .assert()
        .code(68);
}
