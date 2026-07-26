//! ADR-0009 Phase-3 follow-up — real-S3 (MinIO) smoke test for the
//! `provision_zerofs` path.
//!
//! The sibling `tests/e2e_zerofs.rs::e2e_stdfs_over_zerofs_in_memory`
//! proves the composed guest round-trips against
//! `object_store::memory::InMemory`. That test exercises the
//! object-store *shim* end-to-end but **not** the `aws` code path in
//! `object_store::aws::AmazonS3Builder` — bucket URL parsing, region
//! handling, endpoint override, path-style addressing, `allow_http`,
//! ETag / precondition semantics on a real HTTP wire.
//!
//! This test closes that coverage gap by pointing the same shim at an
//! S3-compatible endpoint (MinIO in the local recipe, but any
//! S3-compatible endpoint — real AWS S3, Cloudflare R2, Backblaze B2 —
//! works with the right env vars). See `docs/zerofs-testing.md` for
//! the recipe.
//!
//! ## Skip policy
//!
//! The test skips (with a helpful eprintln, not a failure) unless
//! **all four** required env vars are set:
//!
//!   * `WASMOS_ZEROFS_S3_ENDPOINT`   — e.g. `http://localhost:9000`
//!   * `WASMOS_ZEROFS_S3_ACCESS_KEY` — e.g. `minioadmin`
//!   * `WASMOS_ZEROFS_S3_SECRET_KEY` — e.g. `minioadmin`
//!   * `WASMOS_ZEROFS_S3_BUCKET`     — e.g. `wasmos-zerofs-smoke`
//!
//! Optional:
//!
//!   * `WASMOS_ZEROFS_S3_REGION`     — default `us-east-1` (MinIO
//!     accepts any region; real AWS requires the bucket's actual one).
//!
//! Skipping is deliberate: this test is opt-in so that stock
//! `cargo test` on a laptop without Docker / MinIO stays green. CI
//! wires the env vars up around a service container. See
//! `scripts/minio-up.sh` for a one-command local MinIO.
//!
//! ## What the test verifies
//!
//!   1. `ZerofsBackingConfig` + `make_object_store` succeed against the
//!      configured endpoint (proves the `aws` builder wiring works).
//!   2. The bucket is empty at the start (test wipes it — see
//!      `wipe_bucket`), so any observed objects at the end are from
//!      this run.
//!   3. The composed stdfs-consumer guest completes `wasi:cli/run`
//!      without a trap or a returned `Err`. The guest itself does a
//!      `write → read_to_string → assert_eq` internally.
//!   4. After the guest returns, an **independent** `list()` against
//!      the same bucket sees ≥1 object with total bytes > 0 (proves
//!      the fsync'd manifest / WAL / segments made the S3 round-trip).

use std::path::PathBuf;

use futures::StreamExt;
use object_store::ObjectStore;
use wasmtime::component::HasSelf;
use wasmtime_wasi::p2::bindings::Command;

use wasmos_runtime::zerofs::{
    add_object_store_to_linker, make_object_store, provision_zerofs, ProvisionedZerofs,
    ZerofsBackingConfig, ZerofsHostState,
};

// ---------------------------------------------------------------------------
// Env-var-driven config. All four are required; region defaults to
// us-east-1 (MinIO is region-agnostic; real AWS overrides via env).
// ---------------------------------------------------------------------------

const ENV_ENDPOINT: &str = "WASMOS_ZEROFS_S3_ENDPOINT";
const ENV_ACCESS_KEY: &str = "WASMOS_ZEROFS_S3_ACCESS_KEY";
const ENV_SECRET_KEY: &str = "WASMOS_ZEROFS_S3_SECRET_KEY";
const ENV_BUCKET: &str = "WASMOS_ZEROFS_S3_BUCKET";
const ENV_REGION: &str = "WASMOS_ZEROFS_S3_REGION";

struct MinioEnv {
    endpoint: String,
    access_key: String,
    secret_key: String,
    bucket: String,
    region: String,
}

