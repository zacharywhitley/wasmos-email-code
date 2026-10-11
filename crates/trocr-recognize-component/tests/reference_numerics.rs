//! Numerics-validation harness for `trocr-recognize-component`.
//!
//! Iterates every fixture under `tests/fixtures/`, drives each stage
//! of the guest pipeline against the fixture's committed input, and
//! asserts numerical parity with the JSON references
//! `scripts/compute_reference.py` produced.
//!
//! The harness is a **soft-gate**: skips gracefully with a
//! `println!` explaining what's needed when a fixture is missing or
//! partial.  Each stage's assertion runs only if its fixture file
//! is present, so a "preprocess-only" fixture (like the committed
//! `synthetic-4x4`) still exercises stage 1 while a fully-populated
//! HF-bundle fixture exercises the full pipeline.
//!
//! Structure per fixture directory (all optional except the two
//! that gate discovery):
//!
//!     tests/fixtures/<name>/
//!       input_image.png       (verbatim bytes the fixture pipeline read)      REQUIRED for discovery
//!       preprocess.json       {"shape": [1, 3, H, W], "pixel_values": [...]}  REQUIRED for discovery
//!       greedy_tokens.json    {"decoder_start_token_id": ..., "eos_token_id": ...,
//!                              "vocab_size": ..., "tokens": [...],
//!                              "text": "..."}                                  optional
//!       decoder_logits.json   {"vocab_size": ...,
//!                              "per_step_last_logits": [[f32,...], ...]}       optional
//!
//! Stage coverage:
//!
//!   1. preprocess (this file, always runs when fixture is discovered)
//!   2. greedy_decode against recorded logits (runs when
//!      `greedy_tokens.json` + `decoder_logits.json` are BOTH present)
//!   3. encoder pass + detokenize — needs the composed ONNX model
//!      running in-process; that lives in trocr-composed-host's own
//!      test tree.

use std::fs;
use std::path::{Path, PathBuf};

use trocr_recognize_component::config::PreprocessorConfig;
use trocr_recognize_component::decoder::{greedy_decode, NoCancel};
use trocr_recognize_component::decoder::test_support::RecordedDecoderStep;
use trocr_recognize_component::preprocess::{self, ImageFormat};

/// Default absolute tolerance for preprocess numerics.  Bilinear
/// matches PIL's pixel-center convention exactly; deviations at
/// 1e-4 signal a real bug in the resize or normalize path.
///
/// A per-fixture `tolerance.json` (`{"preprocess": <f32>}`) can
/// override this — the bicubic path (DeiT-based TrOCR variants,
/// `resample: 3`) is one such case: Pillow's bicubic uses an
/// integer-coefficient variant that diverges from pure Keys'
/// bicubic (a=-0.5) by up to ~5% per pixel in soft-edge regions.
/// Our Rust bicubic (and the `image` crate's `CatmullRom` +
/// `Lanczos3`) all match Keys' exactly, so the divergence is
/// Pillow-specific, not a bug on our side.  Encoder-side argmax
/// robustness absorbs the residual — the stage-2 greedy replay
/// still validates the decode-loop shape independently.
const DEFAULT_PREPROCESS_TOLERANCE: f32 = 1e-4;

