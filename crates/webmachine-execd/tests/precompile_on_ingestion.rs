//! Phase 4 precompile-on-ingestion integration tests.
//!
//! When `put_verified` stamps new artifact bytes into the
//! content-addressed store AND an `Arc<ComponentCache>` has been
//! wired in, a background task should precompile the .cwasm sidecar
//! so that the first embedded cell to touch that digest takes the
//! ~1-2 ms deserialize path instead of the ~10 ms compile path.
//!
//! These are behavior tests — they assert filesystem-observable
//! state (a `.cwasm` file appears under `{data_dir}/cwasm/`) and
//! that `get_or_compile_component` returns a live component.  They
//! use `include_bytes!` on the same webauthn-hello-broker fixture
//! `backend_parity.rs` uses.

use std::sync::Arc;
use std::time::Duration;

use tempfile::TempDir;

use webmachine_execd::cache::ArtifactCache;
use webmachine_runtime::{ComponentCache, Runtime, default_engine_fingerprint};

const HELLO_BROKER_WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));

fn digest_of(bytes: &[u8]) -> String {
    format!("blake3:{}", blake3::hash(bytes).to_hex())
}

/// After `put_verified` returns, the precompile-on-ingest fan-out
/// should land a `.cwasm` sidecar under `{data_dir}/cwasm/` within a
/// bounded window.
#[tokio::test]
async fn put_verified_writes_cwasm_sidecar_when_component_cache_wired() {
    let data_dir = TempDir::new().expect("tempdir");
    let cache_root = data_dir.path().join("cache");
    let cwasm_dir = data_dir.path().join("cwasm");
    std::fs::create_dir_all(&cache_root).expect("mkdir cache");

    let runtime = Runtime::new().expect("runtime");
    let cc = ComponentCache::new(
        runtime.engine().clone(),
        default_engine_fingerprint(),
        Some(cwasm_dir.clone()),
    );

    let cache = ArtifactCache::new(cache_root).with_component_cache(cc.clone());
    let digest = digest_of(HELLO_BROKER_WASM);

    cache
        .put_verified(&digest, HELLO_BROKER_WASM)
        .expect("put_verified");

    // Wait up to 30s for the sidecar to appear.  On a warm target
    // dir this is <1s; the generous window accounts for CI runners
    // that spent most of their budget building the outer crate.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut found = None;
    while std::time::Instant::now() < deadline {
        if let Ok(dir) = std::fs::read_dir(&cwasm_dir) {
            for entry in dir.flatten() {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                if s.ends_with(".cwasm") {
                    found = Some(entry.path());
                    break;
                }
            }
        }
        if found.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let path = found.expect("precompile-on-ingest did not write a .cwasm sidecar");
    let sz = std::fs::metadata(&path).expect("sidecar metadata").len();
    assert!(sz > 0, "sidecar {} was empty", path.display());
}

/// Round-trip through the ArtifactCache-wired ComponentCache.  After
/// `put_verified`, `get_or_compile_component` should hand us a
/// `CachedComponent` whose key matches the ingested digest.
#[tokio::test]
async fn get_or_compile_component_round_trips_ingested_artifact() {
    let data_dir = TempDir::new().expect("tempdir");
    let cache_root = data_dir.path().join("cache");
    let cwasm_dir = data_dir.path().join("cwasm");
    std::fs::create_dir_all(&cache_root).expect("mkdir cache");

    let runtime = Runtime::new().expect("runtime");
    let cc = ComponentCache::new(
        runtime.engine().clone(),
        default_engine_fingerprint(),
        Some(cwasm_dir),
    );
    let cache = ArtifactCache::new(cache_root).with_component_cache(cc);
    let digest = digest_of(HELLO_BROKER_WASM);
    cache.put_verified(&digest, HELLO_BROKER_WASM).expect("put");

    // First call — populates the ComponentCache in-memory tier
    // (either from a lucky sidecar-hit or a fresh compile).  Either
    // way it must succeed and produce a CachedComponent whose key
    // carries our digest.
    let first = cache
        .get_or_compile_component(&digest)
        .await
        .expect("get_or_compile");
    assert_eq!(first.key.wasm_digest, digest);

    // Second call — must return the SAME Arc (in-memory
    // singleflight).
    let second = cache
        .get_or_compile_component(&digest)
        .await
        .expect("get_or_compile second");
    assert!(
        Arc::ptr_eq(&first, &second),
        "second get must observe the same singleflighted Arc"
    );
}
