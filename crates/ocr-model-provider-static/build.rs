//! build.rs — locate the sibling tesseract-wasm repo's `eng.traineddata`
//! fixture (or an explicit override) and emit a `pub static ENG: &[u8]`
//! definition into `$OUT_DIR/embedded_eng.rs` that src/lib.rs
//! `include!`s. Absent fixture is not fatal — the crate builds either
//! way; the runtime call errors cleanly at `load("eng")` time.
//!
//! Two ways to point us at the file:
//!
//!   1. Env var override: `OCR_MODEL_PROVIDER_STATIC_ENG_PATH=/abs/path`.
//!      Absolute path; used verbatim.
//!
//!   2. Sibling-repo default:
//!      `$HOME/git/tesseract-wasm/test/fixtures/tessdata/eng.traineddata`
//!      — the canonical fixture location the tesseract-wasm repo's
//!      `scripts/fetch-fixtures.sh` populates.
//!
//! On rebuild we tell cargo to rerun when either the env var changes
//! or the fixture file's mtime changes, so an editor-side fetch of
//! the fixture is picked up on the next `cargo component build`.

use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=OCR_MODEL_PROVIDER_STATIC_ENG_PATH");
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let out_file = out_dir.join("embedded_eng.rs");

    let candidate = env::var_os("OCR_MODEL_PROVIDER_STATIC_ENG_PATH")
        .map(PathBuf::from)
        .unwrap_or_else(default_fixture_path);

    let generated = if candidate.is_file() {
        // Watch the actual fixture so an update triggers a rebuild.
        println!("cargo:rerun-if-changed={}", candidate.display());
        // Emit a `pub static ENG: &[u8] = include_bytes!("<abs-path>");`
        // definition — `include_bytes!` accepts an absolute path
        // literal.
        format!(
            "pub static ENG: &[u8] = include_bytes!({:?});\npub static ENG_PATH: &str = {:?};\n",
            candidate.display().to_string(),
            candidate.display().to_string(),
        )
    } else {
        // Fixture missing — emit an empty slice and a sentinel that
        // src/lib.rs uses to shape the runtime error message.
        let looked = candidate.display().to_string();
        println!("cargo:warning=ocr-model-provider-static: eng.traineddata not found at {looked}; load(\"eng\") will error at runtime (crate still builds).");
        format!(
            "pub static ENG: &[u8] = &[];\npub static ENG_PATH: &str = {:?};\n",
            looked,
        )
    };

    fs::write(&out_file, generated)
        .unwrap_or_else(|e| panic!("failed to write {}: {e}", out_file.display()));
}

/// Sibling repo's fixture path, expanded under the current user's
/// `$HOME`. Falls back to a plausible literal path if `$HOME` is
/// unset (which shouldn't happen in a normal cargo build).
fn default_fixture_path() -> PathBuf {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"));
    home.join("git")
        .join("tesseract-wasm")
        .join("test")
        .join("fixtures")
        .join("tessdata")
        .join("eng.traineddata")
}
