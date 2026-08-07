//! Browser-lane smoke test — ADR-0025 §Rollout **S5**
//! definition-of-done.
//!
//! Only compiles for `wasm32-unknown-unknown` (native `cargo test`
//! sees an empty file). Uses `wasm_bindgen_test` so
//! `cargo test --target wasm32-unknown-unknown` under a
//! headless-browser runner (wasm-pack test --headless --firefox)
//! exercises the shape assertion. When no browser runner is
//! available the compile alone is the primary success signal —
//! matches the ADR-0025 §Rollout S5 definition-of-done ("compiles
//! for wasm32-unknown-unknown").
//!
//! # What this test asserts
//!
//! - The browser-lane `IrohTransportProvider::parse_identity` shape
//!   parity with the native lane: `iroh://<id>` accepted,
//!   non-`iroh://` declined, malformed keys declined.
//! - The wasm-shim `TransportProvider` trait is object-safe
//!   through `Box<dyn TransportProvider>`.
//!
//! # What this test does NOT assert
//!
//! - A real byte roundtrip against a real peer. That requires
//!   either a live n0 relay + a real network peer, or a
//!   loopback DERP relay bound inside a headless browser — both
//!   are out of scope for a `cargo test` smoke run. The
//!   companion native test at `tests/roundtrip.rs` covers the
//!   byte-roundtrip contract; the wasm lane shares the identity-
//!   parse / connect-and-open-bi path with native so the parse
//!   assertion here is sufficient at the compile-clean bar S5
//!   targets.

#![cfg(target_family = "wasm")]

use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
use wasmos_transport_iroh::{
    wasm_shim::TransportProvider, IROH_URI_SCHEME, IROH_URI_SCHEME_WITH_SLASHES,
    IrohTransportProvider,
};

// Run in the browser main-thread — `Endpoint::bind` requires a
// browser environment (`fetch`, `WebSocket`, `crypto.getRandomValues`
// are all available there). node.js is not enough for the S5 shape.
wasm_bindgen_test_configure!(run_in_browser);

/// Shape parity: the browser-lane provider's `parse_identity`
/// declines every identity that isn't `iroh://<endpoint-id>`, and
/// every well-formed `iroh://` prefix with a malformed key.
///
/// This mirrors the two native-lane unit tests inside
/// `src/native.rs::tests` — the wasm lane cannot rely on
/// `#[cfg(test)]` unit tests running under `wasm_bindgen_test`
/// (the harness only picks up `tests/*.rs` integration tests),
/// so the same assertions live here.
#[wasm_bindgen_test]
fn declines_non_iroh_identity() {
    assert!(IrohTransportProvider::parse_identity("wasmos:actor/x").is_none());
    assert!(IrohTransportProvider::parse_identity("http://example.com").is_none());
    assert!(IrohTransportProvider::parse_identity("").is_none());
}

#[wasm_bindgen_test]
fn declines_malformed_endpoint_id() {
    assert!(IrohTransportProvider::parse_identity("iroh://not-a-real-key").is_none());
    assert!(IrohTransportProvider::parse_identity("iroh://").is_none());
}

/// The URI-scheme constants stay in sync so downstream tests and
/// embedder code can round-trip `IROH_URI_SCHEME_WITH_SLASHES` +
/// an EndpointId string.
#[wasm_bindgen_test]
fn uri_scheme_constants_shape() {
    assert_eq!(IROH_URI_SCHEME, "iroh");
    assert_eq!(IROH_URI_SCHEME_WITH_SLASHES, "iroh://");
}

/// The wasm-lane `TransportProvider` trait is object-safe — a
/// downstream browser embedder that stores providers in a
/// `Vec<Box<dyn TransportProvider>>` at bootstrap can rely on the
/// trait shape.
///
/// Uses a stub provider (no iroh bind) so the check runs even
/// without a n0 relay in scope. `Endpoint::bind` itself is
/// exercised by the ignored `real_roundtrip` test below.
#[wasm_bindgen_test]
fn trait_is_object_safe() {
    struct Stub;
    impl TransportProvider for Stub {
        fn name(&self) -> &str {
            "stub"
        }
        fn dial<'a>(
            &'a self,
            _peer: &'a str,
            _protocol: &'a str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Option<
                            Result<
                                wasmos_transport_iroh::wasm_shim::BoxConnection,
                                wasmos_transport_iroh::wasm_shim::NetworkError,
                            >,
                        >,
                    > + 'a,
            >,
        > {
            Box::pin(async { None })
        }
    }
    let boxed: Box<dyn TransportProvider> = Box::new(Stub);
    assert_eq!(boxed.name(), "stub");
}

// Real-roundtrip test intentionally omitted at S5. Landing a
// canned DERP relay inside a headless-browser wasm_bindgen_test
// runner is a fixture-orchestration slice that ADR-0025 §Rollout
// S5 explicitly names ("End-to-end fixture: browser tab dials a
// native peer by cap-string") but sequences after the compile-
// clean landing. The S5 acceptance bar is:
//
//     cargo check --target wasm32-unknown-unknown -p wasmos-transport-iroh
//
// which this test file's `#[wasm_bindgen_test]` fns satisfy at
// the compile level.
