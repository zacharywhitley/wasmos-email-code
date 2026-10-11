//! Real ORT-backed T5 encoder+decoder loop — cognition-t5 slice 2.
//!
//! Bridges the [`T5Backend`](crate::T5Backend) trait to the `ort`
//! crate (ONNX Runtime), the same pin the rest of the workspace's
//! ORT consumers use (cognition-ort-adapter, cognition-ort-llm-adapter,
//! cognition-piper) so a native run loads one shared dylib.
//!
//! Feature-gated behind `--features ort-rt` — the default check
//! doesn't pull the dylib. Mirrors the posture
//! `cognition-ort-llm-adapter`'s `ort-rt` feature takes.
//!
//! # Convention
//!
//! HuggingFace's canonical T5 ONNX export (via
//! `optimum-onnxruntime`) ships as three artifacts:
//!
//! * `encoder_model.onnx` — inputs
//!     `input_ids: [1, N] i64`, `attention_mask: [1, N] i64`;
//!     output `last_hidden_state: [1, N, hidden] f32`.
//! * `decoder_model.onnx` — inputs
//!     `input_ids: [1, M] i64`, `encoder_hidden_states: [1, N,
//!     hidden] f32`, `encoder_attention_mask: [1, N] i64`;
//!     output `logits: [1, M, vocab] f32`.
//! * `decoder_with_past_model.onnx` — the KV-cached variant.
//!
//! Slice 2 consumes the first two (no-cache decoder), giving
//! an O(M²) generation loop but no `past_key_values` plumbing.
//! The KV-cache variant is a slice-2.5 follow-on tracked in the
//! spec — it mirrors what
//! `cognition-ort-llm-adapter::ort_rt::run_step_past_kv` already
//! ships for decoder-only models.
//!
//! # Decoding
//!
//! T5 uses the `<pad>` token (id=0) as the decoder-BOS marker
//! and `</s>` (id=1) as its EOS. Slice 2 greedy-samples: run
//! the encoder once, then loop the decoder over the growing
//! `[pad, y_1, y_2, ...]` sequence, sampling argmax over the
//! last-position logits at each step. Termination: either the
//! sampled token is EOS ([`OrtT5Config::eos_token_id`], default
//! 1) or `max_tokens` is reached.
//!
//! # Missing from slice 2
//!
//! * SentencePiece tokenizer wiring — the trait's `generate(&str,
//!   _)` errors with `PromptEncode` for `OrtT5Backend`. Slice-2
//!   callers use [`T5Backend::generate_from_ids`] with
//!   pre-encoded ids from stringcheese or another tokenizer
//!   provider.
//! * `decoder_with_past_model.onnx` (KV cache) — see convention
//!   note above.
//! * Beam search, sampling knobs beyond greedy — `SamplingOptions`
//!   is honored for `max_tokens` only.

use std::sync::Mutex;

use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Tensor as OrtTensor};

use crate::{BackendError, GenerationEvent, SamplingOptions, StopReason, T5Backend};

/// Tunables that describe the T5 export the backend loads.
#[derive(Debug, Clone)]
pub struct OrtT5Config {
    /// T5 decoder-BOS token id — the token the decoder loop
    /// starts from. HuggingFace's T5 tokenizer uses `<pad>` (id 0)
    /// as decoder-BOS.
    pub decoder_start_token_id: u32,
    /// T5 EOS token id — terminates the decoder loop.
    /// `</s>` (id 1) in HuggingFace's T5 tokenizer.
    pub eos_token_id: u32,
    /// Name of the encoder input for input ids. HF exports use
    /// `"input_ids"`.
    pub encoder_input_ids_name: String,
    /// Name of the encoder input for attention mask. HF exports
    /// use `"attention_mask"`.
    pub encoder_attention_mask_name: String,
    /// Name of the encoder output for hidden states. HF exports
    /// use `"last_hidden_state"`.
    pub encoder_hidden_states_output_name: String,
    /// Name of the decoder input for input ids. HF exports use
    /// `"input_ids"`.
    pub decoder_input_ids_name: String,
    /// Name of the decoder input for encoder hidden states.
    /// HF exports use `"encoder_hidden_states"`.
    pub decoder_encoder_hidden_states_input_name: String,
    /// Name of the decoder input for encoder attention mask.
    /// HF exports use `"encoder_attention_mask"`.
    pub decoder_encoder_attention_mask_input_name: String,
    /// Name of the decoder output for logits. HF exports use
    /// `"logits"`.
    pub decoder_logits_output_name: String,
    /// Hard ceiling on generated tokens (independent of
    /// `SamplingOptions.max_tokens`, which clamps below this).
    /// Guards a runaway loop when the export drifts from the
    /// expected `eos_token_id`.
    pub max_generation_tokens: u32,
}

