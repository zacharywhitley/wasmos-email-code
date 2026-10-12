//! Slice 4.5 — the KV-cached sibling of
//! `cognition-t5-component-ort`.
//!
//! Same `tegmentum:ai/text-generation` export as slice 4, but
//! the decoder loop threads T5's split self/cross-attention KV
//! cache through three ORT sessions so per-step cost drops
//! from O(M) (replay-the-full-sequence) to O(1) (past-KV read).
//!
//! # Three sessions
//!
//!   * `encoder_model.onnx` — runs once per prompt.
//!   * `decoder_model.onnx` — first decode step (`past = empty`).
//!     Emits self- + cross-attention KV as
//!     `present.<i>.decoder.{key,value}` + `present.<i>.
//!     encoder.{key,value}`.
//!   * `decoder_with_past_model.onnx` — subsequent steps.
//!     Takes self + cross KV as past inputs, emits refreshed
//!     self KV. Cross KV is invariant — reused as-is.
//!
//! Mirrors the shape cognition-t5::ort_rt_past_kv already
//! ships (same naming templates, same self/cross split); this
//! crate is that logic transliterated onto the guest side
//! against host:onnx-runtime's NamedTensor primitives.

#[cfg(target_arch = "wasm32")]
#[allow(warnings)]
mod bindings {
    wit_bindgen::generate!({
        world: "t5-component-ort-past-kv",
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
    const DEFAULT_DECODER_WITH_PAST: &str = "decoder_with_past_model.onnx";
    const MAX_GENERATION_TOKENS: u32 = 512;

    thread_local! {
        static SESSION: RefCell<Option<LoadedSessions>> = const { RefCell::new(None) };
    }

    struct LoadedSessions {
        encoder: host::Session,
        decoder_first: host::Session,
        decoder_with_past: host::Session,
        decoder_start_token: u32,
        eos_token: u32,
        num_layers: u32,
    }

    /// Per-layer KV cache the decoder loop threads between
    /// steps. Fields mirror cognition-t5::ort_rt_past_kv::
    /// T5KvLayer 1:1.
    #[derive(Clone)]
    struct KvLayer {
        self_key_shape: Vec<u32>,
        self_key_data: Vec<f32>,
        self_value_shape: Vec<u32>,
        self_value_data: Vec<f32>,
        cross_key_shape: Vec<u32>,
        cross_key_data: Vec<f32>,
        cross_value_shape: Vec<u32>,
        cross_value_data: Vec<f32>,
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
            // Tokenize via the plugged-in tokenizer provider.
            // tegmentum:tokenizer's encode() returns an
            // Encoding record with .ids + per-token metadata;
            // we only need .ids for the ORT input. Special-
            // token insertion (T5's </s>) is the provider's
            // responsibility.
            let encoding = tok::encode(prompt)
                .map_err(|e| format!("tokenizer.encode: {}", tokenize_err(e)))?;
            let input_ids = encoding.ids;
            if input_ids.is_empty() {
                return Err("tokenizer produced empty ids".into());
            }

            let (hidden, hidden_shape) = run_encoder(&s.encoder, &input_ids)?;
            let max_tokens = options
                .max_tokens
                .unwrap_or(64)
                .min(MAX_GENERATION_TOKENS)
                .max(1) as usize;

            let mut generated_ids: Vec<u32> = Vec::with_capacity(max_tokens);
            let mut stop = tg::StopReason::MaxTokens;

            // ── Step 1: decoder_first ────────────────────────
            let (mut last_token, mut kv) = run_decoder_first(
                &s.decoder_first,
                &[s.decoder_start_token],
                &hidden,
                &hidden_shape,
                input_ids.len(),
                s.num_layers as usize,
            )?;
            if last_token == s.eos_token {
                let text = detokenize(&generated_ids)?;
                return Ok(vec![
                    tg::Event::Token(text),
                    tg::Event::Done(tg::StopReason::StopToken),
                ]);
            }
            generated_ids.push(last_token);

            // Framework §46 / §66 zero-copy: upload every input that
            // repeats across decode steps as host-cached tensors —
            // cross-KV (never changes after decoder_first),
            // encoder_hidden (only shape metadata inside the
            // with-past decoder), and the INITIAL self-KV coming
            // out of decoder_first.  Every subsequent
            // `run_decoder_with_past` references them by handle;
            // its `handle-outputs` captures the new self-KV so
            // the next step feeds the update straight back
            // without materialising `Vec<f32>` across the wasm
            // boundary either direction.
            //
            // See `docs/bench-snapshots/mobilenetv2-2026-09-15-report.md`
            // "T5 past-kv regression root cause" for the numbers
            // this fixes.
            let (persistent, mut self_kv_handles) = upload_persistent_inputs(
                &s.decoder_with_past,
                &hidden,
                &hidden_shape,
                &kv,
            )?;

            // Pre-compute the input + output name lists for
            // self-KV so we don't re-allocate every step.
            let self_kv_input_names: Vec<String> = (0..s.num_layers as usize)
                .flat_map(|i| {
                    [
                        format!("past_key_values.{i}.decoder.key"),
                        format!("past_key_values.{i}.decoder.value"),
                    ]
                })
                .collect();
            let self_kv_output_names: Vec<String> = (0..s.num_layers as usize)
                .flat_map(|i| {
                    [
                        format!("present.{i}.decoder.key"),
                        format!("present.{i}.decoder.value"),
                    ]
                })
                .collect();

            // ── Steps 2..N: decoder_with_past ────────────────
            for _ in 1..max_tokens {
                let (next, new_self_kv) = run_decoder_with_past(
                    &s.decoder_with_past,
                    last_token,
                    input_ids.len(),
                    &persistent,
                    &self_kv_input_names,
                    &self_kv_handles,
                    &self_kv_output_names,
                )?;
                // `new_self_kv` replaces the previous handles.
                // Old handles drop at assignment time → satisfier
                // releases their cached DynValues.
                self_kv_handles = new_self_kv;
                if next == s.eos_token {
                    stop = tg::StopReason::StopToken;
                    break;
                }
                generated_ids.push(next);
                last_token = next;
            }

            let text = detokenize(&generated_ids)?;
            Ok(vec![tg::Event::Token(text), tg::Event::Done(stop)])
        })
    }

