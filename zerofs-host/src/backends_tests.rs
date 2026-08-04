//! Tests for `ObjectStoreConfig::from_env` env parsing + backend labels.
//!
//! Because env is process-global, tests take a mutex so parallel test runs
//! don't stomp each other's env. The set of env vars we own is small.

use std::sync::Mutex;

use super::backends::ObjectStoreConfig;

// Process-wide lock for env-touching tests. `std::sync::Mutex` (not tokio's,
// because these tests are sync).
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// The env vars this test file touches. Cleared on scope entry so leftover
/// state from a previous test can't leak in.
const ENV_VARS: &[&str] = &[
    "ZEROFS_S3_BUCKET",
    "ZEROFS_S3_ENDPOINT",
    "ZEROFS_S3_REGION",
    "AWS_ACCESS_KEY_ID",
    "AWS_SECRET_ACCESS_KEY",
    "ZEROFS_SIM_LATENCY_MS",
];

fn with_clean_env<T>(body: impl FnOnce() -> T) -> T {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for v in ENV_VARS {
        // SAFETY: this test file serializes env access via ENV_LOCK, and no
        // other threads in the test binary touch these vars.
        unsafe {
            std::env::remove_var(v);
        }
    }
    body()
}

fn set(k: &str, v: &str) {
    // SAFETY: env access is serialized via ENV_LOCK held by with_clean_env.
    unsafe {
        std::env::set_var(k, v);
    }
}

#[test]
fn from_env_defaults_to_in_memory_when_no_bucket_set() {
    with_clean_env(|| {
        let cfg = ObjectStoreConfig::from_env();
        let (_store, label) = cfg.build().expect("build in-memory");
        assert_eq!(label, "in-memory");
    });
}

#[cfg(feature = "s3")]
#[test]
fn from_env_picks_s3_when_bucket_set() {
    with_clean_env(|| {
        set("ZEROFS_S3_BUCKET", "test-bucket");
        set("ZEROFS_S3_ENDPOINT", "http://localhost:9002");
        set("ZEROFS_S3_REGION", "us-east-1");
        set("AWS_ACCESS_KEY_ID", "minioadmin");
        set("AWS_SECRET_ACCESS_KEY", "minioadmin");
        let cfg = ObjectStoreConfig::from_env();
        match cfg {
            ObjectStoreConfig::S3 { ref bucket, .. } => {
                assert_eq!(bucket, "test-bucket");
            }
            _ => panic!("expected S3 config"),
        }
        // build() might fail on the actual S3 connect, but even the label
        // survives a failed build call (we're just reading the config).
        // The important assertion is that `from_env` picked S3.
    });
}

#[test]
fn throttle_wraps_and_labels_when_env_set() {
    with_clean_env(|| {
        set("ZEROFS_SIM_LATENCY_MS", "5");
        let cfg = ObjectStoreConfig::from_env();
        let (_store, label) = cfg.build().expect("build with throttle");
        assert!(
            label.contains("+throttle:5ms"),
            "label should mark throttle: got {label:?}"
        );
    });
}

#[test]
fn throttle_ignores_zero() {
    with_clean_env(|| {
        set("ZEROFS_SIM_LATENCY_MS", "0");
        let cfg = ObjectStoreConfig::from_env();
        let (_store, label) = cfg.build().expect("build with throttle=0");
        assert!(
            !label.contains("throttle"),
            "throttle=0 shouldn't wrap: got {label:?}"
        );
    });
}

#[test]
fn throttle_ignores_non_numeric() {
    with_clean_env(|| {
        set("ZEROFS_SIM_LATENCY_MS", "not-a-number");
        let cfg = ObjectStoreConfig::from_env();
        let (_store, label) = cfg.build().expect("build with bogus throttle");
        assert!(
            !label.contains("throttle"),
            "non-numeric throttle should be ignored: got {label:?}"
        );
    });
}
