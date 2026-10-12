//! Slice 4 — the "real ORT" sibling of
//! `cognition-t5-component`.
//!
//! Same `tegmentum:ai/text-generation` export, but the guest
//! dispatches through:
//!
//!   * `host:onnx-runtime@0.1.0` — encoder + decoder Sessions
//!   * `tegmentum:tokenizer@0.1.0` — stringcheese's canonical
//!     tokenizer WIT (component-plug at compose time)
//!
//! instead of the in-guest MockT5Backend.
//!
//! # No tokenizer state on the guest
//!
//! `tegmentum:tokenizer/tokenizer@0.1.0` is a free-function
//! interface (encode / decode / count / get-capabilities) — no
//! resource, no state carried through the guest. Whichever
//! stringcheese pack got wac-plugged in (`stringcheese-
//! tokenizer-component`, `-component-cl100k`,
//! `-component-whisper`, HF-loaded via `stringcheese-tokenizer-
//! hf`, …) brings the vocab.
//!
//! Composition happens via wasmos' `sys:compose@1.0.0` plan-v1
//! CBOR (see the shipped `cognitionc submit-plan` subcommand
//! + wasmos-compose crate). `wac plug` is NOT used.
//!
//! # Model discovery
//!
//! `MODEL_DIR` (default `/models/t5`) is the parent directory
//! holding the two ONNX artifacts. No tokenizer file to load
//! — the plug-in provider brings it.
//!
//!   * `MODEL_DIR/encoder_model.onnx`
//!   * `MODEL_DIR/decoder_model.onnx`
//!
//! Filenames override via `ENCODER_FILE` / `DECODER_FILE`.
//!
//! # Decode convention
//!
//! Slice 4 uses the no-cache decoder (encoder_model.onnx +
//! decoder_model.onnx). O(M²) generation cost — acceptable
//! for typical M=64 translation lengths. The KV-cached three-
//! artifact variant is `cognition-t5-component-ort-past-kv/`.
//!
//! Decoder-BOS = `<pad>` (id 0). EOS = `</s>` (id 1). Both
//! configurable via `T5_DECODER_START_TOKEN` / `T5_EOS_TOKEN`
//! env vars.
//!
//! # Build
//!
//! ```sh
//! ./scripts/build-text-generation-t5-component-ort.sh
//! # → dist/text-generation.t5.wasm
//! ```

#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "t5-component-ort",
        path: "wit",
        generate_all,
    });
}

#[cfg(target_arch = "wasm32")]
mod wasm_export {
    use std::cell::RefCell;
    use std::fs;
    use std::path::PathBuf;

    use crate::bindings::exports::tegmentum::ai::text_generation as tg;
    use crate::bindings::host::onnx_runtime::runtime as host;
    // tegmentum:tokenizer imports as free functions —
    // encode / decode / count / get_capabilities.
    use crate::bindings::tegmentum::tokenizer::tokenizer as tok;

    const DEFAULT_MODEL_DIR: &str = "/models/t5";
    const DEFAULT_ENCODER: &str = "encoder_model.onnx";
    const DEFAULT_DECODER: &str = "decoder_model.onnx";
    /// Hard cap on generated tokens independent of the
    /// caller's `max_tokens` — guards a runaway loop when the
    /// export drifts from the expected EOS id.
    const MAX_GENERATION_TOKENS: u32 = 512;

    thread_local! {
        static SESSION: RefCell<Option<LoadedSessions>> = const { RefCell::new(None) };
    }

    struct LoadedSessions {
        encoder: host::Session,
        decoder: host::Session,
        decoder_start_token: u32,
        eos_token: u32,
    }

    struct Component;

    impl tg::Guest for Component {
        fn generate(prompt: String, options: tg::SamplingOptions) -> Vec<tg::Event> {
            match run_generate(&prompt, &options) {
                Ok(events) => events,
                Err(msg) => vec![tg::Event::Error(msg)],
            }
        }

        fn embed(text: String) -> Vec<f32> {
            run_embed(&text).unwrap_or_default()
        }
    }

