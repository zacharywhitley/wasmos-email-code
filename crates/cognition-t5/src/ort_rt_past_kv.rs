//! Slice 2.5 — KV-cached ORT T5 decoder.
//!
//! Slice 2's [`OrtT5Backend`](crate::ort_rt::OrtT5Backend) runs
//! the no-cache decoder every step, replaying `[pad, y_1, ...,
//! y_M]` against the encoder state and paying O(M²) compute.
//! Slice 2.5 threads T5's split KV-cache through instead:
//!
//! * **Self-attention KV** grows every step
//!   (`[1, num_heads, past_len, head_dim]`). Passed back in as
//!   past inputs; the returned present is the new state.
//! * **Cross-attention KV** is a projection of the encoder state.
//!   Computed on the first decode step (against
//!   `decoder_model.onnx`) and held constant — reused on every
//!   subsequent step (against `decoder_with_past_model.onnx`).
//!
//! This mirrors the HuggingFace `optimum-onnxruntime` T5 export
//! shape:
//!
//! * `decoder_model.onnx` — first step (`past = empty`). Inputs:
//!     `input_ids`, `encoder_hidden_states`,
//!     `encoder_attention_mask`. Outputs: `logits` +
//!     `present.<i>.decoder.{key,value}` +
//!     `present.<i>.encoder.{key,value}`.
//! * `decoder_with_past_model.onnx` — subsequent steps. Inputs:
//!     `input_ids` (just the last sampled token),
//!     `encoder_attention_mask`, past self- + cross-attention
//!     tensors. Outputs: `logits` +
//!     `present.<i>.decoder.{key,value}` only (cross KV is
//!     invariant, no need to emit it again).
//!
//! Config lets you override every tensor name so exports that
//! drift from the canon can be adapted.

use std::sync::Mutex;

use ort::session::{Session, SessionInputValue, SessionOutputs};
use ort::value::{DynValue, Tensor as OrtTensor};

use crate::{BackendError, GenerationEvent, SamplingOptions, StopReason, T5Backend};

/// Templates for T5's split KV tensor names. Fields use `{i}`
/// as a substitution point for the layer index.
///
/// Defaults match HuggingFace's canonical `optimum-onnxruntime`
/// T5 export. If your export differs (e.g. an early T5 export
/// without the `.decoder` / `.encoder` split), override the
/// affected fields.
#[derive(Debug, Clone)]
pub struct T5PastKvNaming {
    /// Self-attention past-KV name templates.
    pub past_self_key: String,
    pub past_self_value: String,
    /// Cross-attention past-KV name templates.
    pub past_cross_key: String,
    pub past_cross_value: String,
    /// Self-attention present-KV name templates.
    pub present_self_key: String,
    pub present_self_value: String,
    /// Cross-attention present-KV name templates (only present
    /// on the first-step decoder — the with-past decoder is
    /// expected to omit these outputs).
    pub present_cross_key: String,
    pub present_cross_value: String,
}

impl Default for T5PastKvNaming {
    fn default() -> Self {
        Self {
            past_self_key: "past_key_values.{i}.decoder.key".into(),
            past_self_value: "past_key_values.{i}.decoder.value".into(),
            past_cross_key: "past_key_values.{i}.encoder.key".into(),
            past_cross_value: "past_key_values.{i}.encoder.value".into(),
            present_self_key: "present.{i}.decoder.key".into(),
            present_self_value: "present.{i}.decoder.value".into(),
            present_cross_key: "present.{i}.encoder.key".into(),
            present_cross_value: "present.{i}.encoder.value".into(),
        }
    }
}

impl T5PastKvNaming {
    /// Substitute `{i}` in a template. Returns owned String.
    fn subst(template: &str, layer: usize) -> String {
        template.replace("{i}", &layer.to_string())
    }