impl Default for OrtT5Config {
    fn default() -> Self {
        Self {
            decoder_start_token_id: 0,
            eos_token_id: 1,
            encoder_input_ids_name: "input_ids".into(),
            encoder_attention_mask_name: "attention_mask".into(),
            encoder_hidden_states_output_name: "last_hidden_state".into(),
            decoder_input_ids_name: "input_ids".into(),
            decoder_encoder_hidden_states_input_name: "encoder_hidden_states".into(),
            decoder_encoder_attention_mask_input_name: "encoder_attention_mask".into(),
            decoder_logits_output_name: "logits".into(),
            max_generation_tokens: 512,
        }
    }
}

/// Real ORT-backed T5 backend. Owns two `ort::Session`s (the
/// encoder + the no-cache decoder) behind interior `Mutex`
/// wrappers so `&self` methods can drive them — `ort::Session`
/// is `Send + !Sync` and the trait borrows `&self` (single-
/// threaded native use is the typical shape).
pub struct OrtT5Backend {
    encoder: Mutex<Session>,
    decoder: Mutex<Session>,
    config: OrtT5Config,
}

impl std::fmt::Debug for OrtT5Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrtT5Backend")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl OrtT5Backend {
    /// Load the encoder + decoder from in-memory bytes. Bytes
    /// live for the life of the backend — kept private inside
    /// `ort::Session` after `commit_from_memory`.
    pub fn from_bytes(
        encoder_bytes: &[u8],
        decoder_bytes: &[u8],
        config: OrtT5Config,
    ) -> Result<Self, BackendError> {
        let encoder = Session::builder()
            .map_err(|e| BackendError::Load(format!("build encoder Session builder: {e}")))?
            .commit_from_memory(encoder_bytes)
            .map_err(|e| BackendError::Load(format!("commit encoder from memory: {e}")))?;
        let decoder = Session::builder()
            .map_err(|e| BackendError::Load(format!("build decoder Session builder: {e}")))?
            .commit_from_memory(decoder_bytes)
            .map_err(|e| BackendError::Load(format!("commit decoder from memory: {e}")))?;
        Ok(Self {
            encoder: Mutex::new(encoder),
            decoder: Mutex::new(decoder),
            config,
        })
    }

    /// Run the encoder over `input_ids` + return
    /// `(hidden_states, hidden_shape)`.
    ///
    /// `hidden_states` is a flat `[1, N, hidden]` f32 buffer.
    /// `hidden_shape` reports the shape ORT actually produced
    /// (typically `[1, N, hidden]`), which the decoder loop
    /// feeds back verbatim.
    fn run_encoder(
        &self,
        input_ids: &[u32],
    ) -> Result<(Vec<f32>, Vec<i64>), BackendError> {
        let n = input_ids.len() as i64;
        if n == 0 {
            return Err(BackendError::PromptEncode(
                "OrtT5Backend: empty input_ids".into(),
            ));
        }
        let ids_i64: Vec<i64> = input_ids.iter().map(|&id| id as i64).collect();
        let mask_i64: Vec<i64> = vec![1; input_ids.len()];

        let ids_tensor = OrtTensor::from_array((vec![1i64, n], ids_i64))
            .map_err(|e| BackendError::EncoderRun(format!("build encoder input_ids: {e}")))?;
        let mask_tensor = OrtTensor::from_array((vec![1i64, n], mask_i64))
            .map_err(|e| BackendError::EncoderRun(format!("build encoder attention_mask: {e}")))?;

        let inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'static>)> = vec![
            (
                std::borrow::Cow::Owned(self.config.encoder_input_ids_name.clone()),
                SessionInputValue::from(DynValue::from(ids_tensor)),
            ),
            (
                std::borrow::Cow::Owned(self.config.encoder_attention_mask_name.clone()),
                SessionInputValue::from(DynValue::from(mask_tensor)),
            ),
        ];

        let mut sess = self.encoder.lock().unwrap();
        let outputs = sess
            .run(inputs)
            .map_err(|e| BackendError::EncoderRun(format!("ORT encoder run: {e}")))?;
        let hidden = outputs
            .get(self.config.encoder_hidden_states_output_name.as_str())
            .ok_or_else(|| {
                BackendError::EncoderRun(format!(
                    "encoder produced no `{}` output — check with_encoder_hidden_states_output_name",
                    self.config.encoder_hidden_states_output_name
                ))
            })?;
        let (shape, data) = hidden
            .try_extract_tensor::<f32>()
            .map_err(|e| BackendError::EncoderRun(format!("extract encoder hidden: {e}")))?;
        Ok((data.to_vec(), (*shape).to_vec()))
    }

    /// Run one decoder step — feed the current
    /// `[pad, y_1, ..., y_M]` sequence + the cached encoder
    /// state, return the next-token argmax.
    fn run_decoder_step(
        &self,
        decoder_ids: &[u32],
        encoder_hidden: &[f32],
        encoder_hidden_shape: &[i64],
        encoder_input_len: usize,
    ) -> Result<u32, BackendError> {
        let m = decoder_ids.len() as i64;
        let dec_ids_i64: Vec<i64> = decoder_ids.iter().map(|&id| id as i64).collect();
        let dec_ids_tensor = OrtTensor::from_array((vec![1i64, m], dec_ids_i64))
            .map_err(|e| BackendError::DecoderRun(format!("build decoder input_ids: {e}")))?;

        // encoder_hidden_states is passed through with its own shape.
        let hidden_tensor = OrtTensor::from_array((
            encoder_hidden_shape.to_vec(),
            encoder_hidden.to_vec(),
        ))
        .map_err(|e| BackendError::DecoderRun(format!("build encoder_hidden_states: {e}")))?;

        // encoder_attention_mask matches the encoder input length.
        let enc_mask: Vec<i64> = vec![1; encoder_input_len];
        let enc_mask_tensor =
            OrtTensor::from_array((vec![1i64, encoder_input_len as i64], enc_mask))
                .map_err(|e| BackendError::DecoderRun(format!(
                    "build encoder_attention_mask: {e}"
                )))?;

        let inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'static>)> = vec![
            (
                std::borrow::Cow::Owned(self.config.decoder_input_ids_name.clone()),
                SessionInputValue::from(DynValue::from(dec_ids_tensor)),
            ),
            (
                std::borrow::Cow::Owned(
                    self.config.decoder_encoder_hidden_states_input_name.clone(),
                ),
                SessionInputValue::from(DynValue::from(hidden_tensor)),
            ),
            (
                std::borrow::Cow::Owned(
                    self.config.decoder_encoder_attention_mask_input_name.clone(),
                ),
                SessionInputValue::from(DynValue::from(enc_mask_tensor)),
            ),
        ];

        let mut sess = self.decoder.lock().unwrap();
        let outputs = sess
            .run(inputs)
            .map_err(|e| BackendError::DecoderRun(format!("ORT decoder run: {e}")))?;
        let logits = outputs
            .get(self.config.decoder_logits_output_name.as_str())
            .ok_or_else(|| {
                BackendError::DecoderRun(format!(
                    "decoder produced no `{}` output",
                    self.config.decoder_logits_output_name
                ))
            })?;
        let (shape, data) = logits
            .try_extract_tensor::<f32>()
            .map_err(|e| BackendError::DecoderRun(format!("extract logits: {e}")))?;
        let last_slice = extract_last_position_logits(&shape, &data)
            .map_err(BackendError::DecoderRun)?;
        sample_greedy(&last_slice)
            .ok_or_else(|| BackendError::DecoderRun("empty logits slice".into()))
    }
}

