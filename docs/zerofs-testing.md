# zerofs-wasm testing recipes

Testing surface for the ADR-0009 zerofs-wasm composition path — the
Rust `object_store` shim, the `provision_zerofs` builder, and the
composed stdfs-consumer round-trip.

Two smoke tests cover the path:

| Test | Backing | Runs by default? |
|------|---------|------------------|
| `tests/e2e_zerofs.rs::e2e_stdfs_over_zerofs_in_memory` | `object_store::memory::InMemory` | Yes — no external dependency. |
| `tests/e2e_zerofs.rs::make_object_store_memory_backing_is_writable` | `object_store::memory::InMemory` | Yes. Direct-shim regression guard. |
| `tests/e2e_zerofs_minio.rs::e2e_stdfs_over_zerofs_minio` | Any S3-compatible endpoint (MinIO / AWS S3 / R2 / …) | **No** — env-var-gated; skips cleanly when unset. |

The in-memory test proves the composition + linker wiring + shim
mapping. The MinIO test proves the `aws` code path in
`object_store::aws::AmazonS3Builder` — bucket URL parsing, region
handling, endpoint override, path-style addressing, `allow_http`,
ETag / precondition semantics on a real HTTP wire.

## Running the MinIO smoke test locally

Prerequisite: Docker (or a docker-compatible CLI). One-shot recipe:

```sh
# 1. Start MinIO + create bucket + emit env block.
eval "$(scripts/minio-up.sh)"

# 2. Run the test. --nocapture surfaces the object-count summary and
#    the slatedb-shape object list.
cargo test --test e2e_zerofs_minio -- --nocapture

# 3. When done, stop MinIO.
scripts/minio-down.sh
```

The MinIO web console is available at <http://127.0.0.1:9001> with
credentials `minioadmin` / `minioadmin` while the container is up.

### What the env vars mean

The test reads five env vars — four required, one optional. All are
namespaced `WASMOS_ZEROFS_S3_*` so they don't collide with the
underlying `AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` fallback path
in `make_object_store` (see `src/zerofs.rs`).

| Env var | Required | Example |
|---------|----------|---------|
| `WASMOS_ZEROFS_S3_ENDPOINT` | yes | `http://127.0.0.1:9000` |
| `WASMOS_ZEROFS_S3_ACCESS_KEY` | yes | `minioadmin` |
| `WASMOS_ZEROFS_S3_SECRET_KEY` | yes | `minioadmin` |
| `WASMOS_ZEROFS_S3_BUCKET` | yes | `wasmos-zerofs-smoke` |
| `WASMOS_ZEROFS_S3_REGION` | no (default `us-east-1`) | `us-west-2` |

If any of the four required vars is unset, the test prints a `SKIP:`
message and exits successfully. This keeps stock `cargo test` green on
a laptop without Docker.

### Running against real AWS S3

The same test drives real AWS S3 with the appropriate env block —
omit the endpoint override to hit `s3.amazonaws.com` via virtual-host
addressing:

```sh
export WASMOS_ZEROFS_S3_ACCESS_KEY=AKIA...
export WASMOS_ZEROFS_S3_SECRET_KEY=...
export WASMOS_ZEROFS_S3_BUCKET=my-wasmos-zerofs-test
export WASMOS_ZEROFS_S3_REGION=us-east-1
# Skip WASMOS_ZEROFS_S3_ENDPOINT — but note that the test requires all
# four including endpoint. Use the S3 regional endpoint explicitly to
# force real-AWS path:
export WASMOS_ZEROFS_S3_ENDPOINT=https://s3.us-east-1.amazonaws.com

cargo test --test e2e_zerofs_minio -- --nocapture
```

Addressing style: path-style is the default (compatible with MinIO
and AWS regional endpoints). If your bucket REQUIRES virtual-host
addressing (dotted bucket names behind wildcard TLS on production
S3, or endpoints that reject path-style outright), set
`with_virtual_hosted_style(true)` on the config:

```rust
let cfg = ZerofsBackingConfig::s3(bucket, key, secret)
    .with_region("us-east-1")
    .with_virtual_hosted_style(true);
```

See ADR-0009 §Consequences for the trade-off.

### Running against Cloudflare R2

```sh
export WASMOS_ZEROFS_S3_ACCESS_KEY=<r2-access-key-id>
export WASMOS_ZEROFS_S3_SECRET_KEY=<r2-secret>
export WASMOS_ZEROFS_S3_BUCKET=<r2-bucket>
export WASMOS_ZEROFS_S3_ENDPOINT=https://<account-id>.r2.cloudflarestorage.com
export WASMOS_ZEROFS_S3_REGION=auto  # R2 uses `auto`

cargo test --test e2e_zerofs_minio -- --nocapture
```

## What the MinIO test verifies

1. **Builder wiring.** `ZerofsBackingConfig::s3(..).with_endpoint(..)
   .with_region(..)` composes through `make_object_store` into a live
   `AmazonS3Builder`. Bad creds / wrong endpoint / missing bucket
   surface as a preflight failure with the exact env-var names in the
   panic message.

2. **Bucket cleanliness.** The test wipes the bucket via
   `delete_stream` before running the guest, so any observed objects
   at the end are strictly from the current run. This matters because
   slatedb's on-disk shape (manifest + WAL + segments) is deterministic
   *from empty*; stale objects from a prior run could trip
   manifest-version mismatches.

3. **Round-trip.** The composed `stdfs-consumer` guest runs a
   `std::fs::write → read_to_string → assert_eq` internally; the test
   drives `wasi:cli/run` to completion and requires it to return `Ok`.
   The guest's own read-back is the round-trip proof.

4. **Independent list.** After the guest returns, the test uses a
   fresh listing against the same bucket to confirm ≥1 object with
   total bytes > 0. The object locations are printed in
   `--nocapture` mode so slatedb's manifest / WAL / segment shape is
   visible in the log.

5. **Cleanup.** The bucket is wiped again after the assertions
   (best-effort; a failure here doesn't invalidate the test result).

## Test data shape

Under the composed stdfs-consumer, the in-memory backing observes
**10 objects / 2041 bytes** after a single run — one manifest object,
a small handful of WAL entries, and the sealed segment(s) for the
`/data/hello.txt` write. MinIO / real S3 typically observes the same
shape (the object count may vary by ±1 depending on whether the
sealed-manifest commit fires before or after the guest's exit
sequence flushes the last segment).

## CI wiring (future)

The MinIO test is not wired into the default CI job. Adding it is a
matter of standing up a MinIO service container beside the runner and
exporting the five env vars — but that's a follow-up when there's a
CI signal to hang it off. Meanwhile, run it locally before any change
that touches `src/zerofs.rs` or the object-store shim.
