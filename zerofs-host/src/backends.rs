//! Object-store backend selection. `ObjectStoreConfig::from_env()` reads the
//! same `ZEROFS_S3_*` / `AWS_*` vars the three binaries previously parsed
//! by hand; `build()` returns the `Arc<dyn ObjectStore>` plus a short label
//! for logging.
//!
//! `ZEROFS_SIM_LATENCY_MS=<N>` wraps whatever backend is chosen in
//! `object_store::throttle::ThrottledStore`, adding a `tokio::time::sleep` of
//! N ms before each get/put/list/etc. Useful for exercising the batch surface
//! without an S3-compatible server -- under this shim, `join_all` sub-futures
//! genuinely interleave (the sleep is a real await point), so the observer's
//! `max-in-flight` climbs to the batch size just like it would on S3.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use object_store::throttle::{ThrottleConfig, ThrottledStore};
use object_store::ObjectStore;

/// Selects the native object store the wasm guest sees over the object-store
/// WIT import.
pub enum ObjectStoreConfig {
    InMemory,
    #[cfg(feature = "s3")]
    S3 {
        bucket: String,
        endpoint: Option<String>,
        region: Option<String>,
        access_key_id: Option<String>,
        secret_access_key: Option<String>,
    },
}

impl ObjectStoreConfig {
    /// Read the config the way the current binaries do: if `ZEROFS_S3_BUCKET`
    /// is set, run against S3 (endpoint/region/credentials also via env);
    /// otherwise use `object_store::memory::InMemory`.
    pub fn from_env() -> Self {
        #[cfg(feature = "s3")]
        if let Ok(bucket) = std::env::var("ZEROFS_S3_BUCKET") {
            return ObjectStoreConfig::S3 {
                bucket,
                endpoint: std::env::var("ZEROFS_S3_ENDPOINT").ok(),
                region: std::env::var("ZEROFS_S3_REGION").ok(),
                access_key_id: std::env::var("AWS_ACCESS_KEY_ID").ok(),
                secret_access_key: std::env::var("AWS_SECRET_ACCESS_KEY").ok(),
            };
        }
        ObjectStoreConfig::InMemory
    }

    /// Build the store; returns the store plus a short human-readable label
    /// for the caller to log (e.g. `"in-memory"`, `"S3 bucket \"zerofs\""`).
    /// If `ZEROFS_SIM_LATENCY_MS` is set to a non-zero integer, the store is
    /// wrapped in `ThrottledStore` with that per-op sleep -- the label gets a
    /// `+throttle:Nms` suffix so runs are unambiguous.
    pub fn build(&self) -> Result<(Arc<dyn ObjectStore>, String)> {
        let (base, label): (Arc<dyn ObjectStore>, String) = match self {
            ObjectStoreConfig::InMemory => (
                Arc::new(object_store::memory::InMemory::new()),
                "in-memory".to_string(),
            ),
            #[cfg(feature = "s3")]
            ObjectStoreConfig::S3 {
                bucket,
                endpoint,
                region,
                access_key_id,
                secret_access_key,
            } => {
                let mut b = object_store::aws::AmazonS3Builder::new()
                    .with_bucket_name(bucket)
                    .with_virtual_hosted_style_request(false);
                if let Some(ep) = endpoint {
                    b = b.with_endpoint(ep.clone()).with_allow_http(true);
                }
                if let Some(r) = region {
                    b = b.with_region(r.clone());
                }
                if let Some(k) = access_key_id {
                    b = b.with_access_key_id(k.clone());
                }
                if let Some(s) = secret_access_key {
                    b = b.with_secret_access_key(s.clone());
                }
                (Arc::new(b.build()?), format!("S3 bucket {:?}", bucket))
            }
        };

        if let Ok(ms) = std::env::var("ZEROFS_SIM_LATENCY_MS") {
            if let Ok(n) = ms.parse::<u64>() {
                if n > 0 {
                    let cfg = ThrottleConfig {
                        wait_get_per_call: Duration::from_millis(n),
                        wait_put_per_call: Duration::from_millis(n),
                        wait_delete_per_call: Duration::from_millis(n),
                        wait_list_per_call: Duration::from_millis(n),
                        wait_list_with_delimiter_per_call: Duration::from_millis(n),
                        // per-byte / per-entry: 0 -- one flat cost per op mirrors
                        // the tail-latency shape that matters here (RTT, not
                        // bandwidth), which is what the batch surface targets.
                        ..Default::default()
                    };
                    let throttled: Arc<dyn ObjectStore> =
                        Arc::new(ThrottledStore::new(base, cfg));
                    return Ok((throttled, format!("{label} +throttle:{n}ms")));
                }
            }
        }
        Ok((base, label))
    }
}
