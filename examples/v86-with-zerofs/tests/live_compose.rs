//! Live integration test: read two fixture wasm components from
//! disk, drive them through the full compose → instantiate
//! pipeline, assert the guest ran cleanly.
//!
//! # Fixtures
//!
//! Not checked into the repo (multi-hundred-MB build). Provide
//! either via env or via checked-out sibling repos:
//!
//! - `WASMOS_ZEROFS_GUEST_WASM` — absolute path to the built
//!   `zerofs-wasm/guest/target/wasm32-wasip2/release/guest.wasm`
//!   (aka the zerofs-component that exports wasi:filesystem).
//! - `WASMOS_FS_CONSUMER_WASM` — absolute path to any wasip2
//!   command component that imports `wasi:filesystem`
//!   (`zerofs-wasm` ships `fshost-consumer` for exactly this).
//!
//! Build recipe (assuming `~/git/zerofs-wasm` is checked out):
//!
//! ```sh
//! cd ~/git/zerofs-wasm
//! cargo component build -p guest -p fshost-consumer \
//!     --release --target wasm32-wasip2
//! ```
//!
//! Then run:
//!
//! ```sh
//! WASMOS_ZEROFS_GUEST_WASM=~/git/zerofs-wasm/target/wasm32-wasip2/release/guest.wasm \
//! WASMOS_FS_CONSUMER_WASM=~/git/zerofs-wasm/target/wasm32-wasip2/release/fshost_consumer.wasm \
//!     cargo test -p v86-with-zerofs --features live --test live_compose
//! ```
//!
//! Skips itself when either env var is unset or the pointed-at
//! path doesn't exist — day-to-day workspace builds don't need
//! the fixtures.

#![cfg(feature = "live")]

use std::path::PathBuf;

use v86_with_zerofs::{compose_zerofs_with_consumer, run_composed_component};

fn fixture(env_var: &str) -> Option<PathBuf> {
    let raw = std::env::var(env_var).ok()?;
    let path = PathBuf::from(raw);
    if !path.exists() {
        eprintln!(
            "note: skipping — {env_var}={} does not exist",
            path.display()
        );
        return None;
    }
    Some(path)
}

/// End-to-end: compose zerofs-guest + fs-consumer, register a
/// fresh MemoryObjectStore, drive the composition, assert the
/// guest ran cleanly and the store observed the writes.
#[tokio::test]
async fn zerofs_composition_round_trips_through_v48() {
    let Some(zerofs) = fixture("WASMOS_ZEROFS_GUEST_WASM") else {
        return;
    };
    let Some(consumer) = fixture("WASMOS_FS_CONSUMER_WASM") else {
        return;
    };

    let zerofs_bytes = std::fs::read(&zerofs).expect("read zerofs guest");
    let consumer_bytes = std::fs::read(&consumer).expect("read fs consumer");

    let composed = compose_zerofs_with_consumer(&zerofs_bytes, &consumer_bytes).expect("compose");
    assert!(!composed.is_empty(), "composed wasm should be non-empty");

    let (exit, store) = run_composed_component(composed)
        .await
        .expect("run composed component");

    assert_eq!(
        exit,
        0,
        "guest should exit cleanly; store now has {} rows",
        store.len()
    );
    // fshost-consumer's default flow writes at least one object.
    assert!(
        !store.is_empty(),
        "store should have observed at least one write from the guest"
    );
}
