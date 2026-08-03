//! Live-server tests using an in-process `tiny_http` origin.
//!
//! Confirms the URL construction, hash verification, 404 mapping,
//! size cap enforcement, and network-error taxonomy against a
//! real HTTP interaction rather than a mock.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use tiny_http::{Header, Response, Server};

use wasmos_artifact_cache::{ArtifactSource, Digest, FetchError};
use wasmos_artifact_cache_http::{HttpSource, HttpSourceOptions};

struct TestServer {
    port: u16,
    _handle: thread::JoinHandle<()>,
}

impl TestServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&tiny_http::Request) -> Response<std::io::Cursor<Vec<u8>>>
            + Send
            + Sync
            + 'static,
    {
        let server = Arc::new(Server::http("127.0.0.1:0").expect("bind test server"));
        let port = server
            .server_addr()
            .to_ip()
            .expect("ip addr")
            .port();
        let handler = Arc::new(handler);
        let server_thread = Arc::clone(&server);
        let handle = thread::spawn(move || {
            while let Ok(request) = server_thread.recv() {
                let response = handler(&request);
                let _ = request.respond(response);
            }
        });
        Self { port, _handle: handle }
    }

    fn origin(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

#[test]
fn fetch_verified_ok() {
    let content: &'static [u8] = b"the artifact bytes";
    let digest = Digest::blake3_of(content);
    let expected_path = format!("/blake3/{}", hex_encode(digest.bytes()));

    let server = TestServer::start(move |req| {
        assert_eq!(req.url(), expected_path);
        Response::from_data(content.to_vec())
            .with_header(
                Header::from_bytes(&b"Content-Type"[..], &b"application/wasm"[..]).unwrap(),
            )
    });

    let source = HttpSource::new(server.origin());
    let bytes = source.fetch(&digest).expect("fetch");
    assert_eq!(bytes, content);
}

#[test]
fn missing_maps_to_not_found() {
    let server = TestServer::start(|_req| {
        Response::from_string("nope")
            .with_status_code(404)
            .with_header(
                Header::from_bytes(&b"Content-Type"[..], &b"text/plain"[..]).unwrap(),
            )
    });

    let source = HttpSource::new(server.origin());
    let digest = Digest::blake3_of(b"anything");
    match source.fetch(&digest) {
        Err(FetchError::NotFound(_)) => {}
        other => panic!("expected NotFound, got {other:?}"),
    }
}

#[test]
fn digest_mismatch_maps_to_invalid_argument() {
    // Server hands back the *wrong* bytes for the requested digest.
    let server = TestServer::start(|_req| Response::from_data(b"WRONG BYTES".to_vec()));

    let source = HttpSource::new(server.origin());
    let digest = Digest::blake3_of(b"expected");
    match source.fetch(&digest) {
        Err(FetchError::InvalidArgument(_)) => {}
        other => panic!("expected InvalidArgument, got {other:?}"),
    }
}

#[test]
fn oversized_body_maps_to_resource_exhausted() {
    let big: Vec<u8> = vec![0u8; 128];
    let digest = Digest::blake3_of(&big);
    let big_for_server = big.clone();
    let server = TestServer::start(move |_req| {
        // Do NOT declare Content-Length so the cap-during-read
        // path fires rather than the pre-read check.
        Response::from_data(big_for_server.clone())
    });

    let source = HttpSource::with_options(
        server.origin(),
        &HttpSourceOptions {
            max_bytes: Some(64),
            timeout: Duration::from_secs(5),
        },
    );
    match source.fetch(&digest) {
        Err(FetchError::ResourceExhausted(_)) => {}
        other => panic!("expected ResourceExhausted, got {other:?}"),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        write!(&mut out, "{b:02x}").expect("string write is infallible");
    }
    out
}
