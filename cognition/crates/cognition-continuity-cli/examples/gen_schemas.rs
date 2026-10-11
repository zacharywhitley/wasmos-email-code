//! Regenerate the committed JSON Schema file.
//!
//! Run from the workspace root:
//!
//!     cargo run --example gen_schemas -p cognition-continuity-cli
//!
//! Rewrites `crates/cognition-continuity-cli/docs/schemas/
//! ack.schema.json` from the current AckReport type via
//! schemars. `tests/json_schema_drift.rs` fails if the
//! committed file doesn't match this output — run this
//! binary to bring it back in sync.

fn main() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs")
        .join("schemas");
    std::fs::create_dir_all(&dir).expect("create schemas dir");
    let path = dir.join("ack.schema.json");
    std::fs::write(&path, cognition_continuity_cli::ack_json_schema())
        .expect("write schema file");
    println!("wrote {}", path.display());
}
