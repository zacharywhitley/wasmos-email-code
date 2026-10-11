// synthesize(): the semantic-component side of Inflect TTS. Every stage
// tagged "semantic" in docs/milestone-2-decomposition.md §4 runs in here.
// Tensor-shaped calls (model loading, encoder + decoder graph execution)
// cross the generic tegmentum:ai/inference seam. Phonemization still
// crosses the temporary tegmentum:inflect/phonemizer import (renamed from
// internal:inflect/phonemizer in Milestone 7 for WasmOS compatibility;
// Milestone 4.6 will eliminate the import entirely).
//
// Direct ancestor of this pipeline is inference-nodejs/run.js:112-201.
// Anything that looks unfamiliar there and here probably shouldn't be —
// they're expected to stay in lock-step. The Milestone 5 rewrite kept
// the pipeline math identical; only the tensor plumbing across the
// inference boundary changed.

#[allow(warnings)]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "inflect",
        path: "../../wit",
        generate_all,
    });
}

pub mod audio;
pub mod config;
pub mod phonemes;
pub mod text;

// -- WasmOS provider-manifest custom section ---------------------------
// ADR-0001 (Decided #3): WasmOS's resolver reads a `wasmos-provider-manifest`
// blob from whichever carrier a component ships it in. For a `.wasm`
// component that carrier is a Wasm custom section named
// `wasmos-provider-manifest`. `#[link_section]` on the wasm32 target
// places `static` bytes verbatim into a Wasm custom section whose name is
// the section name; `#[used]` blocks dead-code elimination.
//
// The bytes are the byte-for-byte contents of `provider-manifest.json`
// at the crate root, which is the human-editable ground truth.
//
// Gated on `target_family = "wasm"` because `link_section` on macOS / ELF
// hosts wants a segment,section pair; the custom-section semantics only
// apply on the wasm target. Native `cargo test` builds don't need it.
// Pattern mirrors crates/adapter-wasmtime/src/lib.rs in the WasmOS repo.
#[cfg(target_family = "wasm")]
#[used]
#[link_section = "wasmos-provider-manifest"]
static PROVIDER_MANIFEST: [u8; include_bytes!("../provider-manifest.json").len()] =
    *include_bytes!("../provider-manifest.json");

use bindings::exports::tegmentum::ai::speech::{Audio, Guest, SpeechError, SynthesisOptions};
use bindings::tegmentum::inflect::phonemizer as ph;
use bindings::tegmentum::ai::inference::{
    self as inf, InferenceError, NamedTensor, Tensor, TensorData,
};

struct Component;

// Default synthesis-options value for `speed`. Matches the Node CLI at
// inference-nodejs/run.js:175 when the caller passes None. Speed is a
// pure caller-side hyperparameter (it becomes `length_scale = 1/speed`),
// not a knob the model author would override, so it stays a constant.
const DEFAULT_SPEED: f32 = 1.0;

// Fallbacks for the `variation` and `seed` synthesis-options, used only
// when the model bundle ships no manifest.json (or the manifest's
// `domain.provider-parameters` list lacks the corresponding slot).
// Manifest-driven bundles supply these via
// `domain.provider-parameters[?name="variation"|"seed"].default` — see
// docs/model-manifest-schema.md and the reads at the fetch site below.
// Verbatim from inference-nodejs/run.js:175.
const DEFAULT_VARIATION_FALLBACK: f32 = 0.667;
const DEFAULT_SEED_FALLBACK: u64 = 0;

// The 5 ms edge fade at chunk boundaries. Matches
// inference-nodejs/run.js:96 (`edgeFade(waveform, sampleRate, 5.0)`).
const EDGE_FADE_MS: f32 = 5.0;

// Splitter budget in characters. Matches inference-nodejs/run.js:68.
const SPLIT_LIMIT_CHARS: usize = 280;

// Fallback for the optional `noise_scale_w` encoder input, used only
// when the model bundle ships no manifest.json (or the manifest's
// slot lacks a default). Manifest-driven bundles supply this via
// `graphs.encoder.inputs[?name="noise_scale_w"].default` — see
// docs/model-manifest-schema.md and the read at the fetch site below.
// Verbatim from inference-nodejs/run.js:153.
const NOISE_SCALE_W_FALLBACK: f32 = 0.8;

