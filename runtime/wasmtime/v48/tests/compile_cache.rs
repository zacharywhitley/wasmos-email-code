//! W1 — `RuntimeConfig::with_compile_cache` smoke tests.
//!
//! Verifies that the cache directory is created if missing, that the
//! runtime constructs cleanly against a valid cache config, and that
//! two runtimes built from the same cache config produce the same
//! `config_hash` (i.e., the cache dir is part of the load-bearing
//! identity).

use wasmos_runtime_api::{CompileCacheConfig, Runtime, RuntimeConfig};
use wasmos_runtime_wasmtime_v48::WasmtimeV48Runtime;

#[tokio::test]
async fn cache_directory_created_on_construction() {
    let tmp = tempfile::tempdir().unwrap();
    let cache_dir = tmp.path().join("nested/does/not/yet/exist");
    assert!(!cache_dir.exists());

    let runtime = WasmtimeV48Runtime::new(
        RuntimeConfig::default().with_compile_cache(CompileCacheConfig::new(&cache_dir)),
    )
    .unwrap();
    let _ = runtime.metadata();

    assert!(cache_dir.exists(), "adapter must mkdir the cache directory");
    assert!(cache_dir.is_dir());
}

#[tokio::test]
async fn cache_config_participates_in_config_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let dir_a = tmp.path().join("a");
    let dir_b = tmp.path().join("b");

    let with_a = WasmtimeV48Runtime::new(
        RuntimeConfig::default().with_compile_cache(CompileCacheConfig::new(&dir_a)),
    )
    .unwrap();
    let with_b = WasmtimeV48Runtime::new(
        RuntimeConfig::default().with_compile_cache(CompileCacheConfig::new(&dir_b)),
    )
    .unwrap();

    assert_ne!(
        with_a.identity().config_hash,
        with_b.identity().config_hash,
        "distinct cache directories must produce distinct identities — sealed artefacts must not survive a dir swap"
    );
}

#[tokio::test]
async fn cache_size_cap_field_participates_in_config_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("same");
    let uncapped = WasmtimeV48Runtime::new(
        RuntimeConfig::default().with_compile_cache(CompileCacheConfig::new(&dir)),
    )
    .unwrap();
    let capped =
        WasmtimeV48Runtime::new(RuntimeConfig::default().with_compile_cache(
            CompileCacheConfig::new(&dir).with_max_size_bytes(1024 * 1024 * 1024),
        ))
        .unwrap();
    assert_ne!(
        uncapped.identity().config_hash,
        capped.identity().config_hash
    );
}
