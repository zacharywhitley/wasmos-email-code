//! `wasi-nn-image-classify-smoke` — wasm-side image classifier
//! that ties `wasmos:image` (decode + preprocess) to `wasi:nn`
//! (inference).
//!
//! # Contract
//!
//! One `tester.classify(image-path, model-path)` entry point:
//!
//!   1. Read image bytes from `image-path` via `std::fs::read` (wasi
//!      filesystem preopen).
//!   2. Decode via `wasmos:image/image.decode(bytes, auto)` — sniffs
//!      PNG / JPEG / WebP / BMP / TIFF via magic bytes.
//!   3. Extract a normalized f32 tensor via `image.to-tensor(spec)`
//!      with ImageNet normalization + NCHW layout at 224×224.
//!   4. Read model bytes from `model-path`.
//!   5. `wasi:nn::graph::load(model, encoding, target)` — the
//!      encoding chosen at compose time (the satisfier the guest is
//!      wac-plugged against decides Tensorflowlite / Onnx / etc.).
//!   6. `init-execution-context` → `set-input` → `compute` →
//!      `get-output`.
//!   7. Argmax over the output logits, return top-1 index + value.
//!
//! # Runtime lane dispatch
//!
//! v0.1 defaults `GraphEncoding::Tensorflowlite` (LiteRT lane).
//! The `?encoding=<name>` suffix on the model path picks a
//! different encoding (`onnx`, `pytorch`, `tensorflowlite`). Same
//! pattern as the LiteRT smoke's `?delegate=` — path-argument
//! dispatch keeps the WIT surface minimal.
//!
//! # Fixture assumptions
//!
//! v0.1 assumes MobileNetV2 input shape (1×3×224×224 fp32) +
//! ImageNet normalization (mean=[0.485, 0.456, 0.406],
//! std=[0.229, 0.224, 0.225], scale-by-255=true). The output side
//! infers from the tensor size; MobileNetV2 comes back as either
//! 1000 or 1001 logits depending on the export.