// Milestone 5 hardcodes the model name. Milestone 7's WasmOS artifact
// service is the natural place for real model selection.
const MODEL_NAME: &str = "inflect-nano";

impl Guest for Component {
    fn synthesize(
        text: String,
        options: Option<SynthesisOptions>,
    ) -> Result<Audio, SpeechError> {
        synthesize_impl(&text, options.as_ref())
    }

    /// Chunked-synthesis surface — the WIT method the streaming
    /// speech pipeline plans to route through. Not yet
    /// implemented for the inflect provider; the plain
    /// `synthesize` path is functionally complete and every
    /// caller today reaches it directly.  Returning a single-
    /// element list wrapping `synthesize`'s output preserves the
    /// documented "providers that don't natively chunk return a
    /// single-element list" contract.
    fn synthesize_chunks(
        text: String,
        options: Option<SynthesisOptions>,
    ) -> Result<Vec<Audio>, SpeechError> {
        synthesize_impl(&text, options.as_ref()).map(|audio| vec![audio])
    }
}

fn synthesize_impl(
    raw_text: &str,
    options: Option<&SynthesisOptions>,
) -> Result<Audio, SpeechError> {
    let speed = options.and_then(|o| o.speed).unwrap_or(DEFAULT_SPEED);

    // Full normalization + splitting stays in the component (semantic pipeline).
    let normalized = text::normalize::normalize_text(raw_text);
    if normalized.trim().is_empty() {
        return Err(SpeechError::InvalidInput("empty input".into()));
    }
    let chunks = text::normalize::split_text(&normalized, SPLIT_LIMIT_CHARS);
    if chunks.is_empty() {
        return Err(SpeechError::InvalidInput("empty input".into()));
    }

    let model = inf::load(MODEL_NAME).map_err(|e| {
        SpeechError::InferenceFailed(format!("load({MODEL_NAME}) failed: {}", err_display(&e)))
    })?;

    // Variation + seed defaults come from the bundle's manifest when
    // present, mirroring the noise_scale_w read below. Bundle-shipped
    // defaults win over the historical constants when the caller
    // passes None; a caller-supplied value always wins over both.
    let variation = options.and_then(|o| o.variation).unwrap_or_else(|| {
        read_variation_default_from_manifest(&model).unwrap_or(DEFAULT_VARIATION_FALLBACK)
    });
    let seed = options.and_then(|o| o.seed).unwrap_or_else(|| {
        read_seed_default_from_manifest(&model).unwrap_or(DEFAULT_SEED_FALLBACK)
    });

    // Model config comes back as a JSON blob via metadata; the component
    // parses it with the same code path as Milestone 4's config.rs.
    let config_bytes = model.metadata("config.json").ok_or_else(|| {
        SpeechError::InferenceFailed("model metadata 'config.json' missing".into())
    })?;
    let cfg = config::ModelConfig::from_json(&config_bytes).map_err(|e| {
        SpeechError::InferenceFailed(format!("config.json parse failed: {e}"))
    })?;

    // Whether the encoder accepts noise_scale_w is authoritative from the
    // graph itself, not from config.use_sdp. Matches the JS pattern at
    // inflect.worker.js:141-144.
    let encoder_input_names = model.input_names("encoder");
    let has_noise_scale_w = encoder_input_names
        .iter()
        .any(|n| n == "noise_scale_w");

    // Read the noise_scale_w default from the manifest if present;
    // fall back to the historical constant if the bundle ships no
    // manifest or the manifest lacks a default. This is the FIRST
    // real caller of the manifest surface (see
    // docs/model-manifest-schema.md) — replaces the hardcoded
    // NOISE_SCALE_W constant with a bundle-authoritative value the
    // model author controls. Using metadata("manifest.json") + raw
    // JSON rather than the typed model.manifest() surface because
    // this crate's wit-bindgen bindings pre-date the model-manifest
    // WIT extension; switching to typed access is a follow-up when
    // the bindings get regenerated against the current WIT.
    let noise_scale_w = read_noise_scale_w_from_manifest(&model)
        .unwrap_or(NOISE_SCALE_W_FALLBACK);

    let sample_rate = cfg.sample_rate;
    let inter_channels = cfg.inter_channels as usize;
    let mut pieces: Vec<Vec<f32>> = Vec::with_capacity(chunks.len() * 2);

    for (i, chunk) in chunks.iter().enumerate() {
        // Silence between chunks: length depends on the *previous* chunk's
        // last character. Matches inference-nodejs/run.js:182-185.
        if i > 0 {
            let prev_last = chunks[i - 1].chars().last().unwrap_or(' ');
            let pause_seconds = audio::fade::boundary_pause_seconds(prev_last);
            let gap_len = (sample_rate as f32 * pause_seconds).round() as usize;
            pieces.push(vec![0.0f32; gap_len]);
        }

        // Text -> IPA phonemes -> token ids.
        let phonemes = ph::phonemize(chunk)
            .map_err(|e| SpeechError::InferenceFailed(format!("phonemize failed: {e}")))?;
        let phonemes = phonemes::apply_phoneme_overrides(&phonemes);
        let mut ids = text::symbols::cleaned_text_to_sequence(&phonemes)
            .map_err(|c| SpeechError::InvalidInput(format!("unknown phoneme: {c:?}")))?;
        if cfg.add_blank {
            ids = text::symbols::add_blank_interspersal(ids);
        }
        if ids.is_empty() {
            return Err(SpeechError::InvalidInput("no speakable tokens".into()));
        }

        let tokens_i64: Vec<i64> = ids.iter().map(|&x| x as i64).collect();
        let n_tokens = tokens_i64.len() as u32;
        let lengths_i64: Vec<i64> = vec![ids.len() as i64];

        // Encoder pass. length_scale is 1/speed; noise_scale_w is model-dependent.
        let length_scale = 1.0f32 / speed;

        let mut encoder_inputs: Vec<NamedTensor> = Vec::with_capacity(4);
        encoder_inputs.push(NamedTensor {
            name: "tokens".into(),
            value: Tensor {
                shape: vec![1, n_tokens],
                data: TensorData::Int64(tokens_i64),
            },
        });
        encoder_inputs.push(NamedTensor {
            name: "lengths".into(),
            value: Tensor {
                shape: vec![1],
                data: TensorData::Int64(lengths_i64),
            },
        });
        encoder_inputs.push(NamedTensor {
            name: "length_scale".into(),
            value: Tensor {
                // Scalar tensor: empty shape, one-element data.
                shape: vec![],
                data: TensorData::Float32(vec![length_scale]),
            },
        });
        if has_noise_scale_w {
            encoder_inputs.push(NamedTensor {
                name: "noise_scale_w".into(),
                value: Tensor {
                    shape: vec![],
                    data: TensorData::Float32(vec![noise_scale_w]),
                },
            });
        }

        let encoder_outputs = inf::invoke(&model, "encoder", &encoder_inputs).map_err(|e| {
            SpeechError::InferenceFailed(format!(
                "invoke('encoder') failed: {}",
                err_display(&e)
            ))
        })?;

        let (m_p_expanded, m_shape) = take_f32_by_name(&encoder_outputs, "m_p_expanded")?;
        let (logs_p_expanded, _) = take_f32_by_name(&encoder_outputs, "logs_p_expanded")?;
        let (y_mask, mask_shape) = take_f32_by_name(&encoder_outputs, "y_mask")?;

        // Both m_p_expanded and y_mask carry the frame count in their last
        // shape dim. Reading it back out of the returned tensor's shape
        // replaces the shim's dedicated `frame-count: u32` field.
        let frame_count = *m_shape.last().ok_or_else(|| {
            SpeechError::InferenceFailed(
                "encoder output 'm_p_expanded' has empty shape".into(),
            )
        })? as usize;
        let mask_frame_count = *mask_shape.last().ok_or_else(|| {
            SpeechError::InferenceFailed(
                "encoder output 'y_mask' has empty shape".into(),
            )
        })? as usize;
        if mask_frame_count != frame_count {
            return Err(SpeechError::InferenceFailed(format!(
                "encoder outputs disagree on frame count: m_p_expanded={frame_count} \
                 vs y_mask={mask_frame_count}"
            )));
        }

        // z_p construction — the reason the JS pipeline can't stay entirely
        // inside the ONNX graphs. Seed is (base + chunk index) so multi-chunk
        // inputs produce distinct-but-reproducible noise per chunk (matches
        // inference-nodejs/run.js:186's `seed + index`).
        let chunk_seed = seed.wrapping_add(i as u64) as u32;
        let noise = audio::rng::randn_f32_array(chunk_seed, inter_channels * frame_count);
        let z_p = audio::zp::build_zp(&m_p_expanded, &logs_p_expanded, &noise, variation);

        // Decoder pass.
        let decoder_inputs = vec![
            NamedTensor {
                name: "z_p".into(),
                value: Tensor {
                    shape: vec![1, inter_channels as u32, frame_count as u32],
                    data: TensorData::Float32(z_p),
                },
            },
            NamedTensor {
                name: "y_mask".into(),
                value: Tensor {
                    shape: vec![1, 1, frame_count as u32],
                    data: TensorData::Float32(y_mask),
                },
            },
        ];
        let decoder_outputs = inf::invoke(&model, "decoder", &decoder_inputs).map_err(|e| {
            SpeechError::InferenceFailed(format!(
                "invoke('decoder') failed: {}",
                err_display(&e)
            ))
        })?;
        let (waveform, _) = take_f32_by_name(&decoder_outputs, "waveform")?;

        let mut waveform = waveform;
        audio::fade::edge_fade(&mut waveform, sample_rate, EDGE_FADE_MS);
        pieces.push(waveform);
    }

    // Concat + hard-clamp to [-1, 1].
    let total: usize = pieces.iter().map(|p| p.len()).sum();
    let mut samples: Vec<f32> = Vec::with_capacity(total);
    for p in pieces {
        samples.extend(p);
    }
    for x in samples.iter_mut() {
        *x = x.clamp(-1.0, 1.0);
    }

    Ok(Audio {
        sample_rate,
        channels: 1,
        samples,
    })
}

