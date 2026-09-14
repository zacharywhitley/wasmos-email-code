//! HTTPS round-trip: the same handoff shape as `http_roundtrip.rs`,
//! but with a `tokio-rustls`-terminated server and a `rustls`-backed
//! `reqwest` client. Uses `rcgen` to mint a fresh self-signed cert at
//! test-time so no committed key material is required.

use std::net::SocketAddr;

use wasm_continuity::{
    ComponentDigest, ComponentIdentity, ContinuityEnvelope, EnvelopeBody, Generation,
    LogicalEncoding, LogicalState, WorkloadId,
};
use wasm_continuity_transport_http::{HandoffAck, HttpClient, HttpServer, TlsConfig};

fn loopback() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}

fn sample_envelope() -> ContinuityEnvelope {
    EnvelopeBody::new(
        WorkloadId::new(),
        Generation::new(1),
        ComponentIdentity {
            name: "counter".into(),
            version: "0.1.0".into(),
            digest: ComponentDigest::blake3_of(b"fake-component-bytes"),
        },
        LogicalState::new(LogicalEncoding::Json, b"{\"n\":42}".to_vec()),
    )
    .seal()
    .unwrap()
}

/// Write a self-signed cert + key pair to a temp dir. Returns the two
/// paths; the temp dir is kept alive via `_dir` so the paths stay
/// valid for the duration of the test.
fn make_self_signed_pair(dir: &std::path::Path) -> TlsConfig {
    // `rcgen::generate_simple_self_signed` produces a leaf cert for
    // the given SANs. `127.0.0.1` matches how the client connects.
    let subject_alt_names = vec!["127.0.0.1".to_string(), "localhost".to_string()];
    let cert = rcgen::generate_simple_self_signed(subject_alt_names).expect("rcgen");

    let cert_path = dir.join("cert.pem");
    let key_path = dir.join("key.pem");
    std::fs::write(&cert_path, cert.cert.pem()).expect("write cert.pem");
    std::fs::write(&key_path, cert.key_pair.serialize_pem()).expect("write key.pem");
    TlsConfig::new(cert_path, key_path)
}

#[test]
fn https_roundtrip_over_self_signed_loopback() {
    let dir = tempdir::TempDir::new_or_fallback();
    let tls = make_self_signed_pair(dir.path());

    let envelope = sample_envelope();
    let expected_workload = envelope.body.workload_id;

    let (addr, join) = HttpServer::serve_one_with_tls(loopback(), &tls, move |received| {
        assert_eq!(received.body.workload_id, expected_workload);
        received
            .verify_integrity()
            .expect("integrity checked before handler runs");
        HandoffAck::Activated {
            activated_generation: received.body.source_generation.next().unwrap(),
        }
    })
    .expect("bind + build rustls config");

    // Self-signed → client must accept the invalid cert chain. The
    // `with_danger_accept_invalid_certs` name is deliberate — real
    // deployments use a chain rooted in a CA the client trusts.
    let client =
        HttpClient::new(format!("https://{addr}/handoff")).with_danger_accept_invalid_certs(true);
    let src_ack = client.source_handoff(&envelope).expect("client handoff");
    let dst_ack = join.join().expect("server thread").expect("server ack");

    match (src_ack, dst_ack) {
        (
            HandoffAck::Activated {
                activated_generation: src,
            },
            HandoffAck::Activated {
                activated_generation: dst,
            },
        ) => {
            assert_eq!(
                src, dst,
                "source-observed ack must match destination-emitted ack"
            );
            assert_eq!(
                src,
                Generation::new(2),
                "activated generation must be source + 1"
            );
        }
        (s, d) => panic!("expected Activated + Activated, got {s:?} / {d:?}"),
    }
}

/// Local shim around `std::env::temp_dir` — avoids adding `tempfile`
/// as a dep purely for one test. Structured as a module so the test
/// call site above stays terse.
mod tempdir {
    use std::path::PathBuf;

    pub struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        /// Mint a fresh empty dir under `std::env::temp_dir()`. Uses
        /// `std::process::id()` + nanosecond timestamp so parallel
        /// test runs don't collide.
        pub fn new_or_fallback() -> Self {
            let mut base = std::env::temp_dir();
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let subdir = format!(
                "wasm-continuity-http-tls-test-{}-{}",
                std::process::id(),
                stamp,
            );
            base.push(subdir);
            std::fs::create_dir_all(&base).expect("mkdir temp");
            Self { path: base }
        }

        pub fn path(&self) -> &std::path::Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}