impl T5Backend for OrtT5Backend {
    /// String-prompt generate — requires a tokenizer wire-in,
    /// which slice 2 does not carry. Errors early with a clear
    /// message so callers move to [`Self::generate_from_ids`].
    fn generate(
        &self,
        _prompt: &str,
        _options: &SamplingOptions,
    ) -> Result<Vec<GenerationEvent>, BackendError> {
        Err(BackendError::PromptEncode(
            "OrtT5Backend has no tokenizer wired (slice 2 pre-tokenizer); use generate_from_ids".into(),
        ))
    }

    fn embed(&self, _text: &str) -> Result<Vec<f32>, BackendError> {
        Err(BackendError::Embed(
            "OrtT5Backend has no tokenizer wired (slice 2 pre-tokenizer); use embed_from_ids".into(),
        ))
    }

    fn generate_from_ids(
        &self,
        input_ids: &[u32],
        options: &SamplingOptions,
    ) -> Result<Vec<GenerationEvent>, BackendError> {
        if input_ids.is_empty() {
            return Err(BackendError::PromptEncode(
                "OrtT5Backend: empty input_ids".into(),
            ));
        }
        let (hidden, hidden_shape) = self.run_encoder(input_ids)?;

        let max_tokens = options
            .max_tokens
            .unwrap_or(64)
            .min(self.config.max_generation_tokens)
            .max(1) as usize;

        let mut decoder_ids: Vec<u32> = vec![self.config.decoder_start_token_id];
        let mut events: Vec<GenerationEvent> = Vec::with_capacity(max_tokens + 1);
        let mut stop = StopReason::MaxTokens;

        for _ in 0..max_tokens {
            let next = self.run_decoder_step(
                &decoder_ids,
                &hidden,
                &hidden_shape,
                input_ids.len(),
            )?;
            if next == self.config.eos_token_id {
                stop = StopReason::StopToken;
                break;
            }
            decoder_ids.push(next);
            // Slice 2 emits raw ids as decimal strings — the
            // detokenizer step is a callers-side concern. A
            // future tokenizer wire-in will replace this with
            // real decoded pieces.
            events.push(GenerationEvent::Token(format!("{next} ")));
        }
        events.push(GenerationEvent::Done(stop));
        Ok(events)
    }