/// Find a named-tensor by name in a result list, extract its f32 payload
/// plus shape, and consume the source list slot (via clone — the outputs
/// are borrowed for the search). Returns an error if the tensor is
/// missing or its data variant isn't Float32; the pipeline uses these
/// call sites only for known-f32 outputs (encoder m/logs/mask; decoder
/// waveform).
fn take_f32_by_name(
    outputs: &[NamedTensor],
    name: &str,
) -> Result<(Vec<f32>, Vec<u32>), SpeechError> {
    let nt = outputs
        .iter()
        .find(|o| o.name == name)
        .ok_or_else(|| {
            SpeechError::InferenceFailed(format!("missing output tensor: {name}"))
        })?;
    match &nt.value.data {
        TensorData::Float32(v) => Ok((v.clone(), nt.value.shape.clone())),
        other => Err(SpeechError::InferenceFailed(format!(
            "output '{name}' has wrong dtype: {:?}",
            std::mem::discriminant(other)
        ))),
    }
}

fn err_display(e: &InferenceError) -> String {
    match e {
        InferenceError::ModelNotFound(s) => format!("model-not-found: {s}"),
        InferenceError::UnknownGraph(s) => format!("unknown-graph: {s}"),
        InferenceError::InvalidInput(s) => format!("invalid-input: {s}"),
        InferenceError::ExecutionFailed(s) => format!("execution-failed: {s}"),
        InferenceError::Unsupported(s) => format!("unsupported: {s}"),
    }
}

