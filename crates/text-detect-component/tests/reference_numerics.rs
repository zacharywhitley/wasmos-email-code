//! Numerics-validation harness for `text-detect-component`.
//!
//! Iterates every fixture under `tests/fixtures/`, drives each
//! stage of the guest pipeline against the fixture's committed
//! inputs, and asserts numerical parity with JSON references
//! `scripts/compute_reference.py` produced.
//!
//! Structural sibling of `trocr-recognize-component`'s harness at
//! `crates/trocr-recognize-component/tests/reference_numerics.rs`.
//! Same soft-gate discipline: skips gracefully (with `println!`)
//! when a fixture directory is missing or a stage's inputs aren't
//! present, so `cargo test -p text-detect-component` stays green
//! on a fresh clone and turns on assertions the moment an
//! operator commits their first CRAFT bundle fixture.
//!
//! Layout per fixture directory (all files optional except each
//! stage's gate pair):
//!
//!     tests/fixtures/<name>/
//!       input_image.png             verbatim bytes                    stage-1 gate
//!       preprocess.json             {"shape": [1, 3, H, W],
//!                                    "pixel_values": [...]}           stage-1 gate
//!       preprocessor_config.json    HF-style overrides                 optional
//!       tolerance.json              {"preprocess": <f32>}              optional
//!       heatmaps.json               {"width": W, "height": H,
//!                                    "region": [...],
//!                                    "affinity": [...]}                stage-2 gate
//!       postprocess.json            {"text_threshold": ...,
//!                                    "low_text": ..., "link_threshold": ...,
//!                                    "min_area": ...,
//!                                    "boxes": [{x,y,width,height,score}...]}
//!                                                                      stage-2 gate
//!
//! Stage coverage:
//!
//!   1. **Preprocess** — decode image + resize + normalize + CHW.
//!      Gate: `input_image.png` + `preprocess.json`.  Asserts every
//!      pixel value matches Python's within tolerance
//!      ([`DEFAULT_PREPROCESS_TOLERANCE`], overridable per fixture).
//!
//!   2. **Postprocess** — CRAFT region + affinity heatmap →
//!      union-find → HeatmapBox list.  Gate: `heatmaps.json` +
//!      `postprocess.json`.  Independent of stage 1 — the heatmap
//!      inputs are the *outputs* of the encoder, which lives
//!      behind the tegmentum:ai/inference seam.  Asserts the
//!      returned boxes (x, y, width, height, score) match
//!      Python's exactly by count + position + area, with score
//!      matching within a small tolerance.
//!
//!   3. **Full pipeline** — encoder pass + preprocess + postprocess
//!      end-to-end.  Requires the composed CRAFT wasm running
//!      in-process; that lives in `crates/text-detect-composed-host/`
//!      once we scaffold it.  Not exercised here.

use std::fs;
use std::path::{Path, PathBuf};

use text_detect_component::config::PreprocessorConfig;
use text_detect_component::postprocess::{self, HeatmapBox, PostprocessConfig};
use text_detect_component::preprocess::{self, ImageFormat};

/// Default absolute tolerance for preprocess numerics.  Rust
/// bilinear + VGG-ImageNet normalize match Python's f32 exactly
/// modulo float rounding; deviations at 1e-4 signal a real bug.
///
/// Overridable per fixture via `tolerance.json` (`{"preprocess":
/// <f32>}`) — Pillow's bicubic path has a documented ~5% pixel
/// divergence from Keys' bicubic in soft-edge regions.  See the
/// docstring on
/// `trocr-recognize-component::tests::reference_numerics::DEFAULT_PREPROCESS_TOLERANCE`
/// for the historical incident + the memory note
/// [[pillow_bicubic_divergence]].
const DEFAULT_PREPROCESS_TOLERANCE: f32 = 1e-4;

/// Tolerance for a per-box heatmap `score` — the postprocess
/// max-pooling over a component is deterministic given the
/// heatmap bytes, so we lock this tight.
const HEATMAP_SCORE_TOLERANCE: f32 = 1e-5;

#[test]
fn every_committed_fixture_matches_python_reference() {
    let fixtures_dir = fixtures_dir();
    let fixtures = collect_fixtures(&fixtures_dir);
    if fixtures.is_empty() {
        println!(
            "no fixtures under {}; skipping.  Commit one via \
             `scripts/compute_reference.py --model <local craft dir> \
             --image <page.png> --out {}<name>` to enable end-to-end \
             numerics validation.",
            fixtures_dir.display(),
            fixtures_dir.display(),
        );
        return;
    }
    let mut failed_names: Vec<String> = Vec::new();
    for fixture in &fixtures {
        match run_fixture(fixture) {
            Ok(()) => println!("[ok] fixture {}", fixture.name),
            Err(e) => {
                eprintln!("[FAIL] fixture {}: {e}", fixture.name);
                failed_names.push(fixture.name.clone());
            }
        }
    }
    assert!(
        failed_names.is_empty(),
        "reference-numerics fixtures failed: {:?}",
        failed_names,
    );
}