    fn embed_from_ids(&self, input_ids: &[u32]) -> Result<Vec<f32>, BackendError> {
        if input_ids.is_empty() {
            return Err(BackendError::Embed(
                "OrtT5Backend: empty input_ids".into(),
            ));
        }
        let (hidden, shape) = self.run_encoder(input_ids)?;
        // Expect [1, N, hidden]. Mean-pool over the N dim +
        // L2-normalize.
        if shape.len() != 3 || shape[0] != 1 {
            return Err(BackendError::Embed(format!(
                "encoder output shape {shape:?} is not [1, N, hidden]"
            )));
        }
        let n = shape[1] as usize;
        let hidden_dim = shape[2] as usize;
        if hidden.len() != n * hidden_dim {
            return Err(BackendError::Embed(format!(
                "encoder output size {} does not match shape {n}x{hidden_dim}",
                hidden.len()
            )));
        }
        let mut pooled = vec![0.0f32; hidden_dim];
        for i in 0..n {
            let row = &hidden[i * hidden_dim..(i + 1) * hidden_dim];
            for (p, r) in pooled.iter_mut().zip(row) {
                *p += r;
            }
        }
        let denom = n as f32;
        for p in pooled.iter_mut() {
            *p /= denom;
        }
        // L2-normalize.
        let norm = pooled.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            for p in pooled.iter_mut() {
                *p /= norm;
            }
        }
        Ok(pooled)
    }
}