/// Extract `graphs.encoder.inputs[?name="noise_scale_w"].default.float32[0]`
/// from the bundle's manifest.json if present.
///
/// Returns `None` if the bundle ships no manifest, if the manifest
/// doesn't parse, if the slot isn't declared, or if the slot's default
/// isn't a `float32` payload. Callers fall back to the historical
/// hardcoded constant on `None`.
///
/// Uses raw metadata bytes + serde_json rather than the typed
/// `model.manifest()` WIT surface because this crate's wit-bindgen
/// bindings pre-date the model-manifest WIT extension; switching to
/// typed access is a follow-up once cargo-component regenerates the
/// bindings against the current wit/inference.wit.
fn read_noise_scale_w_from_manifest(model: &inf::Model) -> Option<f32> {
    let bytes = model.metadata("manifest.json")?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let inputs = v
        .get("graphs")?
        .get("encoder")?
        .get("inputs")?
        .as_array()?;
    for slot in inputs {
        let name = slot.get("name")?.as_str()?;
        if name != "noise_scale_w" {
            continue;
        }
        let default = slot.get("default")?;
        let arr = default.get("float32")?.as_array()?;
        let first = arr.first()?.as_f64()?;
        #[allow(clippy::cast_possible_truncation)]
        return Some(first as f32);
    }
    None
}

