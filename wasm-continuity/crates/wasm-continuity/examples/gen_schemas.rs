//! Regenerate the committed ContinuityEnvelope JSON Schema.
//!
//! Run from the workspace root:
//!
//!     cargo run --example gen_schemas -p wasm-continuity
//!
//! Rewrites `crates/wasm-continuity/docs/schemas/envelope.schema.json`
//! from the current type via schemars. `tests/json_schema_drift.rs`
//! fails if the committed file doesn't match this output.

use wasm_continuity::ContinuityEnvelope;

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs")
        .join("schemas");
    std::fs::create_dir_all(&dir).expect("create schemas dir");
    let schema = schemars::schema_for!(ContinuityEnvelope);
    let json = serde_json::to_string_pretty(&schema)
        .expect("schemars-generated schema serializes to JSON");
    let path = dir.join("envelope.schema.json");
    std::fs::write(&path, json).expect("write schema file");
    println!("wrote {}", path.display());
}