    pub fn past_self_key_for(&self, i: usize) -> String {
        Self::subst(&self.past_self_key, i)
    }
    pub fn past_self_value_for(&self, i: usize) -> String {
        Self::subst(&self.past_self_value, i)
    }
    pub fn past_cross_key_for(&self, i: usize) -> String {
        Self::subst(&self.past_cross_key, i)
    }
    pub fn past_cross_value_for(&self, i: usize) -> String {
        Self::subst(&self.past_cross_value, i)
    }
    pub fn present_self_key_for(&self, i: usize) -> String {
        Self::subst(&self.present_self_key, i)
    }
    pub fn present_self_value_for(&self, i: usize) -> String {
        Self::subst(&self.present_self_value, i)
    }
    pub fn present_cross_key_for(&self, i: usize) -> String {
        Self::subst(&self.present_cross_key, i)
    }
    pub fn present_cross_value_for(&self, i: usize) -> String {
        Self::subst(&self.present_cross_value, i)
    }
}

/// Extended config for the KV-cached backend. Wraps
/// [`crate::ort_rt::OrtT5Config`]'s tensor names +
/// generation knobs and adds KV-specific naming +
/// per-model layer count.
#[derive(Debug, Clone)]
pub struct OrtT5PastKvConfig {
    /// Base config — reuses the same encoder / decoder-input /
    /// decoder-output tensor names as slice 2.
    pub base: crate::ort_rt::OrtT5Config,
    /// KV naming templates.
    pub naming: T5PastKvNaming,
    /// Number of transformer layers the export has (e.g.
    /// T5-small = 6). Required — the config would otherwise
    /// need to auto-detect by scanning outputs, which is
    /// fragile. Real callers know this from `config.json`'s
    /// `num_layers`.
    pub num_layers: usize,
}

impl OrtT5PastKvConfig {
    /// Build a config with `num_layers` (mandatory) and
    /// defaults for everything else.
    pub fn with_num_layers(num_layers: usize) -> Self {
        Self {
            base: crate::ort_rt::OrtT5Config::default(),
            naming: T5PastKvNaming::default(),
            num_layers,
        }
    }
}

/// Per-layer KV cache the decoder loop threads between steps.
#[derive(Clone, Debug, Default)]
pub struct T5KvLayer {
    /// Self-attention key: `[1, num_heads, past_len, head_dim]`.
    pub self_key_shape: Vec<i64>,
    pub self_key_data: Vec<f32>,
    /// Self-attention value: same shape as `self_key_*`.
    pub self_value_shape: Vec<i64>,
    pub self_value_data: Vec<f32>,
    /// Cross-attention key: `[1, num_heads, encoder_len, head_dim]`.
    /// Invariant across decode steps (encoder state doesn't
    /// change).
    pub cross_key_shape: Vec<i64>,
    pub cross_key_data: Vec<f32>,
    /// Cross-attention value: same shape as `cross_key_*`.
    pub cross_value_shape: Vec<i64>,
    pub cross_value_data: Vec<f32>,
}

/// Real ORT-backed T5 backend with KV cache. Owns three
/// `ort::Session`s (encoder + first-step decoder + with-past
/// decoder). Interior `Mutex` for the same reason
/// `OrtT5Backend` uses it — `ort::Session` is `Send + !Sync`.
pub struct OrtT5PastKvBackend {
    encoder: Mutex<Session>,
    decoder_first: Mutex<Session>,
    decoder_with_past: Mutex<Session>,
    config: OrtT5PastKvConfig,
}