/// Extract `domain.provider-parameters[?name="variation"].default.float32[0]`
/// from the bundle's manifest.json if present.
///
/// Returns `None` if the bundle ships no manifest, if the manifest
/// doesn't parse, if the slot isn't declared, or if the slot's default
/// isn't a `float32` payload. Callers fall back to the historical
/// hardcoded constant on `None`.
///
/// Uses raw metadata bytes + serde_json rather than the typed
/// `model.manifest()` WIT surface because this crate's wit-bindgen
/// bindings pre-date the model-manifest WIT extension; switching to
/// typed access is a follow-up once cargo-component regenerates the
/// bindings against the current wit/inference.wit.
fn read_variation_default_from_manifest(model: &inf::Model) -> Option<f32> {
    let bytes = model.metadata("manifest.json")?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let params = v
        .get("domain")?
        .get("provider-parameters")?
        .as_array()?;
    for slot in params {
        let name = slot.get("name")?.as_str()?;
        if name != "variation" {
            continue;
        }
        let default = slot.get("default")?;
        let arr = default.get("float32")?.as_array()?;
        let first = arr.first()?.as_f64()?;
        #[allow(clippy::cast_possible_truncation)]
        return Some(first as f32);
    }
    None
}

/// Extract `domain.provider-parameters[?name="seed"].default.uint64[0]`
/// from the bundle's manifest.json if present.
///
/// Returns `None` if the bundle ships no manifest, if the manifest
/// doesn't parse, if the slot isn't declared, or if the slot's default
/// isn't a `uint64` payload. Callers fall back to the historical
/// hardcoded constant on `None`.
///
/// Uses raw metadata bytes + serde_json rather than the typed
/// `model.manifest()` WIT surface because this crate's wit-bindgen
/// bindings pre-date the model-manifest WIT extension; switching to
/// typed access is a follow-up once cargo-component regenerates the
/// bindings against the current wit/inference.wit.
fn read_seed_default_from_manifest(model: &inf::Model) -> Option<u64> {
    let bytes = model.metadata("manifest.json")?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let params = v
        .get("domain")?
        .get("provider-parameters")?
        .as_array()?;
    for slot in params {
        let name = slot.get("name")?.as_str()?;
        if name != "seed" {
            continue;
        }
        let default = slot.get("default")?;
        let arr = default.get("uint64")?.as_array()?;
        return arr.first()?.as_u64();
    }
    None
}

// See crates/embed-component/src/lib.rs for the full rationale — the
// wit-bindgen `export!` macro's `#[export_name]` stubs sit inside a
// `const _: () = { ... }` that the native linker doesn't retain, so
// rustc's cdylib `-u <symbol>` flags become `<initial-undefines>` on
// macOS. Gating on `target_arch = "wasm32"` keeps the wasm build
// byte-identical while unbreaking the native cdylib link.
#[cfg(target_arch = "wasm32")]
bindings::export!(Component with_types_in bindings);