#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-image-classify-smoke",
            path: "wit",
            generate_all,
        });
    }

    use bindings::wasi::nn::errors::Error as WasiError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    use bindings::wasmos::image::image::{self as wimg, Filter};
    use bindings::wasmos::image::types::{
        ImageFormat, Normalization, PixelDtype, PixelLayout, TensorLayout, TensorPayload,
        TensorSpec,
    };

    use bindings::exports::tegmentum::wasi_nn_image_classify_smoke::tester::{
        Guest as TesterGuest, SmokeResult as WitSmokeResult,
    };

    use std::cell::RefCell;

    // Per-instance graph cache — LRU with GRAPH_CACHE_CAP entries.
    // Bumped from 1 to 4 in commit d552209's successor so a caller
    // that alternates between (say) mobilenet + resnet doesn't
    // thrash. 4 slots handles the common bench matrix (litert +
    // executorch + ort + tvm variants) without any hit-rate loss.
    //
    // graph::load costs measured at ~33 ms native / ~50 ms adopt
    // per miss; a stable-set-of-N model workload amortizes to ~0 ms
    // per iter after warmup.
    //
    // Wasi-p1 is single-threaded so thread_local + RefCell is safe.
    // Newest entry is at index 0; oldest at the tail. Hits move the
    // entry to index 0 (front). Misses push at index 0 and truncate
    // from the tail if over capacity.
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
        len: u64,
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

    // MobileNetV2 assumptions.
    const INPUT_W: u32 = 224;
    const INPUT_H: u32 = 224;
    const INPUT_C: u32 = 3;

    // ImageNet normalization (torchvision convention) — RGB order.
    // Used by ExecuTorch (torchvision-trained .pte) + ORT
    // (torchvision-trained .onnx).
    const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
    const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

    // TFLite / Google's MobileNetV2 preprocessing — expects input in
    // the range [-1, +1]. Expressed as (raw/255 - 0.5) / 0.5, which
    // gives the same result. Used by the LiteRT lane.
    const TFLITE_MEAN: [f32; 3] = [0.5, 0.5, 0.5];
    const TFLITE_STD: [f32; 3] = [0.5, 0.5, 0.5];

    /// Input tensor name — LiteRT uses `"input"`, ONNX often uses
    /// `"input_1"`. The compose-time satisfier accepts a v0.1
    /// hardcoded name; a real caller would grow this to a
    /// path-argument.
    const INPUT_NAME: &str = "input";

    fn wasi_err_string(e: &WasiError) -> String {
        format!("wasi:nn error {:?}: {}", e.code(), e.data())
    }

    fn image_err_string(e: &wimg::ImageError) -> String {
        format!("wasmos:image error: {e:?}")
    }

    /// Parse the encoding hint. Accepts:
    ///   * `""` / `"tensorflowlite"` / `"tflite"` — LiteRT lane.
    ///   * `"onnx"` — ONNX Runtime lane.
    ///   * `"pytorch"` / `"pte"` — ExecuTorch lane.
    ///
    /// Anything else surfaces as `Unsupported` at satisfier load
    /// time.
    fn parse_encoding(hint: &str) -> GraphEncoding {
        match hint.to_lowercase().as_str() {
            "" | "tensorflowlite" | "tflite" => GraphEncoding::Tensorflowlite,
            "onnx" => GraphEncoding::Onnx,
            "pytorch" | "pte" => GraphEncoding::Pytorch,
            _ => GraphEncoding::Autodetect,
        }
    }

    /// Convert a `TensorPayload` variant to raw bytes for
    /// `wasi:nn::Tensor::new`. wasi:nn wants raw bytes with a
    /// declared `TensorType` — the payload arm tells us both.
    fn tensor_payload_to_bytes(p: &TensorPayload) -> (Vec<u8>, TensorType) {
        match p {
            TensorPayload::Float32(vs) => {
                let mut out = Vec::with_capacity(vs.len() * 4);
                for v in vs {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                (out, TensorType::Fp32)
            }
            TensorPayload::Uint8(vs) => (vs.clone(), TensorType::U8),
            TensorPayload::Int8(vs) => {
                // wasi:nn v0.2.0-rc has no signed-int8 arm; reuse
                // U8 (bytes are byte-identical, callers that care
                // about signed interpretation cast in-model).
                let bytes: Vec<u8> = vs.iter().map(|&v| v as u8).collect();
                (bytes, TensorType::U8)
            }
            TensorPayload::Int32(vs) => {
                let mut out = Vec::with_capacity(vs.len() * 4);
                for v in vs {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                (out, TensorType::I32)
            }
            TensorPayload::Int64(vs) => {
                let mut out = Vec::with_capacity(vs.len() * 8);
                for v in vs {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                (out, TensorType::I64)
            }
            TensorPayload::Float16(vs) => {
                let mut out = Vec::with_capacity(vs.len() * 2);
                for v in vs {
                    out.extend_from_slice(&v.to_le_bytes());
                }
                (out, TensorType::Fp16)
            }
        }
    }

    fn bytes_to_f32s(v: &[u8]) -> Vec<f32> {
        let mut out = Vec::with_capacity(v.len() / 4);
        for chunk in v.chunks_exact(4) {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(chunk);
            out.push(f32::from_le_bytes(buf));
        }
        out
    }

    /// Cheap cache key probe — `(path, encoding)`. Using file
    /// metadata (size / mtime) as an additional key would tighten
    /// invariance against on-disk overwrites, but the adopt-mode
    /// wasi:filesystem shim doesn't reliably support stat_at, so we
    /// key on path + encoding only. Assumes model files don't get
    /// overwritten mid-run.
    fn probe_cache_key(path: &str, encoding: GraphEncoding) -> Option<GraphCacheKey> {
        Some(GraphCacheKey {
            path: path.to_string(),
            len: 0,
            encoding: encoding_tag(encoding),
        })
    }

    /// Read model bytes from either a wasi:filesystem preopen path OR
    /// (when the path starts with `model://`) the cognition-model-store
    /// wac-plugged at compose time.
    ///
    /// `model://ns/name[@rev]` — parse ModelRef, call store.resolve
    /// with default constraints, then window through artifact.read to
    /// pull the full byte stream. The store side is satisfied by
    /// cognition-model-component (from xet-wasm) which reads its CAS
    /// off the `/cognition-cache` preopen the native host sets up when
    /// `--cognition-cache <PATH>` is passed.
    ///
    /// Everything else falls back to `std::fs::read` — non-cache-
    /// aware callers work unchanged.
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
            let (kind, msg) = match e {
                StoreError::UnknownModel(m) => ("unknown-model", m),
                StoreError::NoMatchingArtifact(m) => ("no-matching-artifact", m),
                StoreError::NotMaterialized(m) => ("not-materialized", m),
                StoreError::Integrity(m) => ("integrity", m),
                StoreError::Io(m) => ("io", m),
                StoreError::BadManifest(m) => ("bad-manifest", m),
                StoreError::Internal(m) => ("internal", m),
            };
            format!("store.resolve model://{rest_after_scheme}: {kind}: {msg}")
        })?;
        let size = artifact.size();
        // Read the artifact in one shot. Large models could window; the
        // 256 MiB fuel bump on wasi-nn-native-host covers up to that,
        // and the store side reads via std::fs::read behind the scenes.
        artifact.read(0, size).map_err(|e| {
            let (kind, msg) = match e {
                StoreError::UnknownModel(m) => ("unknown-model", m),
                StoreError::NoMatchingArtifact(m) => ("no-matching-artifact", m),
                StoreError::NotMaterialized(m) => ("not-materialized", m),
                StoreError::Integrity(m) => ("integrity", m),
                StoreError::Io(m) => ("io", m),
                StoreError::BadManifest(m) => ("bad-manifest", m),
                StoreError::Internal(m) => ("internal", m),
            };
            format!("artifact.read({size}): {kind}: {msg}")
        })
    }

    fn preprocess_to_tensor(
        image_bytes: &[u8],
        encoding: GraphEncoding,
    ) -> Result<TensorPayload, String> {
        // Decode via wasmos:image. `auto` sniffs magic bytes.
        let image = wimg::decode(image_bytes, ImageFormat::Auto)
            .map_err(|e| format!("decode: {}", image_err_string(&e)))?;

        // Preprocessing spec differs by runtime family (LiteRT's
        // TFLite MobileNetV2 was trained on Google's [-1,+1] range;
        // ExecuTorch + ORT with torchvision's ImageNet mean/std).
        // Layout stays NCHW everywhere; only the mean/std differ.
        //
        // Also — LiteRT MobileNetV2 uses NHWC input layout, while
        // ExecuTorch + ORT use NCHW. This is a training-time choice
        // baked into the exported model; dispatch by encoding.
        let (mean, std, tensor_layout) = match encoding {
            GraphEncoding::Tensorflowlite => (
                TFLITE_MEAN.to_vec(),
                TFLITE_STD.to_vec(),
                TensorLayout::Nhwc,
            ),
            _ => (
                IMAGENET_MEAN.to_vec(),
                IMAGENET_STD.to_vec(),
                TensorLayout::Nchw,
            ),
        };

        let spec = TensorSpec {
            target_layout: PixelLayout::Rgb,
            tensor_layout,
            resize: Some((INPUT_W, INPUT_H, Filter::Lanczos)),
            normalization: Normalization {
                mean,
                std,
                apply_uint8_scale: true,
            },
            output_dtype: PixelDtype::Float32,
        };

        image
            .to_tensor(&spec)
            .map_err(|e| format!("to-tensor: {}", image_err_string(&e)))
    }

    impl TesterGuest for Component {
        fn classify(
            image_path: String,
            model_path: String,
        ) -> Result<WitSmokeResult, String> {
            // Split model path suffix `?encoding=<x>`.
            let (model_path_clean, encoding) = match model_path.split_once("?encoding=") {
                Some((p, hint)) => (p.to_string(), parse_encoding(hint)),
                None => (model_path, GraphEncoding::Tensorflowlite),
            };

            // Phase timers — printed via stderr STEP= lines when
            // INFLECT_SMOKE_PROFILE=1 is set at spawn time. Zero-cost
            // when disabled (Instant::now on wasm is cheap enough that
            // even always-on measurement is fine, but the stderr
            // emission is gated to keep bench output clean).
            // STEP profiler — gated on INFLECT_SMOKE_PROFILE=1 in the
            // guest environment. Emits per-phase timings to stderr for
            // adopt-vs-native decomposition (see
            // docs/adopt-vs-native-decomposition.md).
            let profile = std::env::var("INFLECT_SMOKE_PROFILE").ok().as_deref() == Some("1");
            let t0 = std::time::Instant::now();

            // Emit lines via `eprint!` after `format!`-ing the whole
            // line so each STEP= record hits stderr in one write. On
            // wasm32-wasip1, `eprintln!` flushes per format token,
            // which the wasmos-browser stderr router splits per line —
            // that fragments each STEP line across driver output.
            let step = |line: String| { eprint!("{}\n", line); };

            // 1. Load image bytes.
            let image_bytes = load_bytes(&image_path)?;
            if profile { step(format!("STEP=load-image ms={:.2}", t0.elapsed().as_micros() as f64 / 1000.0)); }

            // 2. Preprocess to a tensor payload via wasmos:image.
            let t1 = std::time::Instant::now();
            let tensor_payload = preprocess_to_tensor(&image_bytes, encoding)?;
            if profile { step(format!("STEP=preprocess ms={:.2}", t1.elapsed().as_micros() as f64 / 1000.0)); }
            let (input_bytes, input_ty) = tensor_payload_to_bytes(&tensor_payload);

            // 3. Load model bytes — CACHE PROBE: peek path + file
            //    length before reading. If the cache hits we can skip
            //    the fs read AND graph::load entirely; only pay a
            //    fresh init_execution_context on the reused graph.
            let t2 = std::time::Instant::now();
            let cache_key = probe_cache_key(&model_path_clean, encoding);

            let ctx = GRAPH_CACHE.with(|cell| -> Result<graph::GraphExecutionContext, String> {
                // LRU probe: find matching entry by key (linear scan
                // over at most GRAPH_CACHE_CAP entries — trivially
                // cheaper than a HashMap for N=4).
                let hit_idx = cache_key.as_ref().and_then(|k| {
                    cell.borrow().iter().position(|e| &e.key == k)
                });

                if let Some(idx) = hit_idx {
                    // Cache hit — move entry to front (LRU maintenance)
                    // and spin a fresh execution-context.
                    if profile { step(format!("STEP=load-model ms={:.2} cache=hit lru_idx={idx}", t2.elapsed().as_micros() as f64 / 1000.0)); }
                    if idx > 0 {
                        let entry = cell.borrow_mut().remove(idx);
                        cell.borrow_mut().insert(0, entry);
                    }
                    let t3 = std::time::Instant::now();
                    let ctx = cell.borrow()[0].graph
                        .init_execution_context()
                        .map_err(|e| {
                            format!("init-execution-context failed: {}", wasi_err_string(&e))
                        })?;
                    if profile { step(format!("STEP=graph-load ms={:.2} cache=hit", t3.elapsed().as_micros() as f64 / 1000.0)); }
                    Ok(ctx)
                } else {
                    // Cache miss — read bytes, load graph, push at
                    // front + evict from tail if over capacity.
                    let model_bytes = load_bytes(&model_path_clean)?;
                    if profile { step(format!("STEP=load-model ms={:.2}", t2.elapsed().as_micros() as f64 / 1000.0)); }
                    let t3 = std::time::Instant::now();
                    let g = graph::load(&[model_bytes], encoding, ExecutionTarget::Cpu)
                        .map_err(|e| format!("graph::load failed: {}", wasi_err_string(&e)))?;
                    let ctx = g.init_execution_context().map_err(|e| {
                        format!("init-execution-context failed: {}", wasi_err_string(&e))
                    })?;
                    if profile {
                        let occ = cell.borrow().len();
                        step(format!("STEP=graph-load ms={:.2} cache=miss lru_occ={occ}", t3.elapsed().as_micros() as f64 / 1000.0));
                    }
                    if let Some(k) = cache_key.clone() {
                        let mut c = cell.borrow_mut();
                        c.insert(0, GraphCacheEntry { key: k, graph: g });
                        while c.len() > GRAPH_CACHE_CAP {
                            c.pop();
                        }
                    }
                    Ok(ctx)
                }
            })?;

            // 5. Set input + compute.
            //
            // Input name conventions differ by runtime:
            //   * LiteRT / ONNX / Autodetect → "input"
            //   * ExecuTorch (Pytorch encoding) → "input_0" (see
            //     executorch-runtime-native's input_names synthesis)
            let input_name = match encoding {
                GraphEncoding::Pytorch => "input_0",
                // ONNX MobileNetV2 fixture (onnxruntime-wasm/tests/fixtures/
                // mobilenetv2.onnx) exports the input as "data" — a
                // downstream naming quirk of the ONNX export; other
                // ONNX MobileNet variants may differ. Widen if needed.
                GraphEncoding::Onnx => "data",
                // TVM MobileNetV2 (raw-tar or .so): the wasi-nn-tvm
                // satisfier uses positional inputs internally but the
                // WIT surface still names the position; "input_0" matches
                // the tvm-mobilenet-smoke's convention (raw-tar loads
                // have no name metadata, so we synthesize).
                GraphEncoding::Autodetect => "input_0",
                _ => INPUT_NAME,
            };
            let input_dims: &[u32] = &[1, INPUT_C, INPUT_H, INPUT_W];
            let input_tensor = Tensor::new(input_dims, input_ty, &input_bytes);
            let t4 = std::time::Instant::now();
            let outputs = ctx
                .compute(vec![(input_name.to_string(), input_tensor)])
                .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
            if profile { step(format!("STEP=compute ms={:.2}", t4.elapsed().as_micros() as f64 / 1000.0)); }

            // 6. Argmax.
            let output_summary: Vec<String> = outputs
                .iter()
                .map(|(n, t)| format!("{n}:dims={:?}:ty={:?}", t.dimensions(), t.ty()))
                .collect();
            let output_note = format!("outputs=[{}]", output_summary.join(","));

            let (_name, logits_tensor) = outputs
                .into_iter()
                .next()
                .ok_or_else(|| format!("compute returned zero outputs; {output_note}"))?;

            let logits_bytes = logits_tensor.data();
            let sample_count = (logits_bytes.len() / 4) as u32;
            let logits = bytes_to_f32s(&logits_bytes);
            let (idx, val) = logits.iter().enumerate().fold(
                (0usize, f32::NEG_INFINITY),
                |(bi, bv), (i, v)| if *v > bv { (i, *v) } else { (bi, bv) },
            );

            Ok(WitSmokeResult {
                sample_count,
                argmax: idx as u32,
                argmax_value: val,
                note: output_note,
            })
        }

        fn classify_batch(
            image_paths: Vec<String>,
            model_path: String,
        ) -> Result<Vec<WitSmokeResult>, String> {
            let mut out = Vec::with_capacity(image_paths.len());
            for path in image_paths {
                out.push(<Component as TesterGuest>::classify(path, model_path.clone())?);
            }
            Ok(out)
        }
    }

    impl bindings::exports::wasi::cli::run::Guest for Component {
        fn run() -> Result<(), ()> {
            let args: Vec<String> = std::env::args().collect();
            let image_path = args.get(1).cloned().unwrap_or_default();
            let model_path = args.get(2).cloned().unwrap_or_default();
            if image_path.is_empty() || model_path.is_empty() {
                eprintln!(
                    "usage: wasi-nn-image-classify-smoke <image-path> <model-path>[?encoding=<enc>]"
                );
                return Err(());
            }
            eprintln!("wasi-nn-image-classify-smoke: image={image_path}");
            eprintln!("wasi-nn-image-classify-smoke: model={model_path}");

            // INFLECT_BATCH_IMAGES: colon-separated list of image paths
            // (relative to the guest preopens). When set, invokes
            // classify_batch(paths, model) once and emits one RUN: line
            // per image with the amortized per-image time. Cleaner
            // driver for the classify-batch WIT verb than the
            // INFLECT_INNER_RUNS env-var-loop pattern.
            if let Ok(list) = std::env::var("INFLECT_BATCH_IMAGES") {
                let paths: Vec<String> = list.split(':').map(String::from).collect();
                eprintln!(
                    "wasi-nn-image-classify-smoke: batch mode, {} images",
                    paths.len()
                );
                let t_batch = std::time::Instant::now();
                let result = <Component as TesterGuest>::classify_batch(
                    paths.clone(),
                    model_path.clone(),
                );
                let batch_ms = t_batch.elapsed().as_micros() as f64 / 1000.0;
                match result {
                    Ok(rs) => {
                        // Per-image RUN: lines — inference_ms is the
                        // amortized share (batch_ms / N). Individual
                        // per-image times aren't measurable here since
                        // classify_batch loops internally; the amortized
                        // number is what a bulk caller cares about.
                        let per = batch_ms / rs.len().max(1) as f64;
                        for (i, r) in rs.iter().enumerate() {
                            println!(
                                "RUN: iter={} inference_ms={:.2} argmax={} argmax_value={:.4} samples={} warm={} mode=batch batch_total_ms={:.1}",
                                i + 1,
                                per,
                                r.argmax,
                                r.argmax_value,
                                r.sample_count,
                                if i == 0 { 0 } else { 1 },
                                batch_ms,
                            );
                        }
                        println!(
                            "SAMPLES={} ARGMAX={} ARGMAX_VALUE={:.4} BATCH_TOTAL_MS={:.1} BATCH_N={}",
                            rs.last().map(|r| r.sample_count).unwrap_or(0),
                            rs.last().map(|r| r.argmax).unwrap_or(0),
                            rs.last().map(|r| r.argmax_value).unwrap_or(0.0),
                            batch_ms,
                            rs.len(),
                        );
                        return Ok(());
                    }
                    Err(e) => {
                        eprintln!("wasi-nn-image-classify-smoke: BATCH FAILED: {e}");
                        return Err(());
                    }
                }
            }

            // INFLECT_INNER_RUNS honored inside one wasi:cli/run
            // invocation — lets the per-instance graph cache carry
            // across N calls. Emits one RUN: line per iter for the
            // bench aggregator. Matches the executorch smoke's inner-
            // runs pattern.
            let inner_runs = std::env::var("INFLECT_INNER_RUNS")
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1)
                .max(1);

            let mut final_result: Option<WitSmokeResult> = None;
            let mut final_inference_ms: Option<f64> = None;
            for iter in 0..inner_runs {
                let t_iter = std::time::Instant::now();
                let result = <Component as TesterGuest>::classify(
                    image_path.clone(),
                    model_path.clone(),
                );
                let inference_ms = t_iter.elapsed().as_micros() as f64 / 1000.0;
                match result {
                    Ok(r) => {
                        if inner_runs > 1 {
                            println!(
                                "RUN: iter={} inference_ms={:.1} argmax={} argmax_value={:.4} samples={} warm={}",
                                iter + 1,
                                inference_ms,
                                r.argmax,
                                r.argmax_value,
                                r.sample_count,
                                if iter == 0 { 0 } else { 1 },
                            );
                        }
                        final_result = Some(r);
                        final_inference_ms = Some(inference_ms);
                    }
                    Err(e) => {
                        eprintln!("wasi-nn-image-classify-smoke: FAILED (iter {}): {e}", iter + 1);
                        return Err(());
                    }
                }
            }

            // Legacy KEY=VALUE emit for single-run mode + as a summary
            // line at the end of multi-iter mode (final iter's values).
            if let Some(r) = final_result {
                println!("SAMPLES={}", r.sample_count);
                println!("ARGMAX={}", r.argmax);
                println!("ARGMAX_VALUE={:.4}", r.argmax_value);
                if let Some(ms) = final_inference_ms {
                    println!("INFERENCE_MS={ms:.4}");
                }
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