impl std::fmt::Debug for OrtT5PastKvBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrtT5PastKvBackend")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl OrtT5PastKvBackend {
    /// Load all three sessions from in-memory bytes.
    pub fn from_bytes(
        encoder_bytes: &[u8],
        decoder_first_bytes: &[u8],
        decoder_with_past_bytes: &[u8],
        config: OrtT5PastKvConfig,
    ) -> Result<Self, BackendError> {
        let encoder = Session::builder()
            .map_err(|e| BackendError::Load(format!("build encoder Session builder: {e}")))?
            .commit_from_memory(encoder_bytes)
            .map_err(|e| BackendError::Load(format!("commit encoder: {e}")))?;
        let decoder_first = Session::builder()
            .map_err(|e| BackendError::Load(format!("build decoder(first) builder: {e}")))?
            .commit_from_memory(decoder_first_bytes)
            .map_err(|e| BackendError::Load(format!("commit decoder(first): {e}")))?;
        let decoder_with_past = Session::builder()
            .map_err(|e| BackendError::Load(format!("build decoder(with-past) builder: {e}")))?
            .commit_from_memory(decoder_with_past_bytes)
            .map_err(|e| BackendError::Load(format!("commit decoder(with-past): {e}")))?;
        Ok(Self {
            encoder: Mutex::new(encoder),
            decoder_first: Mutex::new(decoder_first),
            decoder_with_past: Mutex::new(decoder_with_past),
            config,
        })
    }

    /// Run the encoder over `input_ids`, returning
    /// `(hidden_state, hidden_shape)`.
    fn run_encoder(&self, input_ids: &[u32]) -> Result<(Vec<f32>, Vec<i64>), BackendError> {
        let n = input_ids.len() as i64;
        if n == 0 {
            return Err(BackendError::PromptEncode(
                "OrtT5PastKvBackend: empty input_ids".into(),
            ));
        }
        let ids_i64: Vec<i64> = input_ids.iter().map(|&id| id as i64).collect();
        let mask_i64: Vec<i64> = vec![1; input_ids.len()];

        let ids_tensor = OrtTensor::from_array((vec![1i64, n], ids_i64))
            .map_err(|e| BackendError::EncoderRun(format!("build input_ids: {e}")))?;
        let mask_tensor = OrtTensor::from_array((vec![1i64, n], mask_i64))
            .map_err(|e| BackendError::EncoderRun(format!("build attention_mask: {e}")))?;

        let inputs = vec![
            (
                std::borrow::Cow::Owned(self.config.base.encoder_input_ids_name.clone()),
                SessionInputValue::from(DynValue::from(ids_tensor)),
            ),
            (
                std::borrow::Cow::Owned(self.config.base.encoder_attention_mask_name.clone()),
                SessionInputValue::from(DynValue::from(mask_tensor)),
            ),
        ];

        let mut sess = self.encoder.lock().unwrap();
        let outputs = sess
            .run(inputs)
            .map_err(|e| BackendError::EncoderRun(format!("ORT encoder run: {e}")))?;
        let hidden = outputs
            .get(self.config.base.encoder_hidden_states_output_name.as_str())
            .ok_or_else(|| {
                BackendError::EncoderRun(format!(
                    "encoder produced no `{}` output",
                    self.config.base.encoder_hidden_states_output_name
                ))
            })?;
        let (shape, data) = hidden
            .try_extract_tensor::<f32>()
            .map_err(|e| BackendError::EncoderRun(format!("extract hidden: {e}")))?;
        Ok((data.to_vec(), (*shape).to_vec()))
    }

    /// First decode step — runs `decoder_model.onnx` with the
    /// full encoder state, returns the sampled token + the
    /// per-layer KV state (both self + cross).
    fn run_decoder_first(
        &self,
        decoder_ids: &[u32],
        encoder_hidden: &[f32],
        encoder_hidden_shape: &[i64],
        encoder_input_len: usize,
    ) -> Result<(u32, Vec<T5KvLayer>), BackendError> {
        let m = decoder_ids.len() as i64;
        let dec_ids_i64: Vec<i64> = decoder_ids.iter().map(|&id| id as i64).collect();
        let dec_ids_tensor = OrtTensor::from_array((vec![1i64, m], dec_ids_i64))
            .map_err(|e| BackendError::DecoderRun(format!("build decoder input_ids: {e}")))?;
        let hidden_tensor = OrtTensor::from_array((
            encoder_hidden_shape.to_vec(),
            encoder_hidden.to_vec(),
        ))
        .map_err(|e| BackendError::DecoderRun(format!("build encoder_hidden_states: {e}")))?;
        let enc_mask: Vec<i64> = vec![1; encoder_input_len];
        let enc_mask_tensor =
            OrtTensor::from_array((vec![1i64, encoder_input_len as i64], enc_mask))
                .map_err(|e| BackendError::DecoderRun(format!("build encoder_attention_mask: {e}")))?;

        let inputs = vec![
            (
                std::borrow::Cow::Owned(self.config.base.decoder_input_ids_name.clone()),
                SessionInputValue::from(DynValue::from(dec_ids_tensor)),
            ),
            (
                std::borrow::Cow::Owned(
                    self.config.base.decoder_encoder_hidden_states_input_name.clone(),
                ),
                SessionInputValue::from(DynValue::from(hidden_tensor)),
            ),
            (
                std::borrow::Cow::Owned(
                    self.config.base.decoder_encoder_attention_mask_input_name.clone(),
                ),
                SessionInputValue::from(DynValue::from(enc_mask_tensor)),
            ),
        ];

        let mut sess = self.decoder_first.lock().unwrap();
        let outputs = sess
            .run(inputs)
            .map_err(|e| BackendError::DecoderRun(format!("ORT decoder(first) run: {e}")))?;
        let sampled = sample_logits(&outputs, &self.config.base.decoder_logits_output_name)?;
        let kv = collect_kv_state_first(&outputs, &self.config.naming, self.config.num_layers)?;
        Ok((sampled, kv))
    }

    /// Subsequent step — runs `decoder_with_past_model.onnx`
    /// with just the last sampled token + the accumulated KV
    /// state. Returns the sampled token + refreshed self-KV
    /// state (cross-KV stays as-is, no output to update it).
    fn run_decoder_with_past(
        &self,
        last_token: u32,
        encoder_input_len: usize,
        past_len: u32,
        mut kv: Vec<T5KvLayer>,
    ) -> Result<(u32, Vec<T5KvLayer>), BackendError> {
        let dec_ids_tensor =
            OrtTensor::from_array((vec![1i64, 1], vec![last_token as i64]))
                .map_err(|e| BackendError::DecoderRun(format!("build input_ids: {e}")))?;
        // encoder_attention_mask still needed on the with-past
        // decoder to size the cross-attention mask.
        let enc_mask: Vec<i64> = vec![1; encoder_input_len];
        let enc_mask_tensor =
            OrtTensor::from_array((vec![1i64, encoder_input_len as i64], enc_mask))
                .map_err(|e| BackendError::DecoderRun(format!("build encoder_attention_mask: {e}")))?;

        let mut inputs: Vec<(std::borrow::Cow<'static, str>, SessionInputValue<'static>)> = vec![
            (
                std::borrow::Cow::Owned(self.config.base.decoder_input_ids_name.clone()),
                SessionInputValue::from(DynValue::from(dec_ids_tensor)),
            ),
            (
                std::borrow::Cow::Owned(
                    self.config.base.decoder_encoder_attention_mask_input_name.clone(),
                ),
                SessionInputValue::from(DynValue::from(enc_mask_tensor)),
            ),
        ];

        // Thread every layer's past KV back in as inputs.
        for (i, layer) in kv.iter().enumerate() {
            let sk = OrtTensor::from_array((layer.self_key_shape.clone(), layer.self_key_data.clone()))
                .map_err(|e| BackendError::DecoderRun(format!("build past self_key[{i}]: {e}")))?;
            let sv = OrtTensor::from_array((layer.self_value_shape.clone(), layer.self_value_data.clone()))
                .map_err(|e| BackendError::DecoderRun(format!("build past self_value[{i}]: {e}")))?;
            let ck = OrtTensor::from_array((layer.cross_key_shape.clone(), layer.cross_key_data.clone()))
                .map_err(|e| BackendError::DecoderRun(format!("build past cross_key[{i}]: {e}")))?;
            let cv = OrtTensor::from_array((layer.cross_value_shape.clone(), layer.cross_value_data.clone()))
                .map_err(|e| BackendError::DecoderRun(format!("build past cross_value[{i}]: {e}")))?;
            inputs.push((
                std::borrow::Cow::Owned(self.config.naming.past_self_key_for(i)),
                SessionInputValue::from(DynValue::from(sk)),
            ));
            inputs.push((
                std::borrow::Cow::Owned(self.config.naming.past_self_value_for(i)),
                SessionInputValue::from(DynValue::from(sv)),
            ));
            inputs.push((
                std::borrow::Cow::Owned(self.config.naming.past_cross_key_for(i)),
                SessionInputValue::from(DynValue::from(ck)),
            ));
            inputs.push((
                std::borrow::Cow::Owned(self.config.naming.past_cross_value_for(i)),
                SessionInputValue::from(DynValue::from(cv)),
            ));
        }
        let _ = past_len; // kept for interface symmetry with decoder-only KV, not needed by the with-past decoder itself (self KV shape encodes past_len).

        let mut sess = self.decoder_with_past.lock().unwrap();
        let outputs = sess
            .run(inputs)
            .map_err(|e| BackendError::DecoderRun(format!("ORT decoder(with-past) run: {e}")))?;
        let sampled = sample_logits(&outputs, &self.config.base.decoder_logits_output_name)?;

        // Update self-KV only. Cross-KV stays as-is (the with-
        // past decoder doesn't emit updated cross tensors).
        for (i, layer) in kv.iter_mut().enumerate() {
            let sk_name = self.config.naming.present_self_key_for(i);
            let sv_name = self.config.naming.present_self_value_for(i);
            let sk_val = outputs.get(&sk_name).ok_or_else(|| {
                BackendError::DecoderRun(format!(
                    "with-past decoder produced no `{sk_name}` — expected {} layers",
                    self.config.num_layers
                ))
            })?;
            let sv_val = outputs.get(&sv_name).ok_or_else(|| {
                BackendError::DecoderRun(format!(
                    "with-past decoder produced no `{sv_name}` — expected {} layers",
                    self.config.num_layers
                ))
            })?;
            let (sk_shape, sk_data) = sk_val
                .try_extract_tensor::<f32>()
                .map_err(|e| BackendError::DecoderRun(format!("extract present self_key[{i}]: {e}")))?;
            let (sv_shape, sv_data) = sv_val
                .try_extract_tensor::<f32>()
                .map_err(|e| BackendError::DecoderRun(format!("extract present self_value[{i}]: {e}")))?;
            layer.self_key_shape = (*sk_shape).to_vec();
            layer.self_key_data = sk_data.to_vec();
            layer.self_value_shape = (*sv_shape).to_vec();
            layer.self_value_data = sv_data.to_vec();
        }
        Ok((sampled, kv))
    }
}

