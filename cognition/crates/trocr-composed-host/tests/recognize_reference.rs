//! End-to-end numerics-validation harness for the composed
//! `dist/trocr-ort.wasm` (stage 3 of the reference-numerics arc —
//! see `trocr-recognize-component/tests/reference_numerics.rs` for
//! stages 1-2).
//!
//! Drives `run_recognize_text` against a fixture image and asserts
//! the returned text matches Python's `TrOCRProcessor.batch_decode`
//! output on the same input.  Where the guest-crate harness proved
//! preprocess + greedy-decode-loop numerics in isolation, this
//! covers everything BETWEEN — the encoder pass, tokenizer plug,
//! detokenize, and the wasmtime + wasmos-runtime linker plumbing.
//!
//! Soft-gate on three environment variables:
//!
//!     COGNITION_TROCR_COMPONENT   — path to dist/trocr-ort.wasm
//!     COGNITION_TROCR_MODEL_DIR   — parent dir with
//!                                   trocr-encoder/ + trocr-decoder/
//!     COGNITION_TROCR_FIXTURES    — sibling fixtures dir (typically
//!                                   points at
//!                                   ../trocr-recognize-component/tests/fixtures)
//!
//! When any is unset the test skips with a `println!`; setting all
//! three activates the assertions.  Kept env-driven rather than
//! path-defaulted so a clean checkout doesn't accidentally trigger
//! model loads.

use std::fs;
use std::path::{Path, PathBuf};

use trocr_composed_host::{run_recognize_text, ImageFormat, RecognizeRequest};

const COMPONENT_ENV: &str = "COGNITION_TROCR_COMPONENT";
const MODEL_DIR_ENV: &str = "COGNITION_TROCR_MODEL_DIR";
const FIXTURES_ENV: &str = "COGNITION_TROCR_FIXTURES";

#[test]
fn composed_recognize_matches_python_reference() {
    let Some((component, model_dir, fixtures_dir)) = load_env() else {
        println!(
            "skipping: set {COMPONENT_ENV}, {MODEL_DIR_ENV}, and {FIXTURES_ENV} \
             to enable end-to-end composed-wasm validation.  See \
             crates/trocr-recognize-component/tests/fixtures/README.md for \
             fixture layout."
        );
        return;
    };
    if !component.exists() {
        panic!("{COMPONENT_ENV}={} does not exist", component.display());
    }
    if !model_dir.is_dir() {
        panic!(
            "{MODEL_DIR_ENV}={} is not a directory (need trocr-encoder/ + trocr-decoder/ under it)",
            model_dir.display(),
        );
    }
    if !fixtures_dir.is_dir() {
        panic!("{FIXTURES_ENV}={} is not a directory", fixtures_dir.display());
    }

    let fixtures = collect_fixtures(&fixtures_dir);
    if fixtures.is_empty() {
        println!(
            "no e2e-ready fixtures under {}; skipping.  A fixture is \
             e2e-ready when it ships input_image.png + greedy_tokens.json.",
            fixtures_dir.display(),
        );
        return;
    }
    let mut failures: Vec<String> = Vec::new();
    for fixture in &fixtures {
        match run_one(fixture, &component, &model_dir) {
            Ok(()) => println!("[ok] fixture {}", fixture.name),
            Err(e) => {
                eprintln!("[FAIL] fixture {}: {e}", fixture.name);
                failures.push(fixture.name.clone());
            }
        }
    }
    assert!(
        failures.is_empty(),
        "composed-wasm reference fixtures failed: {:?}",
        failures,
    );
}

struct Fixture {
    name: String,
    dir: PathBuf,
}

fn load_env() -> Option<(PathBuf, PathBuf, PathBuf)> {
    let component = std::env::var_os(COMPONENT_ENV)?;
    let model_dir = std::env::var_os(MODEL_DIR_ENV)?;
    let fixtures_dir = std::env::var_os(FIXTURES_ENV)?;
    Some((
        PathBuf::from(component),
        PathBuf::from(model_dir),
        PathBuf::from(fixtures_dir),
    ))
}

fn collect_fixtures(root: &Path) -> Vec<Fixture> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out: Vec<Fixture> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        // E2E-ready = input image + expected text.
        if !path.join("input_image.png").exists()
            || !path.join("greedy_tokens.json").exists()
        {
            continue;
        }
        out.push(Fixture {
            name: path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("<unnamed>")
                .to_string(),
            dir: path,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn run_one(fixture: &Fixture, component: &Path, model_dir: &Path) -> Result<(), String> {
    let image_bytes = fs::read(fixture.dir.join("input_image.png"))
        .map_err(|e| format!("read input_image.png: {e}"))?;
    let expected_text = read_expected_text(&fixture.dir.join("greedy_tokens.json"))?;

    let req = RecognizeRequest {
        component_wasm: component.to_path_buf(),
        model_dir: model_dir.to_path_buf(),
        image_bytes,
        image_format: ImageFormat::Png,
        cancel: None,
    };
    let result = run_recognize_text(&req).map_err(|e| format!("run_recognize_text: {e:#}"))?;

    // Whitespace-tolerant comparison — TrOCR's detokenize includes
    // varying amounts of leading/trailing whitespace across releases;
    // the semantically meaningful comparison is the trimmed body.
    let want = expected_text.trim();
    let got = result.text.trim();
    if want != got {
        return Err(format!(
            "recognized text disagrees with Python reference:\n  rust:   {got:?}\n  python: {want:?}"
        ));
    }
    Ok(())
}

/// Read the "text" field out of `greedy_tokens.json`.  Reuses the
/// simple scanner shape from the sibling stages — deliberately no
/// serde_json dev-dep to keep the crate lean.
fn read_expected_text(path: &Path) -> Result<String, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read greedy_tokens.json: {e}"))?;
    let key = "\"text\"";
    let key_start = raw
        .find(key)
        .ok_or_else(|| format!("{} missing \"text\" field", path.display()))?;
    let colon = raw[key_start..]
        .find(':')
        .map(|off| key_start + off + 1)
        .ok_or_else(|| format!("{} malformed near \"text\"", path.display()))?;
    let rest = raw[colon..].trim_start();
    let mut chars = rest.char_indices();
    let (first_i, first_c) = chars.next().ok_or_else(|| {
        format!("{} malformed \"text\" value (empty)", path.display())
    })?;
    if first_c != '"' {
        return Err(format!(
            "{} \"text\" value doesn't open with a quote",
            path.display()
        ));
    }
    let start = first_i + first_c.len_utf8();
    let mut out = String::new();
    while let Some((_, c)) = chars.next() {
        match c {
            '"' => return Ok(out),
            '\\' => match chars.next() {
                Some((_, 'n')) => out.push('\n'),
                Some((_, 't')) => out.push('\t'),
                Some((_, 'r')) => out.push('\r'),
                Some((_, '"')) => out.push('"'),
                Some((_, '\\')) => out.push('\\'),
                Some((_, other)) => out.push(other),
                None => return Err("unterminated escape in \"text\"".to_string()),
            },
            c => out.push(c),
        }
    }
    let _ = start; // reserved for offset-based errors
    Err("unterminated \"text\" string".to_string())
}