    fn run_generate(
        prompt: &str,
        options: &tg::SamplingOptions,
    ) -> Result<Vec<tg::Event>, String> {
        with_session(|s| {
            // 1. Tokenize via the plugged-in tokenizer
            //    provider. tegmentum:tokenizer's encode()
            //    returns an Encoding record with .ids +
            //    per-token metadata (offsets, special-mask,
            //    …); we only need .ids for the ORT input.
            //    Special-token insertion (T5's </s>) is the
            //    provider's responsibility — every stringcheese
            //    pack that ships a T5 vocab bakes it in.
            let encoding = tok::encode(prompt)
                .map_err(|e| format!("tokenizer.encode: {}", tokenize_err(e)))?;
            let input_ids = encoding.ids;
            if input_ids.is_empty() {
                return Err("tokenizer produced empty ids".into());
            }

            // 2. Run encoder ONCE — cache the hidden state for
            //    the entire decode loop.
            let (hidden, hidden_shape) = run_encoder(&s.encoder, &input_ids)?;

            // 3. Greedy decode loop.
            let max_tokens = options
                .max_tokens
                .unwrap_or(64)
                .min(MAX_GENERATION_TOKENS)
                .max(1) as usize;

            let mut decoder_ids: Vec<u32> = vec![s.decoder_start_token];
            let mut generated_ids: Vec<u32> = Vec::with_capacity(max_tokens);
            let mut stop = tg::StopReason::MaxTokens;

            for _ in 0..max_tokens {
                let next = run_decoder_step(
                    &s.decoder,
                    &decoder_ids,
                    &hidden,
                    &hidden_shape,
                    input_ids.len(),
                )?;
                if next == s.eos_token {
                    stop = tg::StopReason::StopToken;
                    break;
                }
                decoder_ids.push(next);
                generated_ids.push(next);
            }

            // 4. Detokenize — emit ONE Token event carrying
            //    the joined output string, then the terminal
            //    Done. A future streaming variant could
            //    detokenize per step; today wit-bindgen 0.44's
            //    async surface isn't threaded through yet.
            let text = tok::decode(&generated_ids)
                .map_err(|e| format!("tokenizer.decode: {}", tokenize_err(e)))?;
            Ok(vec![tg::Event::Token(text), tg::Event::Done(stop)])
        })
    }

    fn run_embed(text: &str) -> Result<Vec<f32>, String> {
        with_session(|s| {
            let encoding = tok::encode(text)
                .map_err(|e| format!("tokenizer.encode: {}", tokenize_err(e)))?;
            let input_ids = encoding.ids;
            if input_ids.is_empty() {
                return Err("tokenizer produced empty ids".into());
            }
            let (hidden, shape) = run_encoder(&s.encoder, &input_ids)?;
            // shape = [1, N, hidden_dim]. Mean-pool + L2-normalize.
            if shape.len() != 3 || shape[0] != 1 {
                return Err(format!(
                    "encoder output shape {shape:?} is not [1, N, hidden]"
                ));
            }
            let n = shape[1] as usize;
            let hidden_dim = shape[2] as usize;
            Ok(unit_normalize(mean_pool(&hidden, n, hidden_dim)))
        })
    }

    fn run_encoder(
        session: &host::Session,
        input_ids: &[u32],
    ) -> Result<(Vec<f32>, Vec<u32>), String> {
        let n = input_ids.len() as u32;
        let ids: Vec<i64> = input_ids.iter().map(|&id| id as i64).collect();
        let mask: Vec<i64> = vec![1; input_ids.len()];

        let inputs = vec![
            host::NamedTensor {
                name: "input_ids".into(),
                value: host::Tensor {
                    shape: vec![1, n],
                    data: host::TensorData::Int64(ids),
                },
            },
            host::NamedTensor {
                name: "attention_mask".into(),
                value: host::Tensor {
                    shape: vec![1, n],
                    data: host::TensorData::Int64(mask),
                },
            },
        ];
        let outputs = session.run(&inputs).map_err(|e| {
            format!("encoder run: {}", runtime_err_to_string(e))
        })?;
        let hidden = pick_named(&outputs, "last_hidden_state")
            .or_else(|| outputs.into_iter().next())
            .ok_or_else(|| "encoder returned no outputs".to_string())?;
        let shape = hidden.value.shape;
        let data = match hidden.value.data {
            host::TensorData::Float32(v) => v,
            _ => return Err("encoder output was not float32".into()),
        };
        Ok((data, shape))
    }

