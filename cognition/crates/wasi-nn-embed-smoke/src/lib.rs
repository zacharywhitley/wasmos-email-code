//! `wasi-nn-embed-smoke` — wasm-side text-embedding smoke.
//!
//! One `tester.embed(fixtures-dir, model-path)` entry point:
//!
//!   1. Read `input_ids.bin`, `attention_mask.bin`, `token_type_ids.bin`
//!      from `fixtures-dir/` via `std::fs::read` (wasi:filesystem).
//!      Each file is a raw little-endian int64 array; the smoke
//!      reads `len/8` as the sequence length.
//!   2. Parse the encoding hint from `model-path`'s `?encoding=<x>`
//!      suffix (defaults to Onnx since e5-small-v2 is the v0.1 target).
//!   3. `wasi:nn::graph::load(model, encoding, target)` — the
//!      satisfier wac-plugged at compose time picks the runtime.
//!      Per-instance LRU graph cache (4 entries, same shape as the
//!      image-classify smoke) skips graph_load on cache hits.
//!   4. `ctx.compute(vec![("input_ids", …), ("attention_mask", …),
//!      ("token_type_ids", …)])` — three int64 tensors in, one f32
//!      tensor out (last_hidden_state = [seq_len × embedding_dim]).
//!   5. Flatten the output to a `list<f32>` in the WIT return, plus
//!      wall-clock ms + inferred seq_len + embedding_dim.
//!
//! # Fixture assumptions (v0.1)
//!
//! e5-small-v2: 3 int64 inputs (batch=1, seq_len=variable), one f32
//! output shape [1, seq_len, 384]. `scripts/tokenize-e5-small.py`
//! (planned follow-on) will emit the three `.bin` files from a text
//! string; v0.1 assumes they exist.