impl T5Backend for OrtT5PastKvBackend {
    fn generate(
        &self,
        _prompt: &str,
        _options: &SamplingOptions,
    ) -> Result<Vec<GenerationEvent>, BackendError> {
        Err(BackendError::PromptEncode(
            "OrtT5PastKvBackend has no tokenizer wired (slice 2.5 pre-tokenizer); use generate_from_ids".into(),
        ))
    }

    fn embed(&self, _text: &str) -> Result<Vec<f32>, BackendError> {
        Err(BackendError::Embed(
            "OrtT5PastKvBackend has no tokenizer wired (slice 2.5 pre-tokenizer); use embed_from_ids".into(),
        ))
    }

    fn generate_from_ids(
        &self,
        input_ids: &[u32],
        options: &SamplingOptions,
    ) -> Result<Vec<GenerationEvent>, BackendError> {
        if input_ids.is_empty() {
            return Err(BackendError::PromptEncode(
                "OrtT5PastKvBackend: empty input_ids".into(),
            ));
        }
        let (hidden, hidden_shape) = self.run_encoder(input_ids)?;
        let max_tokens = options
            .max_tokens
            .unwrap_or(64)
            .min(self.config.base.max_generation_tokens)
            .max(1) as usize;

        let mut events: Vec<GenerationEvent> = Vec::with_capacity(max_tokens + 1);
        let mut stop = StopReason::MaxTokens;

        // First step: decoder_model.onnx with pad token.
        let (mut last_token, mut kv) = self.run_decoder_first(
            &[self.config.base.decoder_start_token_id],
            &hidden,
            &hidden_shape,
            input_ids.len(),
        )?;
        let mut past_len: u32 = 1;
        if last_token == self.config.base.eos_token_id {
            events.push(GenerationEvent::Done(StopReason::StopToken));
            return Ok(events);
        }
        events.push(GenerationEvent::Token(format!("{last_token} ")));

        // Subsequent steps: decoder_with_past_model.onnx with
        // just the last-sampled token + the accumulated KV.
        for _ in 1..max_tokens {
            let (next, updated_kv) = self.run_decoder_with_past(
                last_token,
                input_ids.len(),
                past_len,
                kv,
            )?;
            kv = updated_kv;
            past_len += 1;
            if next == self.config.base.eos_token_id {
                stop = StopReason::StopToken;
                break;
            }
            events.push(GenerationEvent::Token(format!("{next} ")));
            last_token = next;
        }
        events.push(GenerationEvent::Done(stop));
        Ok(events)
    }