/// Extract the `[vocab]` slice of the last-position logits from
/// a `[1, N, vocab]` output. Same shape as the ORT-LLM adapter's
/// `extract_last_position_logits`, kept private here to keep
/// cognition-t5 dep-free of cognition-ort-llm-adapter.
fn extract_last_position_logits(shape: &[i64], data: &[f32]) -> Result<Vec<f32>, String> {
    if shape.len() != 3 {
        return Err(format!(
            "expected [1, N, vocab] output, got rank {}",
            shape.len()
        ));
    }
    let batch = shape[0];
    let seq = shape[1];
    let vocab = shape[2] as usize;
    if batch != 1 {
        return Err(format!("expected batch=1, got {batch}"));
    }
    if seq == 0 {
        return Err("output sequence length is 0 — nothing to sample".into());
    }
    let expected = (seq as usize) * vocab;
    if data.len() != expected {
        return Err(format!(
            "output size mismatch: shape {seq}×{vocab} = {expected} but data has {}",
            data.len()
        ));
    }
    let last_start = (seq as usize - 1) * vocab;
    Ok(data[last_start..last_start + vocab].to_vec())
}

/// Argmax over a flat `[vocab]` slice of f32 logits. Returns
/// the index of the maximum. Same semantics as the ORT-LLM
/// adapter's `sample_greedy` (NaN tie-breaking: ignored, first
/// wins on ties).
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ort_t5_config_default_matches_hf_export() {
        let c = OrtT5Config::default();
        assert_eq!(c.decoder_start_token_id, 0);
        assert_eq!(c.eos_token_id, 1);
        assert_eq!(c.encoder_input_ids_name, "input_ids");
        assert_eq!(c.decoder_encoder_hidden_states_input_name, "encoder_hidden_states");
        assert_eq!(c.decoder_logits_output_name, "logits");
    }

    #[test]
    fn extract_last_position_logits_returns_final_slice() {
        // shape [1, 3, 4] — pick the last row (indices 8..12).
        let shape = vec![1, 3, 4];
        let data: Vec<f32> = (0..12).map(|i| i as f32).collect();
        let out = extract_last_position_logits(&shape, &data).unwrap();
        assert_eq!(out, vec![8.0, 9.0, 10.0, 11.0]);
    }

    #[test]
    fn extract_last_position_logits_rejects_wrong_rank() {
        let err = extract_last_position_logits(&[1, 3], &[0.0]).unwrap_err();
        assert!(err.contains("rank"));
    }

    #[test]
    fn extract_last_position_logits_rejects_nonunit_batch() {
        let err = extract_last_position_logits(&[2, 1, 1], &[0.0, 0.0]).unwrap_err();
        assert!(err.contains("batch=1"));
    }

    #[test]
    fn extract_last_position_logits_rejects_zero_seq() {
        let err = extract_last_position_logits(&[1, 0, 4], &[]).unwrap_err();
        assert!(err.contains("sequence length is 0"));
    }

    #[test]
    fn extract_last_position_logits_rejects_size_mismatch() {
        let err = extract_last_position_logits(&[1, 2, 4], &[0.0; 5]).unwrap_err();
        assert!(err.contains("size mismatch"));
    }

    #[test]
    fn sample_greedy_returns_argmax_index() {
        let logits = vec![0.1, 0.9, 0.2, 0.3];
        assert_eq!(sample_greedy(&logits), Some(1));
    }

    #[test]
    fn sample_greedy_on_empty_returns_none() {
        assert_eq!(sample_greedy(&[]), None);
    }

    #[test]
    fn sample_greedy_first_wins_on_tie() {
        let logits = vec![0.5, 0.5, 0.5];
        assert_eq!(sample_greedy(&logits), Some(0));
    }
}
