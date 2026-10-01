//! Slice-11 (adapter synthesis) integration tests for wasmos-compose.
//!
//! Two shapes exercised:
//!
//! * `path_a_covers_wasi_http_types_x_io_streams` — a consumer whose
//!   WIT imports `wasi:http/types@0.2.3` AND `wasi:io/streams@0.2.3`.
//!   wasi:http/types has `use wasi:io/streams.{input-stream,
//!   output-stream}`, so a naive compose trips
//!   "resource types are not the same" at post-encode validation.
//!   The bundled `http-streams` adapter blob resolves it (path A).
//! * `path_b_synthesizes_adapter_for_unbundled_pair` — a self-defined
//!   `test:pathb/{producer, consumer}` pair guaranteed not to match
//!   any bundled blob. Detection finds the conflict and path B
//!   synthesizes an adapter at runtime from the consumer's own
//!   decoded WIT.
//!
//! Both assert `compose()` succeeds AND the emitted bytes pass a
//! fresh `wasmparser::Validator::validate_all` — the same guard
//! wasmos-compose's pass-4 wrapper runs internally, duplicated here
//! to document that synthesis output is self-validating.

use std::collections::HashMap;
use std::path::PathBuf;

use wasmos_compose::plan::{ComponentId, ComponentSpec, Digest as PlanDigest, PlanV1};
use wasmos_compose::{compose, BlobProvider};
use wit_component::{ComponentEncoder, StringEncoding};
use wit_parser::{LiftLowerAbi, ManglingAndAbi, Resolve};

fn sha256(bytes: &[u8]) -> Vec<u8> {
    use sha2::Digest as _;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().to_vec()
}

struct BlobStore {
    inner: HashMap<Vec<u8>, Vec<u8>>,
}

impl BlobProvider for BlobStore {
    fn get(&self, digest: &[u8]) -> Option<Vec<u8>> {
        self.inner.get(digest).cloned()
    }
}

/// Root of this crate's `wit/` tree, shared with `build.rs`. `deps/`
/// is a pinned wasi:*@0.2.3 snapshot — same tree that produces the
/// bundled adapter blobs.
fn wit_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("wit")
}

/// Compile a WIT world into a component blob via wit-component's
/// dummy-module + ComponentEncoder pipeline. The world's outer scope
/// carries the correct `alias outer 1 …` chain, matching the shape
/// the adapter blobs themselves emit.
fn compile_wit_world(world_wit: &str) -> Vec<u8> {
    let scratch = tempdir_for_test();
    let root = scratch.path.clone();
    std::fs::write(root.join("test.wit"), world_wit).unwrap();
    let deps_src = wit_dir().join("deps");
    let deps_dst = root.join("deps");
    copy_dir_all(&deps_src, &deps_dst).unwrap();

    let mut resolve = Resolve::default();
    let (pkg_id, _) = resolve.push_dir(&root).unwrap();
    let world_id = resolve.select_world(&[pkg_id], None).unwrap();
    let mut module = wit_component::dummy_module(
        &resolve,
        world_id,
        ManglingAndAbi::Legacy(LiftLowerAbi::Sync),
    );
    wit_component::embed_component_metadata(&mut module, &resolve, world_id, StringEncoding::UTF8)
        .unwrap();
    let mut encoder = ComponentEncoder::default()
        .validate(true)
        .module(&module)
        .unwrap();
    encoder.encode().unwrap()
}

struct ScratchDir {
    path: PathBuf,
}
impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}
fn tempdir_for_test() -> ScratchDir {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(&base).unwrap();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let pid = std::process::id();
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let path = base.join(format!("adapter-synth-test-{pid}-{nanos}-{seq}"));
    std::fs::create_dir_all(&path).unwrap();
    ScratchDir { path }
}

fn copy_dir_all(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let sp = entry.path();
        let dp = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&sp, &dp)?;
        } else {
            std::fs::copy(&sp, &dp)?;
        }
    }
    Ok(())
}

const HTTP_STREAMS_CONSUMER_WIT: &str = r#"
package test:consumer@0.1.0;

world consumer {
  import wasi:io/error@0.2.3;
  import wasi:io/poll@0.2.3;
  import wasi:io/streams@0.2.3;
  import wasi:clocks/monotonic-clock@0.2.3;
  import wasi:http/types@0.2.3;
}
"#;

#[test]
fn path_a_covers_wasi_http_types_x_io_streams() {
    // Build the consumer component and register it as a single-
    // package plan with no bindings. Every import lifts to the outer
    // world — but the outer world's own encoding will trip the
    // resource-identity trap unless slice-11 synthesizes an adapter.
    let consumer = compile_wit_world(HTTP_STREAMS_CONSUMER_WIT);
    let consumer_digest = sha256(&consumer);
    let consumer_id = ComponentId::from("test:consumer");
    let mut plan = PlanV1::new_empty(consumer_id.clone());
    plan.components = vec![ComponentSpec {
        id: consumer_id.clone(),
        digest: PlanDigest::from(consumer_digest.clone()),
        source: None,
    }];
    // Explicit-exports empty. Non-empty bindings/exports are what
    // pushes the plan through the pass-4 wrapper — for this shape
    // we need at least ONE, so surface the root's `wasi:http/types`
    // instance as an explicit export via a fake alias.
    // Simpler: just add a no-op explicit_exports and let pass-4 pick
    // it up — but our test consumer has no exports. Rely on the
    // straight-path being triggered by root_source_has_top_level_
    // type_import_or_alias(root_bytes) instead. The consumer WIT
    // has imports → the reencoder walks them → pass-4 path.
    let mut blobs = HashMap::new();
    blobs.insert(consumer_digest.clone(), consumer);
    let store = BlobStore { inner: blobs };
    let result = compose(&plan, &store).expect("compose should succeed with slice-11 synth");

    let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
    validator
        .validate_all(&result.bytes)
        .expect("wasmparser validate_all should accept slice-11 output");
}

const PATHB_CONSUMER_WIT: &str = r#"
package test:pathb@0.1.0;

interface producer {
  resource handle;
}

interface consumer {
  use producer.{handle};
  process: func(h: borrow<handle>);
}

world dual {
  import producer;
  import consumer;
}
"#;

#[test]
fn path_b_synthesizes_adapter_for_unbundled_pair() {
    // Guaranteed no bundled blob covers this pair — forces path B.
    let consumer = compile_wit_world(PATHB_CONSUMER_WIT);
    let consumer_digest = sha256(&consumer);
    let consumer_id = ComponentId::from("test:pathb-consumer");
    let mut plan = PlanV1::new_empty(consumer_id.clone());
    plan.components = vec![ComponentSpec {
        id: consumer_id.clone(),
        digest: PlanDigest::from(consumer_digest.clone()),
        source: None,
    }];
    let mut blobs = HashMap::new();
    blobs.insert(consumer_digest.clone(), consumer);
    let store = BlobStore { inner: blobs };
    let result = compose(&plan, &store).expect("path B compose should succeed");

    let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
    validator
        .validate_all(&result.bytes)
        .expect("wasmparser validate_all should accept path B synth output");
}
