//! Smoke test — ADR-0025 §Rollout S6, definition-of-done.
//!
//! Spins up two zenoh peer-mode sessions in the same process, has
//! one dial the other by cap-string `zenoh://<keyexpr>`, and
//! asserts a byte roundtrip through the runtime-side
//! [`Connection`] trait.
//!
//! Marked `#[ignore]` by default: zenoh's default peer-mode
//! discovery uses UDP multicast + gossip, which the smoke test's
//! two same-process sessions may or may not resolve reliably
//! depending on the runner's network stack. Two peer sessions in
//! one process *usually* discover each other via loopback
//! multicast, but CI environments and container sandboxes
//! frequently block it — running this test under `--ignored`
//! keeps CI green while still leaving the assertion available for
//! local runs.
//!
//! ```text
//! cd crates/wasmos-transport-zenoh
//! cargo test --test roundtrip -- --ignored --nocapture
//! ```
//!
//! [`Connection`]: wasmos_runtime::host_network::Connection

use std::{sync::Arc, time::Duration};

use wasmos_runtime::host_network::TransportProvider;
use wasmos_transport_zenoh::{
    ZenohTransportProvider, C2S_SUFFIX, S2C_SUFFIX, ZENOH_URI_SCHEME_WITH_SLASHES,
};
use zenoh::key_expr::KeyExpr;

/// End-to-end: client dials server by `zenoh://<keyexpr>`, server
/// echoes one message, client asserts the roundtrip and tears down
/// cleanly.
///
/// Ignored by default — see the module-level doc for the multicast
/// discovery caveat.
///
/// # Protocol shape
///
/// The provider carves the base keyexpr into two directions:
/// dialer publishes on `<keyexpr>/c2s` and subscribes on
/// `<keyexpr>/s2c`. The server-side task mirrors the mapping
/// (subscribes on `<keyexpr>/c2s`, publishes on `<keyexpr>/s2c`)
/// to complete the byte-stream.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "spins up two zenoh peer sessions in-process; discovery leans on UDP multicast which is flaky under sandboxes / CI. Run via `cargo test --test roundtrip -- --ignored`"]
async fn dial_by_identity_roundtrips_bytes() {
    // Unique base keyexpr so parallel runs of this test do not
    // collide on a shared zenoh mesh.
    let base = format!(
        "wasmos-transport-zenoh/roundtrip/{}",
        uuid_ish::simple(),
    );
    let identity = format!("{ZENOH_URI_SCHEME_WITH_SLASHES}{base}");

    // Server session — subscribes on `<base>/c2s`, echoes samples
    // back on `<base>/s2c`.
    let server = Arc::new(
        zenoh::open(zenoh::Config::default())
            .await
            .expect("open server session"),
    );
    // Client session — the provider owns this; the provider dials
    // through it.
    let client = Arc::new(
        zenoh::open(zenoh::Config::default())
            .await
            .expect("open client session"),
    );

    let server_sub_key: KeyExpr<'static> = KeyExpr::try_from(format!("{base}/{C2S_SUFFIX}"))
        .expect("build server subscriber keyexpr");
    let server_pub_key: KeyExpr<'static> = KeyExpr::try_from(format!("{base}/{S2C_SUFFIX}"))
        .expect("build server publisher keyexpr");

    let server_sub = server
        .declare_subscriber(server_sub_key)
        .await
        .expect("declare server subscriber");

    let payload: Vec<u8> = b"ADR-0025 S6 lives".to_vec();
    let expected = payload.clone();

    let server_session = server.clone();
    let server_task = tokio::spawn(async move {
        // Read one sample from the dialer, echo it back on the
        // publisher keyexpr, then unwind.
        let sample = server_sub
            .recv_async()
            .await
            .expect("server subscriber recv");
        let bytes = sample.payload().to_bytes().to_vec();
        server_session
            .put(&server_pub_key, bytes)
            .await
            .expect("server put echo");
        // Keep the subscriber alive until after the client had a
        // chance to observe the echoed sample — dropping too early
        // races the flush.
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(server_sub);
    });

    // Provider dials through the client session.
    let provider = ZenohTransportProvider::new(client);
    let dial = provider
        .dial(&identity, "wasmos-transport-zenoh/roundtrip/0")
        .await
        .expect("provider declined the identity")
        .expect("provider dial failed");

    dial.send(&payload).await.expect("dial.send");

    let received = tokio::time::timeout(Duration::from_secs(15), dial.recv())
        .await
        .expect("recv timed out")
        .expect("dial.recv");

    assert_eq!(received, expected, "roundtrip payload mismatch");

    dial.close().await;

    tokio::time::timeout(Duration::from_secs(15), server_task)
        .await
        .expect("server task timed out")
        .expect("server task panicked");
}

/// Tiny in-file uniqueness helper so we don't need to pull `uuid`
/// as a dev-dep just for the smoke test's collision-avoidance
/// suffix. Combines the current nanosecond wall time and the
/// process id — good enough to keep parallel `cargo test` runs on
/// the same machine from colliding on the shared zenoh mesh.
mod uuid_ish {
    use std::{process, time::SystemTime};

    pub fn simple() -> String {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        format!("{}-{}", process::id(), nanos)
    }
}