/// Return the env-driven config, or `None` if any required var is
/// unset. On `None`, the caller prints a skip message and returns
/// success — mirrors the pattern already used in
/// `tests/e2e_sandwich_websocket.rs::skip_if_missing`.
fn load_minio_env() -> Option<MinioEnv> {
    let endpoint = std::env::var(ENV_ENDPOINT).ok()?;
    let access_key = std::env::var(ENV_ACCESS_KEY).ok()?;
    let secret_key = std::env::var(ENV_SECRET_KEY).ok()?;
    let bucket = std::env::var(ENV_BUCKET).ok()?;
    let region = std::env::var(ENV_REGION).unwrap_or_else(|_| "us-east-1".to_string());
    Some(MinioEnv {
        endpoint,
        access_key,
        secret_key,
        bucket,
        region,
    })
}

fn print_skip_reason() {
    eprintln!(
        "SKIP: e2e_zerofs_minio — set all of {ENV_ENDPOINT}, {ENV_ACCESS_KEY}, \
         {ENV_SECRET_KEY}, {ENV_BUCKET} (and optionally {ENV_REGION}) \
         to run against a real S3-compatible endpoint. See \
         docs/zerofs-testing.md for the MinIO recipe."
    );
}

fn composed_fixture_path() -> PathBuf {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push("tests/e2e-fixtures/composed_stdfs_over_zerofs.wasm");
    p
}

/// Backing built from the env — used both by the object-store shim
/// (via `make_object_store` inside `provision_zerofs`) and by the
/// test's own `wipe_bucket` / independent `list` calls.
fn backing_config(env: &MinioEnv) -> ZerofsBackingConfig {
    // The bucket URL is deliberately the bare bucket name; the shim
    // (`make_object_store`) strips an optional `s3://` prefix, then
    // hands the bare name to `AmazonS3Builder::with_bucket_name`.
    ZerofsBackingConfig::s3(&env.bucket, &env.access_key, &env.secret_key)
        .with_endpoint(&env.endpoint)
        .with_region(&env.region)
}