    fn detokenize(ids: &[u32]) -> Result<String, String> {
        tok::decode(ids)
            .map_err(|e| format!("tokenizer.decode: {}", tokenize_err(e)))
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
        let outputs = session
            .run(&inputs)
            .map_err(|e| format!("encoder run: {}", runtime_err_to_string(e)))?;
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

    fn run_decoder_first(
        session: &host::Session,
        decoder_ids: &[u32],
        encoder_hidden: &[f32],
        encoder_hidden_shape: &[u32],
        encoder_input_len: usize,
        num_layers: usize,
    ) -> Result<(u32, Vec<KvLayer>), String> {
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
            .map_err(|e| format!("decoder(first) run: {}", runtime_err_to_string(e)))?;
        let sampled = sample_logits(&outputs, "logits")?;
        let kv = collect_kv_state_first(&outputs, num_layers)?;
        Ok((sampled, kv))
    }

    /// Persistent inputs for the with-past decoder — all uploaded
    /// once after `decoder_first`.  Every `run_decoder_with_past`
    /// call references these by handle via
    /// `session.run-borrowed-into-handles` instead of re-marshalling
    /// their payloads.  The `Vec` order pairs positionally with the
    /// `names` list.
    struct PersistentUploads {
        /// `encoder_hidden_states` + 12 cross-KV tensors (6 layers ×
        /// K + V).  Order: encoder_hidden, then for each layer i in
        /// 0..num_layers: encoder.key[i], encoder.value[i].
        handles: Vec<host::TensorHandle>,
        names: Vec<String>,
    }

    /// Upload every persistent input to the with-past decoder AND
    /// prime the self-KV loopback with the initial values coming
    /// out of `decoder_first`.  Returns:
    ///
    /// - `PersistentUploads` (encoder_hidden + cross-KV): fed as
    ///   the `uploaded` block on every subsequent call.
    /// - `Vec<TensorHandle>` (initial self-KV): fed as the SECOND
    ///   half of `uploaded` on the first decode step, then
    ///   replaced each step by the returned self-KV handles.  The
    ///   order matches `self_kv_input_names` in [`run_generate`]:
    ///   for each layer i in 0..num_layers, self.decoder.key then
    ///   self.decoder.value.
    fn upload_persistent_inputs(
        session: &host::Session,
        encoder_hidden: &[f32],
        encoder_hidden_shape: &[u32],
        kv: &[KvLayer],
    ) -> Result<(PersistentUploads, Vec<host::TensorHandle>), String> {
        let mut names: Vec<String> = Vec::with_capacity(1 + 2 * kv.len());
        let mut handles: Vec<host::TensorHandle> = Vec::with_capacity(1 + 2 * kv.len());

        // encoder_hidden_states — Optimum's with-past decoder walks
        // it for shape metadata every step, so we upload it once
        // and reference by handle.
        let enc_hidden_named = host::NamedTensor {
            name: "encoder_hidden_states".into(),
            value: host::Tensor {
                shape: encoder_hidden_shape.to_vec(),
                data: host::TensorData::Float32(encoder_hidden.to_vec()),
            },
        };
        let handle = session
            .upload(&enc_hidden_named)
            .map_err(|e| format!("upload encoder_hidden_states: {}", runtime_err_to_string(e)))?;
        names.push("encoder_hidden_states".into());
        handles.push(handle);

        // Cross-KV — the encoder-side KV never updates after
        // decoder_first (the with-past decoder doesn't emit new
        // `present.encoder.*` outputs), so upload once per layer.
        for (i, layer) in kv.iter().enumerate() {
            let ck_name = format!("past_key_values.{i}.encoder.key");
            let cv_name = format!("past_key_values.{i}.encoder.value");
            let ck_named = host::NamedTensor {
                name: ck_name.clone(),
                value: host::Tensor {
                    shape: layer.cross_key_shape.clone(),
                    data: host::TensorData::Float32(layer.cross_key_data.clone()),
                },
            };
            let cv_named = host::NamedTensor {
                name: cv_name.clone(),
                value: host::Tensor {
                    shape: layer.cross_value_shape.clone(),
                    data: host::TensorData::Float32(layer.cross_value_data.clone()),
                },
            };
            let ck_handle = session
                .upload(&ck_named)
                .map_err(|e| format!("upload {ck_name}: {}", runtime_err_to_string(e)))?;
            let cv_handle = session
                .upload(&cv_named)
                .map_err(|e| format!("upload {cv_name}: {}", runtime_err_to_string(e)))?;
            names.push(ck_name);
            handles.push(ck_handle);
            names.push(cv_name);
            handles.push(cv_handle);
        }

        // Prime the self-KV loopback with decoder_first's output.
        // These are the LAST marshal of self-KV values through the
        // wasm boundary; every subsequent step reads them by
        // handle via `run_borrowed_into_handles`'s captured outputs.
        let mut self_kv_handles: Vec<host::TensorHandle> =
            Vec::with_capacity(2 * kv.len());
        for (i, layer) in kv.iter().enumerate() {
            let sk_name = format!("past_key_values.{i}.decoder.key");
            let sv_name = format!("past_key_values.{i}.decoder.value");
            let sk_named = host::NamedTensor {
                name: sk_name.clone(),
                value: host::Tensor {
                    shape: layer.self_key_shape.clone(),
                    data: host::TensorData::Float32(layer.self_key_data.clone()),
                },
            };
            let sv_named = host::NamedTensor {
                name: sv_name.clone(),
                value: host::Tensor {
                    shape: layer.self_value_shape.clone(),
                    data: host::TensorData::Float32(layer.self_value_data.clone()),
                },
            };
            let sk_handle = session
                .upload(&sk_named)
                .map_err(|e| format!("upload {sk_name}: {}", runtime_err_to_string(e)))?;
            let sv_handle = session
                .upload(&sv_named)
                .map_err(|e| format!("upload {sv_name}: {}", runtime_err_to_string(e)))?;
            self_kv_handles.push(sk_handle);
            self_kv_handles.push(sv_handle);
        }

        Ok((PersistentUploads { handles, names }, self_kv_handles))
    }

    fn run_decoder_with_past(
        session: &host::Session,
        last_token: u32,
        encoder_input_len: usize,
        persistent: &PersistentUploads,
        self_kv_input_names: &[String],
        self_kv_handles: &[host::TensorHandle],
        self_kv_output_names: &[String],
    ) -> Result<(u32, Vec<host::TensorHandle>), String> {
        let dec_ids_i64: Vec<i64> = vec![last_token as i64];
        let enc_mask: Vec<i64> = vec![1; encoder_input_len];

        // Fresh inputs — just the two i64 shape metadata now that
        // self-KV loops through host-side handles.
        let fresh = vec![
            host::NamedTensor {
                name: "input_ids".into(),
                value: host::Tensor {
                    shape: vec![1, 1],
                    data: host::TensorData::Int64(dec_ids_i64),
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

        // Uploaded inputs: persistent (encoder_hidden + cross-KV)
        // followed by the current step's self-KV.  Both blocks
        // travel by handle; no payload marshal in either
        // direction.
        let mut upload_names: Vec<String> = Vec::with_capacity(
            persistent.names.len() + self_kv_input_names.len(),
        );
        upload_names.extend(persistent.names.iter().cloned());
        upload_names.extend(self_kv_input_names.iter().cloned());
        let mut handle_refs: Vec<&host::TensorHandle> = Vec::with_capacity(
            persistent.handles.len() + self_kv_handles.len(),
        );
        handle_refs.extend(persistent.handles.iter());
        handle_refs.extend(self_kv_handles.iter());

        let (fresh_out, new_self_kv) = session
            .run_borrowed_into_handles(
                &upload_names,
                &handle_refs,
                &fresh,
                self_kv_output_names,
            )
            .map_err(|e| {
                format!("decoder(with-past) run-borrowed-into-handles: {}", runtime_err_to_string(e))
            })?;
        // `fresh_out` now only carries `logits` (the sole non-KV
        // output).  self-KV outputs were captured as handles and
        // returned via `new_self_kv`.
        let sampled = sample_logits(&fresh_out, "logits")?;
        Ok((sampled, new_self_kv))
    }

    fn collect_kv_state_first(
        outputs: &[host::NamedTensor],
        num_layers: usize,
    ) -> Result<Vec<KvLayer>, String> {
        let mut kv = Vec::with_capacity(num_layers);
        for i in 0..num_layers {
            let sk_name = format!("present.{i}.decoder.key");
            let sv_name = format!("present.{i}.decoder.value");
            let ck_name = format!("present.{i}.encoder.key");
            let cv_name = format!("present.{i}.encoder.value");
            let sk = pick_named(outputs, &sk_name).ok_or_else(|| {
                format!(
                    "first decoder produced no `{sk_name}` — check num_layers={num_layers} + naming"
                )
            })?;
            let sv = pick_named(outputs, &sv_name).ok_or_else(|| {
                format!("first decoder produced no `{sv_name}`")
            })?;
            let ck = pick_named(outputs, &ck_name).ok_or_else(|| {
                format!("first decoder produced no `{ck_name}`")
            })?;
            let cv = pick_named(outputs, &cv_name).ok_or_else(|| {
                format!("first decoder produced no `{cv_name}`")
            })?;
            let sk_data = match sk.value.data {
                host::TensorData::Float32(v) => v,
                _ => return Err(format!("self_key[{i}] was not float32")),
            };
            let sv_data = match sv.value.data {
                host::TensorData::Float32(v) => v,
                _ => return Err(format!("self_value[{i}] was not float32")),
            };
            let ck_data = match ck.value.data {
                host::TensorData::Float32(v) => v,
                _ => return Err(format!("cross_key[{i}] was not float32")),
            };
            let cv_data = match cv.value.data {
                host::TensorData::Float32(v) => v,
                _ => return Err(format!("cross_value[{i}] was not float32")),
            };
            kv.push(KvLayer {
                self_key_shape: sk.value.shape,
                self_key_data: sk_data,
                self_value_shape: sv.value.shape,
                self_value_data: sv_data,
                cross_key_shape: ck.value.shape,
                cross_key_data: ck_data,
                cross_value_shape: cv.value.shape,
                cross_value_data: cv_data,
            });
        }
        Ok(kv)
    }

    fn sample_logits(outputs: &[host::NamedTensor], logits_name: &str) -> Result<u32, String> {
        let logits = pick_named(outputs, logits_name)
            .or_else(|| outputs.iter().next().map(clone_named))
            .ok_or_else(|| format!("decoder returned no `{logits_name}` output"))?;
        let shape = logits.value.shape;
        let data = match logits.value.data {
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

    fn pick_named(outputs: &[host::NamedTensor], wanted: &str) -> Option<host::NamedTensor> {
        outputs.iter().find(|t| t.name == wanted).map(clone_named)
    }

    fn clone_named(t: &host::NamedTensor) -> host::NamedTensor {
        host::NamedTensor {
            name: t.name.clone(),
            value: host::Tensor {
                shape: t.value.shape.clone(),
                data: clone_tensor_data(&t.value.data),
            },
        }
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
        let dec_first_path = dir.join(
            std::env::var("DECODER_FILE").unwrap_or_else(|_| DEFAULT_DECODER.into()),
        );
        let dec_past_path = dir.join(
            std::env::var("DECODER_WITH_PAST_FILE")
                .unwrap_or_else(|_| DEFAULT_DECODER_WITH_PAST.into()),
        );

        let enc_bytes = fs::read(&enc_path)
            .map_err(|e| format!("failed to read encoder at {enc_path:?}: {e}"))?;
        let encoder = host::Session::load(&enc_bytes).map_err(|e| {
            format!("session.load({enc_path:?}): {}", runtime_err_to_string(e))
        })?;

        let dec_first_bytes = fs::read(&dec_first_path)
            .map_err(|e| format!("failed to read decoder at {dec_first_path:?}: {e}"))?;
        let decoder_first = host::Session::load(&dec_first_bytes).map_err(|e| {
            format!("session.load({dec_first_path:?}): {}", runtime_err_to_string(e))
        })?;

        let dec_past_bytes = fs::read(&dec_past_path).map_err(|e| {
            format!("failed to read decoder_with_past at {dec_past_path:?}: {e}")
        })?;
        let decoder_with_past = host::Session::load(&dec_past_bytes).map_err(|e| {
            format!(
                "session.load({dec_past_path:?}): {}",
                runtime_err_to_string(e)
            )
        })?;

        let decoder_start_token = parse_u32_env("T5_DECODER_START_TOKEN", 0);
        let eos_token = parse_u32_env("T5_EOS_TOKEN", 1);
        // Mandatory — the with-past decoder loop needs to
        // know how many present.<i>.* outputs to collect from
        // the first-step decoder. HF T5-small = 6, T5-base = 12,
        // T5-large = 24.
        let num_layers = parse_u32_env("T5_NUM_LAYERS", 6);

        Ok(LoadedSessions {
            encoder,
            decoder_first,
            decoder_with_past,
            decoder_start_token,
            eos_token,
            num_layers,
        })
    }

    fn parse_u32_env(key: &str, default: u32) -> u32 {
        std::env::var(key)
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(default)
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

    fn runtime_err_to_string(e: host::RuntimeError) -> String {
        match e {
            host::RuntimeError::InvalidModel(m) => format!("invalid-model: {m}"),
            host::RuntimeError::InvalidInput(m) => format!("invalid-input: {m}"),
            host::RuntimeError::ExecutionFailed(m) => format!("execution-failed: {m}"),
            host::RuntimeError::Unsupported(m) => format!("unsupported: {m}"),
            host::RuntimeError::InternalError(m) => format!("internal-error: {m}"),
        }
    }

    #[cfg(target_family = "wasm")]
    crate::bindings::export!(Component with_types_in crate::bindings);
}

// Native-side helpers so the pure logic (sample_greedy,
// mean_pool, unit_normalize) is unit-testable on any host.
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

/// Substitute `{i}` in a template. The naming templates cognition
/// -t5::ort_rt_past_kv exposes are format strings that the guest
/// substitutes per-layer. Kept pure so unit tests can exercise
/// the exact behaviour the guest relies on.
pub fn subst_layer_index(template: &str, layer: usize) -> String {
    template.replace("{i}", &layer.to_string())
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
        assert_eq!(mean_pool(&[], 0, 4), vec![0.0; 4]);
    }

    #[test]
    fn unit_normalize_produces_unit_vector() {
        let v = unit_normalize(vec![3.0, 4.0]);
        let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((n - 1.0).abs() < 1e-6);
    }

    #[test]
    fn unit_normalize_zero_stays_zero() {
        assert_eq!(unit_normalize(vec![0.0, 0.0, 0.0]), vec![0.0, 0.0, 0.0]);
    }

    #[test]
    fn subst_layer_index_replaces_placeholder() {
        assert_eq!(
            subst_layer_index("past_key_values.{i}.decoder.key", 3),
            "past_key_values.3.decoder.key"
        );
    }

    #[test]
    fn subst_layer_index_replaces_all_occurrences() {
        assert_eq!(
            subst_layer_index("layer.{i}.also.{i}", 7),
            "layer.7.also.7"
        );
    }

    #[test]
    fn subst_layer_index_zero_works() {
        assert_eq!(
            subst_layer_index("present.{i}.encoder.value", 0),
            "present.0.encoder.value"
        );
    }
}
