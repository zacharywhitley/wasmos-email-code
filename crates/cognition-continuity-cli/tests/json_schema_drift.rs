//! Drift guard for the committed ack JSON Schema.
//!
//! Regenerates the schema from the AckReport type via
//! `cognition_continuity_cli::ack_json_schema` and compares
//! against the committed file on disk. A field renamed —
//! or a schemars derive changed — surfaces as a diff, with
//! a clear instruction to run `cargo run --example
//! gen_schemas -p cognition-continuity-cli` to bring the
//! committed file back in sync.

use std::path::Path;

#[test]
fn committed_ack_schema_matches_current_type() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("docs")
        .join("schemas")
        .join("ack.schema.json");
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    let generated = cognition_continuity_cli::ack_json_schema();
    assert_eq!(
        generated.trim(),
        committed.trim(),
        "committed ack schema at {path:?} is out of sync with the AckReport \
         type — regenerate via `cargo run --example gen_schemas -p \
         cognition-continuity-cli` and commit the diff"
    );
}
