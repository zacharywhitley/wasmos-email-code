//! Slice-2b regression coverage using the kanidm-wasm compose shape.
//!
//! Loads three real components from `tests/fixtures/kanidm-wasm-slice2b/`,
//! builds the same plan `~/git/kanidm-wasm/crates/kanidm-core-composer`
//! builds, and confirms `compose_native_v2` produces a valid wrapper
//! component for the shape. Slice-11 (adapter synthesis) + slice-2b
//! (union synthesis + type-graph flattener) together closed the
//! previously-failing "unknown instance", "resource types are not
//! the same", and "type mismatch in record field `data`" gaps.
//! Kanidm-wasm can now drop the `wac plug` fallback in
//! build-component.sh.
//!
//! Opt-in via `WASMOS_KANIDM_SLICE2B=1` so the default test run
//! doesn't bail without the fixture bytes. See the fixture's
//! README.md for the source of the .wasm files.

use std::collections::HashMap;
use std::path::PathBuf;

use wasmos_compose::plan::{
    ComponentId, ComponentSpec, Digest as PlanDigest, ImportBinding, PlanV1,
};
use wasmos_compose::{compose, BlobProvider};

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

fn fixture_dir() -> PathBuf {
    // Walk up from this file's manifest dir to the workspace root,
    // then into tests/fixtures/kanidm-wasm-slice2b.
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir
        .parent() // crates/
        .and_then(|p| p.parent()) // wasmos root
        .expect("workspace root")
        .join("tests/fixtures/kanidm-wasm-slice2b")
}

/// Opt-in slice-2b regression check. Set `WASMOS_KANIDM_SLICE2B=1`
/// to run. Asserts the compose SUCCEEDS and the emitted wrapper is a
/// well-formed component (defence-in-depth against emit-time
/// regressions). Kanidm-wasm's build-component.sh can drop the
/// `wac plug` fallback whenever this test remains green on main.
#[test]
fn kanidm_wasm_slice2b_repro() {
    if std::env::var("WASMOS_KANIDM_SLICE2B").is_err() {
        eprintln!(
            "skipped — set WASMOS_KANIDM_SLICE2B=1 to run (fixtures at {})",
            fixture_dir().display()
        );
        return;
    }
    let dir = fixture_dir();
    let core = std::fs::read(dir.join("kanidm_core_component.wasm"))
        .expect("kanidm_core_component.wasm fixture");
    let noop = std::fs::read(dir.join("kanidm_plugin_noop.wasm"))
        .expect("kanidm_plugin_noop.wasm fixture");
    let sqlite = std::fs::read(dir.join("sqlite-core.wasm"))
        .expect("sqlite-core.wasm fixture");
    let core_digest = sha256(&core);
    let noop_digest = sha256(&noop);
    let sqlite_digest = sha256(&sqlite);
    let core_id = ComponentId::from("kanidm-core");
    let noop_id = ComponentId::from("plugin-noop");
    let sqlite_id = ComponentId::from("sqlite-core");
    let mut plan = PlanV1::new_empty(core_id.clone());
    plan.components = vec![
        ComponentSpec {
            id: core_id.clone(),
            digest: PlanDigest::from(core_digest.clone()),
            source: None,
        },
        ComponentSpec {
            id: sqlite_id.clone(),
            digest: PlanDigest::from(sqlite_digest.clone()),
            source: None,
        },
        ComponentSpec {
            id: noop_id.clone(),
            digest: PlanDigest::from(noop_digest.clone()),
            source: None,
        },
    ];
    plan.bindings = vec![
        ImportBinding {
            consumer_id: None,
            import_name: "sqlite:wasm/high-level@0.1.0".into(),
            provider_id: sqlite_id,
            export_name: "sqlite:wasm/high-level@0.1.0".into(),
            rename: None,
        },
        ImportBinding {
            consumer_id: None,
            import_name: "tegmentum:kanidm-core/plugin-hooks@0.1.0".into(),
            provider_id: noop_id,
            export_name: "tegmentum:kanidm-core/plugin-hooks@0.1.0".into(),
            rename: None,
        },
    ];
    let mut blobs = HashMap::new();
    blobs.insert(core_digest, core);
    blobs.insert(noop_digest, noop);
    blobs.insert(sqlite_digest, sqlite);
    let store = BlobStore { inner: blobs };
    let result = compose(&plan, &store)
        .expect("kanidm-wasm slice-2b should compose cleanly after the type-graph flattener");
    let is_component = wasmparser::Parser::is_component(&result.bytes);
    assert!(
        is_component,
        "compose succeeded but output isn't a component"
    );
    // Second layer of defence: the compose pass already runs its own
    // wasmparser guard before returning, but a full-features
    // validator catches anything the guard's default feature set
    // might skim past.
    wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all())
        .validate_all(&result.bytes)
        .expect("emitted wrapper must validate under wasmparser --features=all");
}