    fn embed_from_ids(&self, input_ids: &[u32]) -> Result<Vec<f32>, BackendError> {
        if input_ids.is_empty() {
            return Err(BackendError::Embed(
                "OrtT5PastKvBackend: empty input_ids".into(),
            ));
        }
        // Same pooling shape as slice 2 — mean-pool + L2-normalize
        // over the encoder's [1, N, hidden] output. The with-past
        // decoder is irrelevant here.
        let (hidden, shape) = self.run_encoder(input_ids)?;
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
        let norm = pooled.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm > 0.0 {
            for p in pooled.iter_mut() {
                *p /= norm;
            }
        }
        Ok(pooled)
    }
}

/// Extract logits from a session-outputs bundle + sample greedy.
fn sample_logits(outputs: &SessionOutputs, logits_name: &str) -> Result<u32, BackendError> {
    let logits = outputs.get(logits_name).ok_or_else(|| {
        BackendError::DecoderRun(format!("decoder produced no `{logits_name}` output"))
    })?;
    let (shape, data) = logits
        .try_extract_tensor::<f32>()
        .map_err(|e| BackendError::DecoderRun(format!("extract logits: {e}")))?;
    let last_slice = extract_last_position_logits(&shape, &data)
        .map_err(BackendError::DecoderRun)?;
    sample_greedy(&last_slice).ok_or_else(|| BackendError::DecoderRun("empty logits slice".into()))
}