#[test]
fn every_committed_fixture_matches_python_reference() {
    let fixtures_dir = fixtures_dir();
    let fixtures = collect_fixtures(&fixtures_dir);
    if fixtures.is_empty() {
        println!(
            "no fixtures under {}; skipping.  Commit one via \
             `scripts/compute_reference.py --out {}<name>` to enable \
             end-to-end numerics validation.",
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
        // A fixture must have at least the input image and the
        // preprocess reference to be usable.
        if !path.join("input_image.png").exists()
            || !path.join("preprocess.json").exists()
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

/// One fixture's assertion pass.  Returns `Err(String)` on any
/// parse or numeric mismatch so the driver can print all failing
/// fixtures instead of stopping at the first.
fn run_fixture(fixture: &Fixture) -> Result<(), String> {
    // Stage 1: preprocess (always runs on a discovered fixture).
    assert_preprocess(fixture)?;
    // Stage 2: decoder-loop replay (runs when the fixture ships
    // decoder_logits.json + greedy_tokens.json).  Missing files
    // fall through silently — the fixture is treated as a
    // preprocess-only reference.
    assert_greedy_replay(fixture)?;
    Ok(())
}

fn assert_preprocess(fixture: &Fixture) -> Result<(), String> {
    let image_bytes = fs::read(fixture.dir.join("input_image.png"))
        .map_err(|e| format!("read input_image.png: {e}"))?;
    let expected = parse_preprocess_json(&fs::read_to_string(fixture.dir.join("preprocess.json"))
        .map_err(|e| format!("read preprocess.json: {e}"))?)?;

    // Prefer the fixture's own `preprocessor_config.json` when the
    // Python generator copied one alongside the fixture — that
    // carries the model-specific `resample` (BILINEAR vs BICUBIC),
    // mean/std, and size the actual bundle declared.  Fall back to
    // inferring TrOCR-family defaults from just the expected
    // tensor's shape when the file is absent (older fixtures like
    // synthetic-4x4 that hand-computed the reference).
    let preproc_path = fixture.dir.join("preprocessor_config.json");
    let cfg = if preproc_path.exists() {
        let bytes = fs::read(&preproc_path)
            .map_err(|e| format!("read preprocessor_config.json: {e}"))?;
        trocr_recognize_component::config::parse(&bytes).ok_or_else(|| {
            "preprocessor_config.json failed to parse".to_string()
        })?
    } else {
        infer_preprocessor_config_from_shape(&expected.shape)?
    };

    let actual = preprocess::run(&image_bytes, ImageFormat::Png, &cfg).map_err(|e| {
        format!("preprocess::run: {e}")
    })?;

    if actual.pixel_values.len() != expected.pixel_values.len() {
        return Err(format!(
            "pixel_values length mismatch: rust={} python={}",
            actual.pixel_values.len(),
            expected.pixel_values.len()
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
///
/// The file is optional — used only for fixtures whose Python
/// reference legitimately diverges from ours (see the docstring on
/// `DEFAULT_PREPROCESS_TOLERANCE` for the Pillow-bicubic case).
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

/// Feed the fixture's recorded per-step logits back through
/// `greedy_decode` via a mock `DecoderStep` that plays the pre-
/// recorded stream in order.  Asserts the resulting token
/// sequence matches Python's greedy output exactly — validates
/// the argmax + EOS + max-len termination logic against real
/// model output rather than the pure-synthetic logits the module-
/// level tests use.
fn assert_greedy_replay(fixture: &Fixture) -> Result<(), String> {
    let logits_path = fixture.dir.join("decoder_logits.json");
    let tokens_path = fixture.dir.join("greedy_tokens.json");
    if !logits_path.exists() || !tokens_path.exists() {
        // Preprocess-only fixture; nothing to replay.  Not an error.
        return Ok(());
    }
    let logits_text =
        fs::read_to_string(&logits_path).map_err(|e| format!("read decoder_logits.json: {e}"))?;
    let tokens_text =
        fs::read_to_string(&tokens_path).map_err(|e| format!("read greedy_tokens.json: {e}"))?;
    let recorded = parse_decoder_logits(&logits_text)?;
    let (start, eos, max_len, tokens_expected, vocab_expected) =
        parse_greedy_tokens(&tokens_text)?;
    if recorded.vocab != vocab_expected {
        return Err(format!(
            "vocab_size disagrees between decoder_logits.json ({}) and \
             greedy_tokens.json ({})",
            recorded.vocab, vocab_expected
        ));
    }

    let prefix: [i64; 1] = [start];
    let step = RecordedDecoderStep::new(recorded.vocab, recorded.per_step_last_logits);
    let tokens_actual = greedy_decode(&prefix, eos, max_len, step, &NoCancel).map_err(|e| {
        format!("greedy_decode replay failed: {e}")
    })?;

    if tokens_actual != tokens_expected {
        return Err(format!(
            "greedy_decode token sequence disagrees with Python reference:\n  \
             rust:   {tokens_actual:?}\n  python: {tokens_expected:?}"
        ));
    }
    Ok(())
}

// `RecordedDecoderStep` + `NoCancel` are shared helpers imported
// from `cognition_greedy_decoder::test_support` (and re-exported
// via the crate's `decoder` alias) — see the imports at the top
// of this file.

struct PreprocessRef {
    shape: Vec<u32>,
    pixel_values: Vec<f32>,
}

/// Minimal JSON parser: pulls `shape: [ints]` and
/// `pixel_values: [floats]` off the top-level object.  Doesn't pull
/// in serde_json to keep the dev-dep surface small — the shape is
/// stable enough that a hand-written scanner is safe.
fn parse_preprocess_json(text: &str) -> Result<PreprocessRef, String> {
    let shape = extract_int_array(text, "\"shape\"")?
        .into_iter()
        .map(|v| {
            v.parse::<u32>()
                .map_err(|e| format!("shape[] parse: {e} on {v}"))
        })
        .collect::<Result<Vec<u32>, _>>()?;
    let pixel_values = extract_float_array(text, "\"pixel_values\"")?;
    Ok(PreprocessRef {
        shape,
        pixel_values,
    })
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
                Some(
                    t.parse::<f32>()
                        .map_err(|e| format!("float parse: {e} on {t}")),
                )
            }
        })
        .collect()
}

/// Locate `key: [ ... ]` — return the byte offsets of the opening
/// `[` and closing `]`.  Doesn't handle nested arrays; the JSON
/// schema `compute_reference.py` emits has no nested arrays in
/// the top-level object.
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

struct RecordedLogits {
    vocab: usize,
    per_step_last_logits: Vec<Vec<f32>>,
}

/// Parse `decoder_logits.json` — expects
/// `{"vocab_size": <int>, "per_step_last_logits": [[<f32>...], ...]}`.
/// Deliberately avoids serde_json to keep the dev-dep surface small.
///
/// Locates the outer `[` for `per_step_last_logits`, then scans the
/// body for balanced inner `[...]` slices — `find_array_span`'s
/// first-`]` heuristic doesn't handle the nested shape, so this
/// walks the string with a depth counter.
fn parse_decoder_logits(text: &str) -> Result<RecordedLogits, String> {
    let vocab = extract_scalar_int(text, "\"vocab_size\"")?;
    // Find the outer '[' opening per_step_last_logits.
    let key_start = text
        .find("\"per_step_last_logits\"")
        .ok_or_else(|| "missing per_step_last_logits".to_string())?;
    let outer_open = text[key_start..]
        .find('[')
        .map(|off| key_start + off)
        .ok_or_else(|| "no [ after per_step_last_logits".to_string())?;
    let bytes = text.as_bytes();
    let mut per_step: Vec<Vec<f32>> = Vec::new();
    let mut i = outer_open + 1;
    while i < bytes.len() {
        match bytes[i] {
            b']' => break, // end of outer array
            b'[' => {
                // Find the matching ']' at depth 1.
                let inner_start = i + 1;
                let mut j = inner_start;
                while j < bytes.len() && bytes[j] != b']' {
                    j += 1;
                }
                if j == bytes.len() {
                    return Err("unbalanced inner array".to_string());
                }
                let inner = &text[inner_start..j];
                let row: Vec<f32> = inner
                    .split(',')
                    .filter_map(|s| {
                        let t = s.trim();
                        if t.is_empty() {
                            None
                        } else {
                            Some(
                                t.parse::<f32>()
                                    .map_err(|e| format!("float parse: {e} on {t}")),
                            )
                        }
                    })
                    .collect::<Result<Vec<f32>, _>>()?;
                per_step.push(row);
                i = j + 1;
            }
            _ => i += 1,
        }
    }
    Ok(RecordedLogits {
        vocab: vocab as usize,
        per_step_last_logits: per_step,
    })
}

/// Parse `greedy_tokens.json` — returns
/// `(decoder_start, eos, max_length, tokens, vocab_size)`.
fn parse_greedy_tokens(text: &str) -> Result<(i64, i64, usize, Vec<i64>, usize), String> {
    let start = extract_scalar_int(text, "\"decoder_start_token_id\"")?;
    let eos = extract_scalar_int(text, "\"eos_token_id\"")?;
    let max_len = extract_scalar_int(text, "\"max_length\"")?;
    let vocab = extract_scalar_int(text, "\"vocab_size\"")?;
    let tokens = extract_int_array(text, "\"tokens\"")?
        .into_iter()
        .map(|v| {
            v.parse::<i64>()
                .map_err(|e| format!("tokens[] parse: {e} on {v}"))
        })
        .collect::<Result<Vec<i64>, _>>()?;
    Ok((start, eos, max_len as usize, tokens, vocab as usize))
}

/// Extract a scalar integer value for `"key": <int>`.  Accepts
/// signed integers; used for `eos_token_id: -1` on some HF configs.
fn extract_scalar_int(text: &str, key: &str) -> Result<i64, String> {
    let key_start = text.find(key).ok_or_else(|| format!("missing {key}"))?;
    let colon = text[key_start..]
        .find(':')
        .map(|off| key_start + off + 1)
        .ok_or_else(|| format!("no : after {key}"))?;
    // Skip whitespace, then read the integer up to the next
    // delimiter (`,`, `}`, whitespace).
    let rest = text[colon..].trim_start();
    let end = rest
        .find(|c: char| c == ',' || c == '}' || c.is_whitespace())
        .unwrap_or(rest.len());
    let slice = &rest[..end];
    slice
        .parse::<i64>()
        .map_err(|e| format!("scalar-int parse: {e} on {slice}"))
}

/// Recover a `PreprocessorConfig` from the fixture's declared output
/// shape.  Fixture shape is `[1, 3, H, W]`; the mean/std default to
/// TrOCR's `[0.5, 0.5, 0.5]` per-channel.  A future fixture whose
/// model uses ImageNet stats (Donut / Nougat) will need to ship its
/// own config sidecar; the harness reads it back through a similar
/// path.
fn infer_preprocessor_config_from_shape(shape: &[u32]) -> Result<PreprocessorConfig, String> {
    if shape.len() != 4 {
        return Err(format!(
            "expected preprocess shape rank 4, got {} ({:?})",
            shape.len(),
            shape
        ));
    }
    if shape[0] != 1 || shape[1] != 3 {
        return Err(format!(
            "expected preprocess shape [1, 3, H, W]; got {:?}",
            shape
        ));
    }
    Ok(PreprocessorConfig {
        height: shape[2],
        width: shape[3],
        image_mean: PreprocessorConfig::TROCR_DEFAULT.image_mean,
        image_std: PreprocessorConfig::TROCR_DEFAULT.image_std,
        resample: PreprocessorConfig::TROCR_DEFAULT.resample,
    })
}