    fn run_decoder_step(
        session: &host::Session,
        decoder_ids: &[u32],
        encoder_hidden: &[f32],
        encoder_hidden_shape: &[u32],
        encoder_input_len: usize,
    ) -> Result<u32, String> {
        let m = decoder_ids.len() as u32;
        let dec_ids_i64: Vec<i64> = decoder_ids.iter().map(|&id| id as i64).collect();
        let enc_mask: Vec<i64> = vec![1; encoder_input_len];

        let inputs = vec![
            host::NamedTensor {
                name: "input_ids".into(),
                value: host::Tensor {
                    shape: vec![1, m],
                    data: host::TensorData::Int64(dec_ids_i64),
                },
            },
            host::NamedTensor {
                name: "encoder_hidden_states".into(),
                value: host::Tensor {
                    shape: encoder_hidden_shape.to_vec(),
                    data: host::TensorData::Float32(encoder_hidden.to_vec()),
                },
            },
            host::NamedTensor {
                name: "encoder_attention_mask".into(),
                value: host::Tensor {
                    shape: vec![1, encoder_input_len as u32],
                    data: host::TensorData::Int64(enc_mask),
                },
            },
        ];
        let outputs = session
            .run(&inputs)
            .map_err(|e| format!("decoder run: {}", runtime_err_to_string(e)))?;
        let logits_ntensor = pick_named(&outputs, "logits")
            .or_else(|| outputs.into_iter().next())
            .ok_or_else(|| "decoder returned no outputs".to_string())?;
        let shape = logits_ntensor.value.shape;
        let data = match logits_ntensor.value.data {
            host::TensorData::Float32(v) => v,
            _ => return Err("logits output was not float32".into()),
        };
        if shape.len() != 3 || shape[0] != 1 {
            return Err(format!("logits shape {shape:?} is not [1, M, vocab]"));
        }
        let seq = shape[1] as usize;
        let vocab = shape[2] as usize;
        if seq == 0 {
            return Err("logits sequence length is 0".into());
        }
        let last_start = (seq - 1) * vocab;
        let slice = &data[last_start..last_start + vocab];
        sample_greedy(slice).ok_or_else(|| "empty logits slice".to_string())
    }

    fn pick_named(
        outputs: &[host::NamedTensor],
        wanted: &str,
    ) -> Option<host::NamedTensor> {
        outputs
            .iter()
            .find(|t| t.name == wanted)
            .map(|t| host::NamedTensor {
                name: t.name.clone(),
                value: host::Tensor {
                    shape: t.value.shape.clone(),
                    data: clone_tensor_data(&t.value.data),
                },
            })
    }

    fn clone_tensor_data(d: &host::TensorData) -> host::TensorData {
        match d {
            host::TensorData::Float32(v) => host::TensorData::Float32(v.clone()),
            host::TensorData::Float16(v) => host::TensorData::Float16(v.clone()),
            host::TensorData::Int32(v) => host::TensorData::Int32(v.clone()),
            host::TensorData::Int64(v) => host::TensorData::Int64(v.clone()),
            host::TensorData::Uint8(v) => host::TensorData::Uint8(v.clone()),
            host::TensorData::Int8(v) => host::TensorData::Int8(v.clone()),
        }
    }