/// Collect the per-layer split KV state from the first-step
/// decoder's outputs. Every layer must have all four present
/// tensors (`self.{key,value}` + `cross.{key,value}`) — the
/// slice-2 no-cache decoder discards them, this slice keeps
/// them.
fn collect_kv_state_first(
    outputs: &SessionOutputs,
    naming: &T5PastKvNaming,
    num_layers: usize,
) -> Result<Vec<T5KvLayer>, BackendError> {
    let mut kv = Vec::with_capacity(num_layers);
    for i in 0..num_layers {
        let sk_name = naming.present_self_key_for(i);
        let sv_name = naming.present_self_value_for(i);
        let ck_name = naming.present_cross_key_for(i);
        let cv_name = naming.present_cross_value_for(i);
        let sk = outputs.get(&sk_name).ok_or_else(|| {
            BackendError::DecoderRun(format!(
                "first decoder produced no `{sk_name}` — check num_layers={num_layers} + naming templates"
            ))
        })?;
        let sv = outputs.get(&sv_name).ok_or_else(|| {
            BackendError::DecoderRun(format!("first decoder produced no `{sv_name}`"))
        })?;
        let ck = outputs.get(&ck_name).ok_or_else(|| {
            BackendError::DecoderRun(format!("first decoder produced no `{ck_name}`"))
        })?;
        let cv = outputs.get(&cv_name).ok_or_else(|| {
            BackendError::DecoderRun(format!("first decoder produced no `{cv_name}`"))
        })?;
        let (sk_shape, sk_data) = sk
            .try_extract_tensor::<f32>()
            .map_err(|e| BackendError::DecoderRun(format!("extract self_key[{i}]: {e}")))?;
        let (sv_shape, sv_data) = sv
            .try_extract_tensor::<f32>()
            .map_err(|e| BackendError::DecoderRun(format!("extract self_value[{i}]: {e}")))?;
        let (ck_shape, ck_data) = ck
            .try_extract_tensor::<f32>()
            .map_err(|e| BackendError::DecoderRun(format!("extract cross_key[{i}]: {e}")))?;
        let (cv_shape, cv_data) = cv
            .try_extract_tensor::<f32>()
            .map_err(|e| BackendError::DecoderRun(format!("extract cross_value[{i}]: {e}")))?;
        kv.push(T5KvLayer {
            self_key_shape: (*sk_shape).to_vec(),
            self_key_data: sk_data.to_vec(),
            self_value_shape: (*sv_shape).to_vec(),
            self_value_data: sv_data.to_vec(),
            cross_key_shape: (*ck_shape).to_vec(),
            cross_key_data: ck_data.to_vec(),
            cross_value_shape: (*cv_shape).to_vec(),
            cross_value_data: cv_data.to_vec(),
        });
    }
    Ok(kv)
}