/// Independently list + delete every object under the bucket so the
/// test starts from a clean slate. slatedb's on-disk shape (manifest
/// + WAL + segments) is deterministic-*from-empty*; stale objects
/// from a prior run would either be ignored (best case) or trip
/// manifest-version mismatches. Wiping is the simplest way to get
/// determinism without inventing a bucket-per-run pattern.
async fn wipe_bucket(store: &std::sync::Arc<dyn ObjectStore>) -> anyhow::Result<usize> {
    let mut stream = store.list(None);
    let mut paths = Vec::new();
    while let Some(m) = stream.next().await {
        paths.push(m?.location);
    }
    let n = paths.len();
    if n == 0 {
        return Ok(0);
    }
    // Use `delete_stream` — the object-safe bulk-delete path (matches
    // what the shim's `delete` impl uses). Errors on individual
    // deletes are surfaced; NotFound is tolerated because a concurrent
    // delete would race here (there shouldn't be any, but robust).
    let path_stream =
        futures::stream::iter(paths.into_iter().map(Ok::<_, object_store::Error>)).boxed();
    let mut del = store.delete_stream(path_stream);
    while let Some(r) = del.next().await {
        match r {
            Ok(_) => {}
            Err(object_store::Error::NotFound { .. }) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(n)
}

/// Round-trip test — the composed stdfs-consumer guest's writes must
/// land as real objects in the configured S3-compatible bucket.
#[tokio::test(flavor = "multi_thread")]
async fn e2e_stdfs_over_zerofs_minio() {
    let Some(env) = load_minio_env() else {
        print_skip_reason();
        return;
    };

    let fixture = composed_fixture_path();
    if !fixture.exists() {
        panic!(
            "missing composed fixture at {}. See tests/e2e_zerofs.rs \
             file docstring for the rebuild recipe.",
            fixture.display()
        );
    }

    let cfg = backing_config(&env);

    // Pre-flight: build the store standalone and wipe the bucket. If
    // this fails (bad creds, wrong endpoint, missing bucket), fail
    // loudly rather than dragging the guest into a confusing error.
    let preflight_store = make_object_store(&cfg).expect(
        "make_object_store against configured MinIO endpoint — check \
         WASMOS_ZEROFS_S3_* env vars and that the bucket exists",
    );
    let wiped = wipe_bucket(&preflight_store).await.expect(
        "wipe bucket before test — check that the bucket exists and \
         credentials permit list + delete",
    );
    eprintln!(
        "e2e_stdfs_over_zerofs_minio: wiped {wiped} pre-existing objects from \
         bucket {} at {}",
        env.bucket, env.endpoint
    );

    // Provision the composed component + a fresh backing built from
    // the same config. Note: we deliberately do NOT reuse
    // `preflight_store` — `provision_zerofs` owns its own
    // `Arc<dyn ObjectStore>` so the code path exercised in this test
    // is the one production callers use.
    let provisioned: ProvisionedZerofs =
        provision_zerofs(&fixture, &cfg).expect("provision zerofs with S3 backing");
    let backing = provisioned.store.clone();

    let engine = provisioned.engine.clone();
    let component = provisioned.component.clone();
    let mut linker: wasmtime::component::Linker<ZerofsHostState> =
        wasmtime::component::Linker::new(&engine);
    wasmtime_wasi::p2::add_to_linker_async(&mut linker)
        .expect("wasi:p2 linker registration");
    add_object_store_to_linker(&mut linker).expect("object-store linker registration");

    let wasi = wasmtime_wasi::WasiCtxBuilder::new()
        .inherit_stdout()
        .inherit_stderr()
        .args(&["stdfs-consumer"])
        .build();
    let state = ZerofsHostState::new(wasi, backing.clone());
    let mut store = wasmtime::Store::new(&engine, state);

    let command = Command::instantiate_async(&mut store, &component, &linker)
        .await
        .expect("instantiate composed stdfs-over-zerofs component");
    let run = command
        .wasi_cli_run()
        .call_run(&mut store)
        .await
        .expect("call wasi:cli/run");
    run.expect("guest wasi:cli/run returned Err");

    // Independent verification: enumerate the bucket via a fresh
    // handle and count objects + bytes. Same shape as the in-memory
    // test (n > 0, bytes > 0) — proves fsync'd bytes actually crossed
    // the S3 wire. Also print the object locations so slatedb's
    // manifest / WAL / segment shape is visible in --nocapture logs.
    let mut listed = backing.list(None);
    let mut n = 0usize;
    let mut total_bytes: u64 = 0;
    let mut locations = Vec::new();
    while let Some(item) = listed.next().await {
        let m = item.expect("object_store list entry");
        total_bytes += m.size;
        locations.push(m.location.to_string());
        n += 1;
    }
    assert!(
        n > 0,
        "bucket is empty after guest run — the std::fs write never \
         reached the S3 backing (endpoint={}, bucket={})",
        env.endpoint,
        env.bucket
    );
    assert!(
        total_bytes > 0,
        "bucket has {n} objects but zero total bytes — no committed data"
    );
    eprintln!(
        "e2e_stdfs_over_zerofs_minio: verified {n} objects, \
         {total_bytes} bytes total landed in bucket {} at {}\n  objects: {locations:?}",
        env.bucket, env.endpoint
    );

    // Cleanup: leave the bucket empty for the next run. Best-effort
    // — a failure here doesn't invalidate the assertions above.
    match wipe_bucket(&backing).await {
        Ok(cleaned) => eprintln!(
            "e2e_stdfs_over_zerofs_minio: post-test wipe removed {cleaned} objects"
        ),
        Err(e) => eprintln!(
            "e2e_stdfs_over_zerofs_minio: post-test wipe failed (non-fatal): {e}"
        ),
    }
}

// Reference `HasSelf` so the shared `use` above is not dead-code in a
// stripped configuration — mirrors the same suppression in
// `tests/e2e_zerofs.rs`.
#[allow(dead_code)]
fn _hasself_ref() -> Option<HasSelf<ZerofsHostState>> {
    None
}