    fn sample_greedy(logits: &[f32]) -> Option<u32> {
        if logits.is_empty() {
            return None;
        }
        let mut best_idx = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for (i, &v) in logits.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_idx = i;
            }
        }
        Some(best_idx as u32)
    }

    fn mean_pool(hidden: &[f32], n: usize, hidden_dim: usize) -> Vec<f32> {
        let mut pooled = vec![0.0f32; hidden_dim];
        for i in 0..n {
            let row = &hidden[i * hidden_dim..(i + 1) * hidden_dim];
            for (p, r) in pooled.iter_mut().zip(row) {
                *p += r;
            }
        }
        if n > 0 {
            let denom = n as f32;
            for p in pooled.iter_mut() {
                *p /= denom;
            }
        }
        pooled
    }

    fn unit_normalize(mut v: Vec<f32>) -> Vec<f32> {
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            for x in v.iter_mut() {
                *x /= norm;
            }
        }
        v
    }

    fn with_session<R, F>(f: F) -> Result<R, String>
    where
        F: FnOnce(&LoadedSessions) -> Result<R, String>,
    {
        SESSION.with(|slot| {
            let mut borrow = slot.borrow_mut();
            if borrow.is_none() {
                let loaded = load_sessions()?;
                *borrow = Some(loaded);
            }
            let s = borrow.as_ref().expect("session populated above");
            f(s)
        })
    }

    fn load_sessions() -> Result<LoadedSessions, String> {
        let dir = std::env::var("MODEL_DIR").unwrap_or_else(|_| DEFAULT_MODEL_DIR.into());
        let dir = PathBuf::from(dir);
        let enc_path = dir.join(
            std::env::var("ENCODER_FILE").unwrap_or_else(|_| DEFAULT_ENCODER.into()),
        );
        let dec_path = dir.join(
            std::env::var("DECODER_FILE").unwrap_or_else(|_| DEFAULT_DECODER.into()),
        );

        let enc_bytes = fs::read(&enc_path)
            .map_err(|e| format!("failed to read encoder at {enc_path:?}: {e}"))?;
        let encoder = host::Session::load(&enc_bytes).map_err(|e| {
            format!("session.load({enc_path:?}): {}", runtime_err_to_string(e))
        })?;

        let dec_bytes = fs::read(&dec_path)
            .map_err(|e| format!("failed to read decoder at {dec_path:?}: {e}"))?;
        let decoder = host::Session::load(&dec_bytes).map_err(|e| {
            format!("session.load({dec_path:?}): {}", runtime_err_to_string(e))
        })?;

        let decoder_start_token = parse_u32_env("T5_DECODER_START_TOKEN", 0);
        let eos_token = parse_u32_env("T5_EOS_TOKEN", 1);

        Ok(LoadedSessions {
            encoder,
            decoder,
            decoder_start_token,
            eos_token,
        })
    }

    fn parse_u32_env(key: &str, default: u32) -> u32 {
        std::env::var(key)
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(default)
    }

    fn runtime_err_to_string(e: host::RuntimeError) -> String {
        match e {
            host::RuntimeError::InvalidModel(m) => format!("invalid-model: {m}"),
            host::RuntimeError::InvalidInput(m) => format!("invalid-input: {m}"),
            host::RuntimeError::ExecutionFailed(m) => format!("execution-failed: {m}"),
            host::RuntimeError::Unsupported(m) => format!("unsupported: {m}"),
            host::RuntimeError::InternalError(m) => format!("internal-error: {m}"),
        }
    }

    fn tokenize_err(e: tok::TokenizerError) -> String {
        match e {
            tok::TokenizerError::InvalidUtf8 => "invalid-utf8".into(),
            tok::TokenizerError::UnknownToken(s) => format!("unknown-token: {s}"),
            tok::TokenizerError::DisallowedSpecialToken(s) => {
                format!("disallowed-special-token: {s}")
            }
            tok::TokenizerError::VocabularyMismatch => "vocabulary-mismatch".into(),
            tok::TokenizerError::Other(s) => format!("other: {s}"),
        }
    }

    #[cfg(target_family = "wasm")]
    crate::bindings::export!(Component with_types_in crate::bindings);
}

// Native-side helpers so the pure logic is unit-testable on
// any host without needing wasm bindings.
pub fn sample_greedy(logits: &[f32]) -> Option<u32> {
    if logits.is_empty() {
        return None;
    }
    let mut best_idx = 0usize;
    let mut best_val = f32::NEG_INFINITY;
    for (i, &v) in logits.iter().enumerate() {
        if v > best_val {
            best_val = v;
            best_idx = i;
        }
    }
    Some(best_idx as u32)
}