/// Extract the `[vocab]` slice of the last-position logits from
/// a `[1, N, vocab]` output. Mirrors slice 2's private helper.
fn extract_last_position_logits(shape: &[i64], data: &[f32]) -> Result<Vec<f32>, String> {
    if shape.len() != 3 {
        return Err(format!(
            "expected [1, N, vocab] output, got rank {}",
            shape.len()
        ));
    }
    if shape[0] != 1 {
        return Err(format!("expected batch=1, got {}", shape[0]));
    }
    let seq = shape[1];
    let vocab = shape[2] as usize;
    if seq == 0 {
        return Err("output sequence length is 0".into());
    }
    let expected = (seq as usize) * vocab;
    if data.len() != expected {
        return Err(format!(
            "size mismatch: shape {seq}×{vocab} = {expected}, data {}",
            data.len()
        ));
    }
    let last_start = (seq as usize - 1) * vocab;
    Ok(data[last_start..last_start + vocab].to_vec())
}

/// Argmax over a flat `[vocab]` slice of f32 logits.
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
    fn naming_defaults_match_hf_export_split() {
        let n = T5PastKvNaming::default();
        assert_eq!(n.past_self_key_for(3), "past_key_values.3.decoder.key");
        assert_eq!(n.past_cross_value_for(0), "past_key_values.0.encoder.value");
        assert_eq!(n.present_self_key_for(11), "present.11.decoder.key");
        assert_eq!(n.present_cross_value_for(0), "present.0.encoder.value");
    }

    #[test]
    fn naming_supports_custom_templates() {
        let mut n = T5PastKvNaming::default();
        n.past_self_key = "past.self.key.{i}".into();
        assert_eq!(n.past_self_key_for(2), "past.self.key.2");
    }

    #[test]
    fn config_with_num_layers_uses_default_naming_and_base() {
        let c = OrtT5PastKvConfig::with_num_layers(6);
        assert_eq!(c.num_layers, 6);
        assert_eq!(c.base.decoder_start_token_id, 0);
        assert_eq!(c.base.eos_token_id, 1);
        assert_eq!(c.naming.past_self_key, "past_key_values.{i}.decoder.key");
    }

    #[test]
    fn extract_last_position_logits_returns_final_slice() {
        let shape = vec![1, 2, 3];
        let data: Vec<f32> = vec![0.0, 0.1, 0.2, 0.3, 0.4, 0.5];
        let out = extract_last_position_logits(&shape, &data).unwrap();
        assert_eq!(out, vec![0.3, 0.4, 0.5]);
    }

    #[test]
    fn extract_last_position_logits_size_mismatch_errors() {
        let err = extract_last_position_logits(&[1, 2, 3], &[0.0; 5]).unwrap_err();
        assert!(err.contains("size mismatch"));
    }

    #[test]
    fn extract_last_position_logits_zero_seq_errors() {
        let err = extract_last_position_logits(&[1, 0, 3], &[]).unwrap_err();
        assert!(err.contains("sequence length"));
    }

    #[test]
    fn extract_last_position_logits_batch_not_one_errors() {
        let err = extract_last_position_logits(&[2, 1, 3], &[0.0; 6]).unwrap_err();
        assert!(err.contains("batch=1"));
    }

    #[test]
    fn sample_greedy_argmax() {
        assert_eq!(sample_greedy(&[0.1, 0.4, 0.3]), Some(1));
        assert_eq!(sample_greedy(&[]), None);
    }

    #[test]
    fn t5_kv_layer_default_is_empty() {
        let l = T5KvLayer::default();
        assert!(l.self_key_shape.is_empty());
        assert!(l.cross_value_data.is_empty());
    }
}