#[cfg(target_family = "wasm")]
mod smoke {
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-embed-smoke",
            path: "wit",
            generate_all,
        });
    }

    use bindings::wasi::nn::errors::Error as WasiError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    use bindings::exports::tegmentum::wasi_nn_embed_smoke::tester::{
        EmbedResult as WitEmbedResult, Guest as TesterGuest,
    };

    use std::cell::RefCell;

    // Per-instance graph cache — same 4-entry LRU as image-classify.
    // Keyed by (path, encoding). See
    // docs/wasi-nn-image-classify-smoke-cache (memory note) for the
    // design rationale.
    const GRAPH_CACHE_CAP: usize = 4;
    thread_local! {
        static GRAPH_CACHE: RefCell<Vec<GraphCacheEntry>> = const { RefCell::new(Vec::new()) };
    }

    struct GraphCacheEntry {
        key: GraphCacheKey,
        graph: graph::Graph,
    }

    #[derive(PartialEq, Eq, Clone)]
    struct GraphCacheKey {
        path: String,
        encoding: u8,
    }

    fn encoding_tag(e: GraphEncoding) -> u8 {
        match e {
            GraphEncoding::Openvino => 0,
            GraphEncoding::Onnx => 1,
            GraphEncoding::Tensorflow => 2,
            GraphEncoding::Pytorch => 3,
            GraphEncoding::Tensorflowlite => 4,
            GraphEncoding::Autodetect => 5,
            GraphEncoding::Ggml => 6,
        }
    }

    struct Component;

    fn wasi_err_string(e: &WasiError) -> String {
        format!("wasi:nn error {:?}: {}", e.code(), e.data())
    }

    fn parse_encoding(hint: &str) -> GraphEncoding {
        match hint.to_lowercase().as_str() {
            "" | "onnx" => GraphEncoding::Onnx,
            "pytorch" | "pte" => GraphEncoding::Pytorch,
            "tensorflowlite" | "tflite" => GraphEncoding::Tensorflowlite,
            _ => GraphEncoding::Autodetect,
        }
    }

    /// Read model bytes from either a wasi:filesystem preopen path OR
    /// (when the path starts with `model://`) the cognition-model-store
    /// wac-plugged at compose time. See wasi-nn-image-classify-smoke's
    /// twin function for the shape rationale.
    fn load_bytes(path: &str) -> Result<Vec<u8>, String> {
        if let Some(rest) = path.strip_prefix("model://") {
            return load_via_store(rest);
        }
        std::fs::read(path).map_err(|e| format!("read {path}: {e}"))
    }

    fn load_via_store(rest_after_scheme: &str) -> Result<Vec<u8>, String> {
        use bindings::tegmentum::cognition_model_store::store as store_iface;
        use bindings::tegmentum::cognition_model_store::types::{
            Constraints, Error as StoreError, ModelRef,
        };
        let (ns, rest) = rest_after_scheme
            .split_once('/')
            .ok_or_else(|| format!("model://{rest_after_scheme}: missing '/name' segment"))?;
        let (name, revision) = match rest.split_once('@') {
            Some((n, r)) => (n.to_string(), Some(r.to_string())),
            None => (rest.to_string(), None),
        };
        let model_ref = ModelRef {
            namespace: ns.to_string(),
            name,
            revision,
        };
        let constraints = Constraints {
            runtime: None,
            precision: None,
            target: None,
        };
        let artifact = store_iface::resolve(&model_ref, &constraints).map_err(|e| {
            let (k, m) = store_err_kind(&e);
            format!("store.resolve model://{rest_after_scheme}: {k}: {m}")
        })?;
        let size = artifact.size();
        artifact.read(0, size).map_err(|e| {
            let (k, m) = store_err_kind(&e);
            format!("artifact.read({size}): {k}: {m}")
        })
    }

    fn store_err_kind(
        e: &bindings::tegmentum::cognition_model_store::types::Error,
    ) -> (&'static str, String) {
        use bindings::tegmentum::cognition_model_store::types::Error as E;
        match e {
            E::UnknownModel(m) => ("unknown-model", m.clone()),
            E::NoMatchingArtifact(m) => ("no-matching-artifact", m.clone()),
            E::NotMaterialized(m) => ("not-materialized", m.clone()),
            E::Integrity(m) => ("integrity", m.clone()),
            E::Io(m) => ("io", m.clone()),
            E::BadManifest(m) => ("bad-manifest", m.clone()),
            E::Internal(m) => ("internal", m.clone()),
        }
    }

    /// Read a raw little-endian int64 tensor file. Returns the
    /// flattened bytes AND the element count (bytes/8).
    fn load_int64_tensor(path: &str) -> Result<(Vec<u8>, u32), String> {
        let bytes = load_bytes(path)?;
        if bytes.len() % 8 != 0 {
            return Err(format!("{path}: not a multiple of 8 bytes"));
        }
        let count = (bytes.len() / 8) as u32;
        Ok((bytes, count))
    }

    fn bytes_to_f32s(bytes: &[u8]) -> Vec<f32> {
        let n = bytes.len() / 4;
        let mut v = Vec::with_capacity(n);
        for i in 0..n {
            let off = i * 4;
            v.push(f32::from_le_bytes([
                bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3],
            ]));
        }
        v
    }

    /// Core embed step operating on a pre-fetched execution context.
    /// Extracted from `embed` so the bulk verb can reuse the same
    /// context across multiple fixture directories.
    fn embed_one(
        ctx: &graph::GraphExecutionContext,
        fixtures_dir: &str,
    ) -> Result<WitEmbedResult, String> {
        let input_ids_path = format!("{fixtures_dir}/input_ids.bin");
        let attn_mask_path = format!("{fixtures_dir}/attention_mask.bin");
        let token_types_path = format!("{fixtures_dir}/token_type_ids.bin");
        let (input_ids_bytes, seq_len) = load_int64_tensor(&input_ids_path)?;
        let (attn_mask_bytes, seq_len_am) = load_int64_tensor(&attn_mask_path)?;
        let (token_types_bytes, seq_len_tt) = load_int64_tensor(&token_types_path)?;
        if seq_len != seq_len_am || seq_len != seq_len_tt {
            return Err(format!(
                "fixture length mismatch: input_ids={seq_len} attention_mask={seq_len_am} token_type_ids={seq_len_tt}"
            ));
        }
        let dims: &[u32] = &[1, seq_len];
        let input_ids_tensor = Tensor::new(dims, TensorType::I64, &input_ids_bytes);
        let attn_mask_tensor = Tensor::new(dims, TensorType::I64, &attn_mask_bytes);
        let token_types_tensor = Tensor::new(dims, TensorType::I64, &token_types_bytes);

        let t0 = std::time::Instant::now();
        let outputs = ctx
            .compute(vec![
                ("input_ids".to_string(), input_ids_tensor),
                ("attention_mask".to_string(), attn_mask_tensor),
                ("token_type_ids".to_string(), token_types_tensor),
            ])
            .map_err(|e| format!("compute: {}", wasi_err_string(&e)))?;
        let inference_ms = t0.elapsed().as_micros() as f32 / 1000.0;

        let (name, out_tensor) = outputs
            .into_iter()
            .next()
            .ok_or_else(|| "compute returned zero outputs".to_string())?;
        let out_bytes = out_tensor.data();
        let out_f32s = bytes_to_f32s(&out_bytes);
        let expected_prefix = seq_len as usize;
        if out_f32s.len() % expected_prefix != 0 {
            return Err(format!(
                "output len {} not a multiple of seq_len {}",
                out_f32s.len(),
                seq_len
            ));
        }
        let embedding_dim = (out_f32s.len() / expected_prefix) as u32;

        Ok(WitEmbedResult {
            sequence_length: seq_len,
            embedding_dim,
            embeddings: out_f32s,
            inference_ms,
            note: format!(
                "dims=[1,{seq_len},{embedding_dim}] dtype=fp32 output_name={name}"
            ),
        })
    }

    /// Resolve (or install) a cached execution context for the
    /// given model path + encoding. Extracted so `embed` and
    /// `embed_batch` share the LRU-graph-cache flow.
    fn get_or_load_ctx(
        model_path_clean: &str,
        encoding: GraphEncoding,
    ) -> Result<graph::GraphExecutionContext, String> {
        let cache_key = GraphCacheKey {
            path: model_path_clean.to_string(),
            encoding: encoding_tag(encoding),
        };
        GRAPH_CACHE.with(|cell| -> Result<graph::GraphExecutionContext, String> {
            let hit_idx = cell.borrow().iter().position(|e| e.key == cache_key);
            if let Some(idx) = hit_idx {
                if idx > 0 {
                    let entry = cell.borrow_mut().remove(idx);
                    cell.borrow_mut().insert(0, entry);
                }
                let ctx = cell.borrow()[0]
                    .graph
                    .init_execution_context()
                    .map_err(|e| format!("init-execution-context: {}", wasi_err_string(&e)))?;
                Ok(ctx)
            } else {
                let model_bytes = load_bytes(model_path_clean)?;
                let g = graph::load(&[model_bytes], encoding, ExecutionTarget::Cpu)
                    .map_err(|e| format!("graph::load: {}", wasi_err_string(&e)))?;
                let ctx = g
                    .init_execution_context()
                    .map_err(|e| format!("init-execution-context: {}", wasi_err_string(&e)))?;
                let mut c = cell.borrow_mut();
                c.insert(0, GraphCacheEntry { key: cache_key.clone(), graph: g });
                while c.len() > GRAPH_CACHE_CAP {
                    c.pop();
                }
                Ok(ctx)
            }
        })
    }

    impl TesterGuest for Component {
        fn embed(
            fixtures_dir: String,
            model_path: String,
        ) -> Result<WitEmbedResult, String> {
            let (model_path_clean, encoding) = match model_path.split_once("?encoding=") {
                Some((p, h)) => (p.to_string(), parse_encoding(h)),
                None => (model_path, GraphEncoding::Onnx),
            };
            let ctx = get_or_load_ctx(&model_path_clean, encoding)?;
            embed_one(&ctx, &fixtures_dir)
        }

        fn embed_batch(
            fixtures_dirs: Vec<String>,
            model_path: String,
        ) -> Result<Vec<WitEmbedResult>, String> {
            let (model_path_clean, encoding) = match model_path.split_once("?encoding=") {
                Some((p, h)) => (p.to_string(), parse_encoding(h)),
                None => (model_path, GraphEncoding::Onnx),
            };
            let ctx = get_or_load_ctx(&model_path_clean, encoding)?;
            let mut out = Vec::with_capacity(fixtures_dirs.len());
            for fd in &fixtures_dirs {
                out.push(embed_one(&ctx, fd)?);
            }
            Ok(out)
        }
    }

    impl bindings::exports::wasi::cli::run::Guest for Component {
        fn run() -> Result<(), ()> {
            let args: Vec<String> = std::env::args().collect();
            let fixtures_dir = args.get(1).cloned().unwrap_or_default();
            let model_path = args.get(2).cloned().unwrap_or_default();
            if fixtures_dir.is_empty() || model_path.is_empty() {
                eprintln!(
                    "usage: wasi-nn-embed-smoke <fixtures-dir> <model-path>[?encoding=<enc>]"
                );
                return Err(());
            }
            eprintln!("wasi-nn-embed-smoke: fixtures={fixtures_dir}");
            eprintln!("wasi-nn-embed-smoke: model={model_path}");

            let inner_runs = std::env::var("INFLECT_INNER_RUNS")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1)
                .max(1);

            // INFLECT_BATCH_PROMPTS=N drives the embed_batch verb —
            // sibling of INFLECT_BATCH_IMAGES on classify. Reuses the
            // one fixtures_dir cli arg for all N prompts (fine as a
            // throughput floor since real callers would pass distinct
            // fixture dirs per prompt).
            let batch_prompts = std::env::var("INFLECT_BATCH_PROMPTS")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            if batch_prompts > 0 {
                let dirs: Vec<String> = (0..batch_prompts)
                    .map(|_| fixtures_dir.clone())
                    .collect();
                let t_iter = std::time::Instant::now();
                let result = <Component as TesterGuest>::embed_batch(dirs, model_path.clone());
                let wall_ms = t_iter.elapsed().as_micros() as f32 / 1000.0;
                match result {
                    Ok(rs) => {
                        let total_inf: f32 = rs.iter().map(|r| r.inference_ms).sum();
                        let per_prompt = total_inf / rs.len() as f32;
                        let first = &rs[0];
                        let embed_dim = first.embedding_dim as usize;
                        let first_token_sum: f32 = first.embeddings[..embed_dim].iter().sum();
                        println!(
                            "BATCH: prompts={} total_inference_ms={:.2} per_prompt_inference_ms={:.2} wall_ms={:.2} samples={} seq_len={} embed_dim={} first_token_sum={:.4}",
                            batch_prompts,
                            total_inf,
                            per_prompt,
                            wall_ms,
                            first.embeddings.len(),
                            first.sequence_length,
                            first.embedding_dim,
                            first_token_sum,
                        );
                        return Ok(());
                    }
                    Err(e) => {
                        eprintln!("wasi-nn-embed-smoke: batch FAILED: {e}");
                        return Err(());
                    }
                }
            }

            let mut final_result: Option<WitEmbedResult> = None;
            for iter in 0..inner_runs {
                let t_iter = std::time::Instant::now();
                let result = <Component as TesterGuest>::embed(
                    fixtures_dir.clone(),
                    model_path.clone(),
                );
                let wall_ms = t_iter.elapsed().as_micros() as f32 / 1000.0;
                match result {
                    Ok(r) => {
                        // First-token embedding sum as a stable
                        // per-fixture fingerprint (the whole embedding
                        // vector is ~384 floats; sum is a cheap
                        // scalar oracle for correctness gating).
                        let embed_dim = r.embedding_dim as usize;
                        let first_token_sum: f32 = r.embeddings[..embed_dim].iter().sum();
                        if inner_runs > 1 {
                            println!(
                                "RUN: iter={} inference_ms={:.2} wall_ms={:.2} samples={} seq_len={} embed_dim={} first_token_sum={:.4} warm={}",
                                iter + 1,
                                r.inference_ms,
                                wall_ms,
                                r.embeddings.len(),
                                r.sequence_length,
                                r.embedding_dim,
                                first_token_sum,
                                if iter == 0 { 0 } else { 1 },
                            );
                        }
                        final_result = Some(r);
                    }
                    Err(e) => {
                        eprintln!("wasi-nn-embed-smoke: FAILED (iter {}): {e}", iter + 1);
                        return Err(());
                    }
                }
            }

            if let Some(r) = final_result {
                let embed_dim = r.embedding_dim as usize;
                let first_token_sum: f32 = r.embeddings[..embed_dim].iter().sum();
                println!("INFERENCE_MS={:.1}", r.inference_ms);
                println!("SAMPLES={}", r.embeddings.len());
                println!("SEQ_LEN={}", r.sequence_length);
                println!("EMBED_DIM={}", r.embedding_dim);
                // Reuse the aggregator's ARGMAX/ARGMAX_VALUE key names so
                // the same awk block that gates image-classify rows can
                // gate embed rows too. ARGMAX = seq_len (integer),
                // ARGMAX_VALUE = first_token_sum (per-fixture stable).
                println!("ARGMAX={}", r.sequence_length);
                println!("ARGMAX_VALUE={:.4}", first_token_sum);
                if !r.note.is_empty() {
                    println!("NOTE={}", r.note);
                }
            }
            Ok(())
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
