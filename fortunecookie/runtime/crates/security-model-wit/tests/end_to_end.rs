//! FC-0031 Phase 1 + Phase 2 composed end-to-end.
//!
//! Writes a WIT source, runs `security-model-wit::extract_from_world`
//! against it, feeds the ExtractedOperations into a SecurityModel
//! (via CapabilityDef::as_capability_def), and compiles the model
//! through security-model-core. Verifies:
//!   1. The model compiles.
//!   2. The model_id is stable across two extractions of the same
//!      WIT (compilation determinism up through the compiler layer).
//!   3. The compiled model exposes an id per extracted operation.

use std::io::Write;
use std::path::Path;

use security_model_core::{compile, ModelSource, SecurityModel};
use security_model_wit::extract_from_world;

fn write_wit(dir: &Path, name: &str, contents: &str) {
    let p = dir.join(name);
    let mut f = std::fs::File::create(&p).unwrap();
    f.write_all(contents.as_bytes()).unwrap();
}

const WIT: &str = r#"
package tegmentum:git@1.0.0;

interface repository {
    read: func(repository: string) -> u32;
    write: func(repository: string, data: list<u8>);
    merge: func(repository: string, pull-request: string);
}

interface pull-request {
    create: func(repository: string, title: string) -> u32;
    approve: func(id: u32);
}

world root {
    import repository;
    import pull-request;
}
"#;

fn build_model(dir: &Path) -> ModelSource {
    let ops = extract_from_world(dir, "root").expect("extract");
    let capabilities = ops.iter().map(|o| o.as_capability_def()).collect();
    ModelSource {
        model: SecurityModel {
            namespace: "ai.tegmentum.git".into(),
            version: "1.0.0".into(),
            principals: Vec::new(),
            attributes: Vec::new(),
            relationships: Vec::new(),
            resources: Vec::new(),
            capabilities,
        },
    }
}

#[test]
fn wit_extract_feeds_security_model_core_compile() {
    let tmp = tempfile::tempdir().unwrap();
    write_wit(tmp.path(), "world.wit", WIT);

    let source = build_model(tmp.path());
    let compiled = compile(&source).expect("compile");
    // Five operations across two interfaces.
    assert_eq!(compiled.source.capabilities.len(), 5);
    // Every extracted capability has a stable id.
    assert_eq!(compiled.capability_ids.len(), 5);
    for cap in &compiled.source.capabilities {
        assert!(
            compiled.capability_ids.contains_key(&cap.operation),
            "no id for {}",
            cap.operation
        );
    }
}

#[test]
fn same_wit_produces_same_model_id() {
    // Determinism: two independent extractions + compiles of the
    // same WIT source yield byte-identical ModelIds. This is the
    // FC-0031 §6 "content-addressed model identity" guarantee
    // reaching all the way from WIT source through compilation.
    let tmp = tempfile::tempdir().unwrap();
    write_wit(tmp.path(), "world.wit", WIT);

    let a = compile(&build_model(tmp.path())).expect("compile");
    let b = compile(&build_model(tmp.path())).expect("compile");
    assert_eq!(a.id, b.id, "ModelId should be stable across recompilation");
}

#[test]
fn adding_a_wit_operation_changes_model_id() {
    // The reverse guarantee: adding a WIT operation to the source
    // changes the derived ModelId. Together with the previous
    // test, this proves the WIT surface flows through into the
    // content-addressed model hash.
    let tmp_a = tempfile::tempdir().unwrap();
    write_wit(tmp_a.path(), "world.wit", WIT);
    let a = compile(&build_model(tmp_a.path())).expect("compile");

    let tmp_b = tempfile::tempdir().unwrap();
    let more_wit = format!(
        "{WIT}\ninterface admin {{ reset: func(); }}\n\
         world root2 {{ import repository; import pull-request; import admin; }}\n"
    );
    write_wit(tmp_b.path(), "world.wit", &more_wit);
    // Use root2 to pick up the new admin interface.
    let ops = extract_from_world(tmp_b.path(), "root2").expect("extract");
    let capabilities = ops.iter().map(|o| o.as_capability_def()).collect();
    let source_b = ModelSource {
        model: SecurityModel {
            namespace: "ai.tegmentum.git".into(),
            version: "1.0.0".into(),
            principals: Vec::new(),
            attributes: Vec::new(),
            relationships: Vec::new(),
            resources: Vec::new(),
            capabilities,
        },
    };
    let b = compile(&source_b).expect("compile");

    assert_ne!(a.id, b.id, "ModelId must change when the surface grows");
    assert_eq!(a.source.capabilities.len(), 5);
    assert_eq!(b.source.capabilities.len(), 6);
}