pub fn mean_pool(hidden: &[f32], n: usize, hidden_dim: usize) -> Vec<f32> {
    let mut pooled = vec![0.0f32; hidden_dim];
    for i in 0..n {
        let row = &hidden[i * hidden_dim..(i + 1) * hidden_dim];
        for (p, r) in pooled.iter_mut().zip(row) {
            *p += r;
        }
    }
    if n > 0 {
        let denom = n as f32;
        for p in pooled.iter_mut() {
            *p /= denom;
        }
    }
    pooled
}

pub fn unit_normalize(mut v: Vec<f32>) -> Vec<f32> {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
    v
}

/// Extract the `[vocab]` slice of the last-position logits
/// from a `[1, M, vocab]` output. Kept as a pure helper so
/// unit tests can exercise the shape validation without
/// needing a real ORT session.
pub fn extract_last_position_logits(shape: &[u32], data: &[f32]) -> Result<Vec<f32>, String> {
    if shape.len() != 3 {
        return Err(format!(
            "expected [1, M, vocab] output, got rank {}",
            shape.len()
        ));
    }
    if shape[0] != 1 {
        return Err(format!("expected batch=1, got {}", shape[0]));
    }
    let seq = shape[1] as usize;
    let vocab = shape[2] as usize;
    if seq == 0 {
        return Err("output sequence length is 0".into());
    }
    let expected = seq * vocab;
    if data.len() != expected {
        return Err(format!(
            "size mismatch: shape {seq}×{vocab} = {expected}, data {}",
            data.len()
        ));
    }
    let last_start = (seq - 1) * vocab;
    Ok(data[last_start..last_start + vocab].to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_greedy_returns_argmax() {
        assert_eq!(sample_greedy(&[0.1, 0.9, 0.2]), Some(1));
    }

    #[test]
    fn sample_greedy_empty_returns_none() {
        assert_eq!(sample_greedy(&[]), None);
    }

    #[test]
    fn sample_greedy_first_wins_on_tie() {
        assert_eq!(sample_greedy(&[0.5, 0.5, 0.5]), Some(0));
    }

    #[test]
    fn mean_pool_averages_rows() {
        let hidden = vec![1.0, 2.0, 3.0, 3.0, 2.0, 1.0];
        let out = mean_pool(&hidden, 2, 3);
        assert_eq!(out, vec![2.0, 2.0, 2.0]);
    }

    #[test]
    fn mean_pool_zero_rows_is_zero_vec() {
        let out = mean_pool(&[], 0, 4);
        assert_eq!(out, vec![0.0; 4]);
    }

    #[test]
    fn unit_normalize_produces_unit_vector() {
        let v = unit_normalize(vec![3.0, 4.0]);
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((n - 1.0).abs() < 1e-6);
    }

    #[test]
    fn unit_normalize_zero_stays_zero() {
        let v = unit_normalize(vec![0.0, 0.0, 0.0]);
        assert_eq!(v, vec![0.0, 0.0, 0.0]);
    }

    #[test]
    fn extract_last_position_logits_returns_final_slice() {
        let out = extract_last_position_logits(&[1, 2, 3], &[0.0, 0.1, 0.2, 0.3, 0.4, 0.5]).unwrap();
        assert_eq!(out, vec![0.3, 0.4, 0.5]);
    }

    #[test]
    fn extract_last_position_logits_wrong_rank_errors() {
        let err = extract_last_position_logits(&[1, 2], &[0.0]).unwrap_err();
        assert!(err.contains("rank"));
    }

    #[test]
    fn extract_last_position_logits_size_mismatch_errors() {
        let err = extract_last_position_logits(&[1, 2, 3], &[0.0; 4]).unwrap_err();
        assert!(err.contains("size mismatch"));
    }

    #[test]
    fn extract_last_position_logits_zero_seq_errors() {
        let err = extract_last_position_logits(&[1, 0, 3], &[]).unwrap_err();
        assert!(err.contains("sequence length"));
    }
}