struct Fixture {
    name: String,
    dir: PathBuf,
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

/// Discover fixtures — a directory qualifies if it holds either
/// the stage-1 gate pair OR the stage-2 gate pair.  A fixture
/// missing both entirely is skipped (probably an in-progress
/// directory).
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
        let stage1_present =
            path.join("input_image.png").exists() && path.join("preprocess.json").exists();
        let stage2_present =
            path.join("heatmaps.json").exists() && path.join("postprocess.json").exists();
        if !stage1_present && !stage2_present {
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

fn run_fixture(fixture: &Fixture) -> Result<(), String> {
    assert_preprocess(fixture)?;
    assert_postprocess(fixture)?;
    Ok(())
}

// ── Stage 1: preprocess ───────────────────────────────────────────────

fn assert_preprocess(fixture: &Fixture) -> Result<(), String> {
    let image_path = fixture.dir.join("input_image.png");
    let ref_path = fixture.dir.join("preprocess.json");
    if !image_path.exists() || !ref_path.exists() {
        return Ok(());
    }
    let image_bytes =
        fs::read(&image_path).map_err(|e| format!("read input_image.png: {e}"))?;
    let expected = parse_preprocess_json(
        &fs::read_to_string(&ref_path).map_err(|e| format!("read preprocess.json: {e}"))?,
    )?;

    // Prefer the fixture's own `preprocessor_config.json` when the
    // Python generator copied one alongside the fixture — that
    // carries the bundle's declared max_side_length / mag_ratio /
    // mean / std.  Fall back to `PreprocessorConfig::CRAFT_DEFAULT`
    // when the file is absent (older/synthetic fixtures that
    // hand-computed the reference).
    let preproc_path = fixture.dir.join("preprocessor_config.json");
    let cfg = if preproc_path.exists() {
        let bytes =
            fs::read(&preproc_path).map_err(|e| format!("read preprocessor_config.json: {e}"))?;
        text_detect_component::config::parse(&bytes)
            .ok_or_else(|| "preprocessor_config.json failed to parse".to_string())?
    } else {
        PreprocessorConfig::CRAFT_DEFAULT
    };

    let actual = preprocess::run(&image_bytes, ImageFormat::Png, &cfg)
        .map_err(|e| format!("preprocess::run: {e}"))?;

    // Shape check first — a rank/dim mismatch surfaces earlier
    // than an element-wise loop that would happily walk off the
    // end of the shorter tensor.
    let expected_len = expected.shape.iter().copied().product::<u32>() as usize;
    if expected.pixel_values.len() != expected_len {
        return Err(format!(
            "preprocess.json inconsistent: shape prod {} != pixel_values len {}",
            expected_len,
            expected.pixel_values.len()
        ));
    }
    if actual.pixel_values.len() != expected.pixel_values.len() {
        return Err(format!(
            "pixel_values length mismatch: rust={} (target={}x{}) python={} (shape={:?})",
            actual.pixel_values.len(),
            actual.target_h,
            actual.target_w,
            expected.pixel_values.len(),
            expected.shape,
        ));
    }
    let (max_err, max_err_idx) = actual
        .pixel_values
        .iter()
        .zip(expected.pixel_values.iter())
        .enumerate()
        .map(|(i, (a, b))| (i, (a - b).abs()))
        .fold((0.0f32, 0usize), |(best_err, best_i), (i, err)| {
            if err > best_err {
                (err, i)
            } else {
                (best_err, best_i)
            }
        });
    let tolerance = load_tolerance(fixture)?;
    if max_err > tolerance {
        return Err(format!(
            "preprocess numerics exceed tolerance: max |Δ| = {max_err:.6} at index \
             {max_err_idx} (rust={:.6}, python={:.6}, tolerance={tolerance:.6})",
            actual.pixel_values[max_err_idx], expected.pixel_values[max_err_idx],
        ));
    }
    Ok(())
}

/// Read the per-fixture preprocess tolerance from
/// `<fixture>/tolerance.json` if present, else fall back to
/// [`DEFAULT_PREPROCESS_TOLERANCE`].  Schema:
///
///     {"preprocess": 0.02}
fn load_tolerance(fixture: &Fixture) -> Result<f32, String> {
    let path = fixture.dir.join("tolerance.json");
    if !path.exists() {
        return Ok(DEFAULT_PREPROCESS_TOLERANCE);
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("read tolerance.json: {e}"))?;
    let key = "\"preprocess\"";
    let Some(key_start) = text.find(key) else {
        return Ok(DEFAULT_PREPROCESS_TOLERANCE);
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
        .map_err(|e| format!("tolerance parse: {e} on {slice}"))
}

// ── Stage 2: postprocess ──────────────────────────────────────────────

fn assert_postprocess(fixture: &Fixture) -> Result<(), String> {
    let heatmaps_path = fixture.dir.join("heatmaps.json");
    let ref_path = fixture.dir.join("postprocess.json");
    if !heatmaps_path.exists() || !ref_path.exists() {
        return Ok(());
    }
    let heatmaps = parse_heatmaps_json(
        &fs::read_to_string(&heatmaps_path).map_err(|e| format!("read heatmaps.json: {e}"))?,
    )?;
    let expected = parse_postprocess_json(
        &fs::read_to_string(&ref_path).map_err(|e| format!("read postprocess.json: {e}"))?,
    )?;

    if heatmaps.region.len() != heatmaps.affinity.len() {
        return Err(format!(
            "heatmaps.json region/affinity length mismatch: {} vs {}",
            heatmaps.region.len(),
            heatmaps.affinity.len()
        ));
    }
    let hw = (heatmaps.width as usize) * (heatmaps.height as usize);
    if heatmaps.region.len() != hw {
        return Err(format!(
            "heatmaps.json region length ({}) != width * height ({} = {} * {})",
            heatmaps.region.len(),
            hw,
            heatmaps.width,
            heatmaps.height
        ));
    }

    let cfg = expected.config;
    let boxes = postprocess::postprocess(
        &heatmaps.region,
        &heatmaps.affinity,
        heatmaps.width,
        heatmaps.height,
        &cfg,
    );

    // Reference ordering isn't part of the contract (postprocess
    // walks the pixel grid row-major; Python may sort differently),
    // so match by sorted `(min_x, min_y, width, height)` key.
    let mut got: Vec<HeatmapBox> = boxes;
    let mut want: Vec<HeatmapBox> = expected.boxes;
    got.sort_by_key(box_sort_key);
    want.sort_by_key(box_sort_key);

    if got.len() != want.len() {
        return Err(format!(
            "postprocess box count mismatch: rust={} python={} (rust: {:?}; python: {:?})",
            got.len(),
            want.len(),
            got,
            want
        ));
    }
    for (i, (g, w)) in got.iter().zip(want.iter()).enumerate() {
        if g.x != w.x || g.y != w.y || g.width != w.width || g.height != w.height {
            return Err(format!(
                "postprocess box[{i}] bbox mismatch: rust=({},{},{}x{}) python=({},{},{}x{})",
                g.x, g.y, g.width, g.height, w.x, w.y, w.width, w.height
            ));
        }
        let score_err = (g.score - w.score).abs();
        if score_err > HEATMAP_SCORE_TOLERANCE {
            return Err(format!(
                "postprocess box[{i}] score mismatch: rust={:.6} python={:.6} (Δ={:.6} > {:.6})",
                g.score, w.score, score_err, HEATMAP_SCORE_TOLERANCE,
            ));
        }
    }
    Ok(())
}

fn box_sort_key(b: &HeatmapBox) -> (u32, u32, u32, u32) {
    (b.y, b.x, b.height, b.width)
}

// ── JSON parsing (hand-rolled to keep dev-dep surface small) ──────────
//
// Matches the pattern trocr-recognize-component's harness uses at
// crates/trocr-recognize-component/tests/reference_numerics.rs.
// serde_json is already a runtime dep of this crate; we hand-parse
// only to keep the harness self-contained and easy to reason about.

struct PreprocessRef {
    shape: Vec<u32>,
    pixel_values: Vec<f32>,
}

fn parse_preprocess_json(text: &str) -> Result<PreprocessRef, String> {
    let shape = extract_int_array(text, "\"shape\"")?
        .into_iter()
        .map(|v| v.parse::<u32>().map_err(|e| format!("shape[] parse: {e} on {v}")))
        .collect::<Result<Vec<u32>, _>>()?;
    let pixel_values = extract_float_array(text, "\"pixel_values\"")?;
    Ok(PreprocessRef { shape, pixel_values })
}

struct HeatmapsRef {
    width: u32,
    height: u32,
    region: Vec<f32>,
    affinity: Vec<f32>,
}

fn parse_heatmaps_json(text: &str) -> Result<HeatmapsRef, String> {
    let width = extract_scalar_u32(text, "\"width\"")?;
    let height = extract_scalar_u32(text, "\"height\"")?;
    let region = extract_float_array(text, "\"region\"")?;
    let affinity = extract_float_array(text, "\"affinity\"")?;
    Ok(HeatmapsRef { width, height, region, affinity })
}

struct PostprocessRef {
    config: PostprocessConfig,
    boxes: Vec<HeatmapBox>,
}

fn parse_postprocess_json(text: &str) -> Result<PostprocessRef, String> {
    let cfg = PostprocessConfig {
        text_threshold: extract_scalar_f32(text, "\"text_threshold\"")
            .unwrap_or(PostprocessConfig::CRAFT_DEFAULT.text_threshold),
        low_text: extract_scalar_f32(text, "\"low_text\"")
            .unwrap_or(PostprocessConfig::CRAFT_DEFAULT.low_text),
        link_threshold: extract_scalar_f32(text, "\"link_threshold\"")
            .unwrap_or(PostprocessConfig::CRAFT_DEFAULT.link_threshold),
        min_area: extract_scalar_u32(text, "\"min_area\"")
            .unwrap_or(PostprocessConfig::CRAFT_DEFAULT.min_area),
    };
    let boxes = parse_boxes_array(text)?;
    Ok(PostprocessRef { config: cfg, boxes })
}

fn parse_boxes_array(text: &str) -> Result<Vec<HeatmapBox>, String> {
    // Locate the outer `[` opening the boxes array, then walk the
    // body picking up balanced `{...}` objects.  Same depth-scan
    // pattern trocr's per_step_last_logits parse uses.
    let key = "\"boxes\"";
    let key_start = text.find(key).ok_or_else(|| format!("missing {key}"))?;
    let outer_open = text[key_start..]
        .find('[')
        .map(|off| key_start + off)
        .ok_or_else(|| format!("no [ after {key}"))?;
    let bytes = text.as_bytes();
    let mut out: Vec<HeatmapBox> = Vec::new();
    let mut i = outer_open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b']' => break,
            b'{' => {
                // Find matching '}' — inner objects are flat, so a
                // simple scan suffices.
                let inner_start = i + 1;
                let mut j = inner_start;
                while j < bytes.len() && bytes[j] != b'}' {
                    j += 1;
                }
                if j == bytes.len() {
                    return Err("unbalanced box object".to_string());
                }
                let inner = &text[inner_start..j];
                let x = extract_scalar_u32(inner, "\"x\"")?;
                let y = extract_scalar_u32(inner, "\"y\"")?;
                let width = extract_scalar_u32(inner, "\"width\"")?;
                let height = extract_scalar_u32(inner, "\"height\"")?;
                let score = extract_scalar_f32(inner, "\"score\"")?;
                out.push(HeatmapBox { x, y, width, height, score });
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    Ok(out)
}

fn extract_int_array(text: &str, key: &str) -> Result<Vec<String>, String> {
    let (from, to) = find_array_span(text, key)?;
    Ok(text[from + 1..to]
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect())
}

fn extract_float_array(text: &str, key: &str) -> Result<Vec<f32>, String> {
    let (from, to) = find_array_span(text, key)?;
    text[from + 1..to]
        .split(',')
        .filter_map(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.parse::<f32>().map_err(|e| format!("float parse: {e} on {t}")))
            }
        })
        .collect()
}

fn find_array_span(text: &str, key: &str) -> Result<(usize, usize), String> {
    let key_start = text.find(key).ok_or_else(|| format!("missing {key}"))?;
    let arr_start = text[key_start..]
        .find('[')
        .map(|off| key_start + off)
        .ok_or_else(|| format!("no [ after {key}"))?;
    let arr_end = text[arr_start..]
        .find(']')
        .map(|off| arr_start + off)
        .ok_or_else(|| format!("no ] after {key}"))?;
    Ok((arr_start, arr_end))
}

fn extract_scalar_f32(text: &str, key: &str) -> Result<f32, String> {
    let slice = extract_scalar_slice(text, key)?;
    slice
        .parse::<f32>()
        .map_err(|e| format!("scalar-f32 parse: {e} on {slice}"))
}

fn extract_scalar_u32(text: &str, key: &str) -> Result<u32, String> {
    let slice = extract_scalar_slice(text, key)?;
    slice
        .parse::<u32>()
        .map_err(|e| format!("scalar-u32 parse: {e} on {slice}"))
}

fn extract_scalar_slice<'a>(text: &'a str, key: &str) -> Result<&'a str, String> {
    let key_start = text.find(key).ok_or_else(|| format!("missing {key}"))?;
    let colon = text[key_start..]
        .find(':')
        .map(|off| key_start + off + 1)
        .ok_or_else(|| format!("no : after {key}"))?;
    let rest = text[colon..].trim_start();
    let end = rest
        .find(|c: char| c == ',' || c == '}' || c == ']' || c.is_whitespace())
        .unwrap_or(rest.len());
    Ok(&rest[..end])
}
