//! End-to-end numerics-validation harness for the composed
//! `dist/text-detect-ort.wasm` (stage 3 of the reference-numerics
//! arc — see
//! `crates/text-detect-component/tests/reference_numerics.rs` for
//! stages 1-2).
//!
//! Drives [`run_detect`] against a fixture image and asserts the
//! returned per-region bboxes match Python's `scale_to_source`
//! output on the same input.  Where the guest-crate harness proved
//! preprocess + postprocess numerics in isolation (stages 1-2),
//! this covers everything BETWEEN — the encoder pass, the source-
//! space scale-back, and the wasmtime + wasmos-runtime linker
//! plumbing.
//!
//! Soft-gate on three environment variables:
//!
//!     COGNITION_TEXT_DETECT_COMPONENT   — path to
//!                                         dist/text-detect-ort.wasm
//!     COGNITION_TEXT_DETECT_MODEL_DIR   — parent dir with `craft/`
//!                                         subdir holding
//!                                         model.onnx (single-graph
//!                                         CRAFT shape)
//!     COGNITION_TEXT_DETECT_FIXTURES    — fixtures dir (typically
//!                                         `crates/text-detect-component/tests/fixtures`)
//!
//! When any is unset the test skips with a `println!`.  Kept env-
//! driven rather than path-defaulted so a clean checkout doesn't
//! accidentally trigger model loads.  Structural sibling of
//! `crates/trocr-composed-host/tests/recognize_reference.rs`.

use std::fs;
use std::path::{Path, PathBuf};

use text_detect_composed_host::{run_detect, DetectRequest, ImageFormat};

const COMPONENT_ENV: &str = "COGNITION_TEXT_DETECT_COMPONENT";
const MODEL_DIR_ENV: &str = "COGNITION_TEXT_DETECT_MODEL_DIR";
const FIXTURES_ENV: &str = "COGNITION_TEXT_DETECT_FIXTURES";

/// Default absolute tolerance for source-space bbox coordinates.
/// Python computes via `bbox * 2 / preprocess_ratio` with
/// `preprocess_ratio` as an f32 divisor; Rust uses the same
/// formula, so the only deviation is float rounding — well
/// within a subpixel.  Overridable per fixture via
/// `tolerance.json`'s `"bbox"` key when a real bundle's
/// preprocess divergence propagates into a whole-pixel bbox
/// drift (source-space pixel = 2 / preprocess_ratio heatmap
/// pixels, so a 1-pixel heatmap-space drift can produce a
/// ~1.3-pixel source-space one).
const DEFAULT_BBOX_TOLERANCE: f32 = 0.5;

/// Default absolute tolerance for the heatmap-derived confidence.
/// Tight when preprocess is byte-exact — max-pooling over a
/// component is deterministic given identical heatmap inputs.
/// A fixture whose preprocess uses a looser tolerance (per the
/// documented Pillow-vs-image-crate bilinear divergence — see
/// [[pillow_bicubic_divergence]] in the auto-memory) needs an
/// override here too, since the preprocess delta propagates
/// through the encoder into the heatmap max.  `tolerance.json`
/// takes an optional `confidence` key that overrides this.
const DEFAULT_SCORE_TOLERANCE: f32 = 1e-4;

