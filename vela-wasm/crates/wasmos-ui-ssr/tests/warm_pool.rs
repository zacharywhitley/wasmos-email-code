//! `RetainPolicy::HoldWarm` warm-pool: proves cold-miss + warm-hit
//! paths against the counter test-component.
//!
//! Precondition (matches `crates/wasmos-ui-runtime/tests/wire.rs`):
//! `just build-counter` has produced
//! `target/wasm32-unknown-unknown/release/counter.component.wasm`.
//! The test skips itself if the file is missing so `cargo test
//! --workspace` on a fresh checkout still succeeds.

use std::path::PathBuf;

use wasmos_ui_ssr::{
    MountRequest, RetainPolicy, SsrRuntime,
};

fn counter_component_path() -> PathBuf {
    let manifest_dir = env!("CARGO_MANIFEST_DIR");
    PathBuf::from(manifest_dir)
        .join("..")
        .join("..")
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("release")
        .join("counter.component.wasm")
}

fn mount_request_with_instance(
    path: &std::path::Path,
    instance: &str,
) -> MountRequest {
    MountRequest {
        component: path.to_string_lossy().into_owned(),
        projection: "counter".to_string(),
        parameters: Vec::new(),
        continuation: None,
        instance_name: Some(instance.to_string()),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn cold_miss_then_warm_hit_reuses_actor() {
    let path = counter_component_path();
    if !path.exists() {
        println!(
            "skipping warm-pool test: {} not built (run `just build-counter`)",
            path.display(),
        );
        return;
    }
    let runtime = SsrRuntime::builder()
        .with_retain(RetainPolicy::HoldWarm)
        .build()
        .expect("build runtime");

    assert_eq!(runtime.warm_pool_counters(), (0, 0));
    assert_eq!(runtime.warm_pool_len(), 0);

    // ---- First render: cold-miss, actor spawned, entry parked.
    let first = runtime
        .render(mount_request_with_instance(&path, "warm-1"))
        .await
        .expect("first render");
    assert_eq!(
        runtime.warm_pool_counters(),
        (0, 1),
        "first render should record one miss",
    );
    assert_eq!(runtime.warm_pool_len(), 1);

    // ---- Second render, same key: warm-hit.
    let second = runtime
        .render(mount_request_with_instance(&path, "warm-1"))
        .await
        .expect("second render");
    let (hits, misses) = runtime.warm_pool_counters();
    assert_eq!(hits, 1, "second render should record one hit");
    assert_eq!(misses, 1, "misses should not have advanced");
    assert_eq!(runtime.warm_pool_len(), 1);

    // ---- Warm-hit MUST yield the same view-id (same underlying
    // capsule-side instance the counter guest keyed by name).
    assert_eq!(
        first.descriptor.view.id,
        second.descriptor.view.id,
        "warm-hit should return the same view-id as the cold render",
    );
    assert_eq!(
        first.descriptor.instance_name,
        second.descriptor.instance_name,
    );

    // Different instance-name → different pool key → another miss.
    let third = runtime
        .render(mount_request_with_instance(&path, "warm-2"))
        .await
        .expect("third render");
    let (hits, misses) = runtime.warm_pool_counters();
    assert_eq!(hits, 1);
    assert_eq!(misses, 2, "third render (different key) should miss");
    assert_eq!(runtime.warm_pool_len(), 2);
    assert_ne!(
        first.descriptor.instance_name,
        third.descriptor.instance_name,
        "different instance-name should surface as a different descriptor",
    );

    // Shutdown clears the pool (each pooled actor detaches and exits).
    runtime.shutdown().await.expect("shutdown");
    assert_eq!(runtime.warm_pool_len(), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn retain_none_never_populates_pool() {
    let path = counter_component_path();
    if !path.exists() {
        println!(
            "skipping warm-pool test: {} not built (run `just build-counter`)",
            path.display(),
        );
        return;
    }
    // Default retain policy is None; explicit here for clarity.
    let runtime = SsrRuntime::builder()
        .with_retain(RetainPolicy::None)
        .build()
        .expect("build runtime");

    let _ = runtime
        .render(mount_request_with_instance(&path, "cold-1"))
        .await
        .expect("first render");
    let _ = runtime
        .render(mount_request_with_instance(&path, "cold-1"))
        .await
        .expect("second render");

    // Both renders take the cold path — pool was never consulted, so
    // hits and misses stay at 0.
    assert_eq!(
        runtime.warm_pool_counters(),
        (0, 0),
        "RetainPolicy::None should skip the warm-pool entirely",
    );
    assert_eq!(runtime.warm_pool_len(), 0);
}
