//! Drift guard for the committed ContinuityEnvelope JSON
//! Schema.
//!
//! Regenerates the schema from the current
//! `ContinuityEnvelope` type via schemars and compares
//! against the committed file on disk. A field renamed —
//! or a schemars derive changed — surfaces as a diff, with
//! a clear instruction to run `cargo run --example
//! gen_schemas -p wasm-continuity` to bring the committed
//! file back in sync.

use std::path::Path;

use wasm_continuity::ContinuityEnvelope;

#[test]
fn committed_envelope_schema_matches_current_type() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs")
        .join("schemas")
        .join("envelope.schema.json");
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let schema = schemars::schema_for!(ContinuityEnvelope);
    let generated = serde_json::to_string_pretty(&schema).unwrap();
    assert_eq!(
        generated.trim(),
        committed.trim(),
        "committed envelope schema at {path:?} is out of sync with \
         ContinuityEnvelope — regenerate via `cargo run --example \
         gen_schemas -p wasm-continuity` and commit the diff"
    );
}
