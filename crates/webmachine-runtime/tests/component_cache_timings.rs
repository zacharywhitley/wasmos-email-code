//! Phase 4 timing measurements — cold / warm-in-memory / warm-sidecar.
//!
//! Run with:
//!
//! ```text
//! cargo test -p webmachine-runtime --features test-probe \
//!     --test component_cache_timings -- --nocapture
//! ```
//!
//! Purpose: the phase4-component-cache-design.json predicts
//!
//!   * cold (`Component::from_binary`) ~10 ms
//!   * warm-in-memory (Arc reuse)      ~sub-µs
//!   * warm-sidecar (`deserialize_file`) ~1-2 ms
//!
//! This test uses the real hello-broker guest wasm (a ~5 MiB
//! wasi:cli/command component — the same one every runtime
//! integration test uses) so the measurements aren't dominated by
//! the toy 8-byte tiny-component.  Not an assertion — it's a
//! print-only observation the sign-off report reads back.
//!
//! The measurements are noisy on shared CI hardware; treat the
//! numbers as ballpark and re-measure on the production target if
//! the ratio matters for SLO gating.

use std::sync::Arc;
use std::time::Instant;

use webmachine_runtime::{ComponentCache, default_engine_fingerprint};

const HELLO_BROKER_WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));

fn build_engine() -> wasmtime::Engine {
    // Use the same Config recipe crate::engine::build_engine sets up —
    // opting into component-model, cranelift Speed, etc.  We rebuild
    // it here inline because engine::build_engine is pub(crate).
    let mut config = wasmtime::Config::new();
    config
        .wasm_component_model(true)
        .cranelift_opt_level(wasmtime::OptLevel::Speed)
        .consume_fuel(false)
        .epoch_interruption(true)
        .memory_reservation(64 * 1024 * 1024)
        .memory_guard_size(2 * 1024 * 1024);
    wasmtime::Engine::new(&config).expect("build engine")
}

#[tokio::test]
async fn component_cache_timings() {
    let engine = build_engine();
    let tmp = tempfile::tempdir().expect("tempdir");
    let cache = ComponentCache::new(
        engine,
        default_engine_fingerprint(),
        Some(tmp.path().to_path_buf()),
    );
    let wasm = Arc::new(HELLO_BROKER_WASM.to_vec());
    let digest = format!("blake3:{}", blake3::hash(&wasm).to_hex());

    println!("\n=== Phase 4 ComponentCache timings ===");
    println!("wasm size: {} bytes", wasm.len());

    // (1) COLD — from_binary + serialize sidecar.
    let t0 = Instant::now();
    let first = cache
        .get_or_compile(&digest, wasm.clone())
        .await
        .expect("cold");
    let cold_us = t0.elapsed().as_micros();
    println!("cold                (Component::from_binary + arc wrap): {} µs", cold_us);

    // (2) WARM-IN-MEMORY — same key, second call.
    let t1 = Instant::now();
    let second = cache
        .get_or_compile(&digest, wasm.clone())
        .await
        .expect("warm-mem");
    let warm_mem_us = t1.elapsed().as_micros();
    assert!(Arc::ptr_eq(&first, &second), "in-memory tier must singleflight");
    println!("warm-in-memory      (Arc reuse):                        {} µs", warm_mem_us);

    // Give the sidecar write time to land (best-effort background
    // spawn).  We poll for the file to exist.
    let key = webmachine_runtime::CacheKey::new(&digest, cache.fingerprint());
    let sidecar = cache.sidecar_path_for(&key).expect("path");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !sidecar.exists() {
        if std::time::Instant::now() > deadline {
            panic!("sidecar {} not written within 30s", sidecar.display());
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let sidecar_size = std::fs::metadata(&sidecar).expect("meta").len();
    println!("sidecar written:                                        {} ({} bytes)", sidecar.display(), sidecar_size);

    // (3) WARM-SIDECAR — evict in-memory, second call goes through
    // `unsafe { Component::deserialize_file }`.
    cache.__evict(&key);
    let t2 = Instant::now();
    let _third = cache
        .get_or_compile(&digest, wasm.clone())
        .await
        .expect("warm-sidecar");
    let warm_sidecar_us = t2.elapsed().as_micros();
    println!("warm-sidecar        (Component::deserialize_file):      {} µs", warm_sidecar_us);
    println!("===");
}