#[test]
fn composed_detect_matches_python_reference() {
    let Some((component, model_dir, fixtures_dir)) = load_env() else {
        println!(
            "skipping: set {COMPONENT_ENV}, {MODEL_DIR_ENV}, and {FIXTURES_ENV} \
             to enable end-to-end composed-wasm validation.  See \
             crates/text-detect-component/tests/fixtures/README.md for \
             fixture layout."
        );
        return;
    };
    if !component.exists() {
        panic!("{COMPONENT_ENV}={} does not exist", component.display());
    }
    if !model_dir.is_dir() {
        panic!(
            "{MODEL_DIR_ENV}={} is not a directory (need craft/model.onnx under it)",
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
             e2e-ready when it ships input_image.png + detections.json.",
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
        // E2E-ready = input image + expected source-space detections.
        if !path.join("input_image.png").exists()
            || !path.join("detections.json").exists()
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
    let expected = parse_detections_json(
        &fs::read_to_string(fixture.dir.join("detections.json"))
            .map_err(|e| format!("read detections.json: {e}"))?,
    )?;
    let score_tolerance = load_tolerance(&fixture.dir, "confidence", DEFAULT_SCORE_TOLERANCE)?;
    let bbox_tolerance = load_tolerance(&fixture.dir, "bbox", DEFAULT_BBOX_TOLERANCE)?;

    let req = DetectRequest {
        component_wasm: component.to_path_buf(),
        model_dir: model_dir.to_path_buf(),
        image_bytes,
        image_format: ImageFormat::Png,
        cancel: None,
    };
    let result = run_detect(&req).map_err(|e| format!("run_detect: {e:#}"))?;

    // Order-insensitive comparison — the pipeline's discovery order
    // (Rust row-major union-find vs Python scipy.label first-visit)
    // isn't part of the contract.  Same discipline as the stage-2
    // assertion.
    let mut got: Vec<ExpectedDetection> = result
        .regions
        .iter()
        .map(|r| ExpectedDetection {
            label: r.label.clone(),
            confidence: r.confidence,
            x: r.x,
            y: r.y,
            width: r.width,
            height: r.height,
        })
        .collect();
    let mut want = expected;
    got.sort_by_key(sort_key);
    want.sort_by_key(sort_key);

    if got.len() != want.len() {
        return Err(format!(
            "detection count mismatch: rust={} python={}\n  rust: {:#?}\n  python: {:#?}",
            got.len(),
            want.len(),
            got,
            want
        ));
    }
    for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
        if g.label != w.label {
            return Err(format!(
                "detections[{i}].label: rust={:?} python={:?} (text-detect \
                 emits empty labels; a non-empty label here means the \
                 guest is returning something unexpected)",
                g.label, w.label
            ));
        }
        for (name, gv, wv, tol) in [
            ("x", g.x, w.x, bbox_tolerance),
            ("y", g.y, w.y, bbox_tolerance),
            ("width", g.width, w.width, bbox_tolerance),
            ("height", g.height, w.height, bbox_tolerance),
            ("confidence", g.confidence, w.confidence, score_tolerance),
        ] {
            if (gv - wv).abs() > tol {
                return Err(format!(
                    "detections[{i}].{name} mismatch: rust={gv:.4} python={wv:.4} \
                     (|Δ|={:.4} > tol={tol})",
                    (gv - wv).abs()
                ));
            }
        }
    }
    Ok(())
}

/// Read the fixture's per-run tolerance for `key` from
/// `tolerance.json` if present, else fall back to `default`.
/// Recognized keys today: `"preprocess"` (stage 1),
/// `"confidence"` and `"bbox"` (stage 3).  Same file shape as
/// the stage-1 preprocess tolerance loader in
/// `text-detect-component/tests/reference_numerics.rs`.
///
/// Example fixture override for a bundle where Pillow-vs-
/// image-crate bilinear drift propagates into a small
/// per-heatmap-pixel score+bbox delta:
///
///     {"preprocess": 0.05, "confidence": 0.005, "bbox": 1.5}
///
/// Silent fall-back on missing/malformed files — a fixture
/// without a tolerance.json keeps the tight defaults.
fn load_tolerance(dir: &Path, key_name: &str, default: f32) -> Result<f32, String> {
    let path = dir.join("tolerance.json");
    if !path.exists() {
        return Ok(default);
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("read tolerance.json: {e}"))?;
    let key = format!("\"{key_name}\"");
    let Some(key_start) = text.find(&key) else {
        return Ok(default);
    };
    let colon = text[key_start..]
        .find(':')
        .map(|off| key_start + off + 1)
        .ok_or_else(|| "malformed tolerance.json".to_string())?;
    let rest = text[colon..].trim_start();
    let end = rest
        .find(|c: char| c == ',' || c == '}' || c.is_whitespace())
        .unwrap_or(rest.len());
    let slice = &rest[..end];
    slice
        .parse::<f32>()
        .map_err(|e| format!("tolerance.json {key_name} parse: {e} on {slice}"))
}

fn sort_key(a: &ExpectedDetection) -> (i32, i32, i32, i32) {
    (
        (a.y * 100.0) as i32,
        (a.x * 100.0) as i32,
        (a.height * 100.0) as i32,
        (a.width * 100.0) as i32,
    )
}

#[derive(Debug, Clone)]
struct ExpectedDetection {
    label: String,
    confidence: f32,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

/// Parse `detections.json`.  Shape:
///
///     {
///       "source_width": <u32>,
///       "source_height": <u32>,
///       "preprocess_ratio": <f32>,
///       "detections": [
///         {"label": "<str>", "confidence": <f32>,
///          "x": <f32>, "y": <f32>, "width": <f32>, "height": <f32>},
///         ...
///       ]
///     }
///
/// Same hand-parser shape the sibling stage tests use.  No serde
/// dev-dep — text-detect-composed-host already has enough deps.
fn parse_detections_json(text: &str) -> Result<Vec<ExpectedDetection>, String> {
    let key = "\"detections\"";
    let key_start = text.find(key).ok_or_else(|| format!("missing {key}"))?;
    let outer_open = text[key_start..]
        .find('[')
        .map(|off| key_start + off)
        .ok_or_else(|| format!("no [ after {key}"))?;
    let bytes = text.as_bytes();
    let mut out: Vec<ExpectedDetection> = Vec::new();
    let mut i = outer_open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b']' => break,
            b'{' => {
                let inner_start = i + 1;
                let mut j = inner_start;
                while j < bytes.len() && bytes[j] != b'}' {
                    j += 1;
                }
                if j == bytes.len() {
                    return Err("unbalanced detection object".to_string());
                }
                let inner = &text[inner_start..j];
                out.push(ExpectedDetection {
                    label: extract_str(inner, "\"label\"")?,
                    confidence: extract_f32(inner, "\"confidence\"")?,
                    x: extract_f32(inner, "\"x\"")?,
                    y: extract_f32(inner, "\"y\"")?,
                    width: extract_f32(inner, "\"width\"")?,
                    height: extract_f32(inner, "\"height\"")?,
                });
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    Ok(out)
}

fn extract_f32(text: &str, key: &str) -> Result<f32, String> {
    let key_start = text.find(key).ok_or_else(|| format!("missing {key}"))?;
    let colon = text[key_start..]
        .find(':')
        .map(|off| key_start + off + 1)
        .ok_or_else(|| format!("no : after {key}"))?;
    let rest = text[colon..].trim_start();
    let end = rest
        .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
        .unwrap_or(rest.len());
    let slice = &rest[..end];
    slice
        .parse::<f32>()
        .map_err(|e| format!("f32 parse: {e} on {slice}"))
}

fn extract_str(text: &str, key: &str) -> Result<String, String> {
    let key_start = text.find(key).ok_or_else(|| format!("missing {key}"))?;
    let colon = text[key_start..]
        .find(':')
        .map(|off| key_start + off + 1)
        .ok_or_else(|| format!("no : after {key}"))?;
    let rest = text[colon..].trim_start();
    let mut chars = rest.char_indices();
    let (_, first) = chars
        .next()
        .ok_or_else(|| format!("empty {key} value"))?;
    if first != '"' {
        return Err(format!("{key} value doesn't open with a quote"));
    }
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
                None => return Err(format!("unterminated escape in {key}")),
            },
            c => out.push(c),
        }
    }
    Err(format!("unterminated {key} string"))
}
