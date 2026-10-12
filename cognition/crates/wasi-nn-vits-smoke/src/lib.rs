//! `wasi-nn-vits-smoke` — minimal wasi:nn consumer that closes the M16
//! loop by wac-plugging onto cognition's wasi-nn-tvm PROVIDER stack.
//!
//! Introduced by [`docs/milestone-16-plan.md`](../../docs/milestone-16-plan.md)
//! §9. The M16.3-M16.6 satisfier EXPORTS `wasi:nn/*`; this crate
//! IMPORTS the same interfaces and calls through them. wac plug at
//! compose time crosses the two, producing an artifact whose outer
//! boundary is the JS-side runtime imports (browser:webgpu + wasi:cli
//! terminal shims + wasip2:host/primitives).
//!
//! # Scope note (see wit/world.wit for the load-bearing context)
//!
//! M16.9 lands the minimum viable proof: load the VITS decoder tar as
//! a wasi:nn graph, init an execution context, run one compute() with
//! synthetic inputs, return a summary. Full-pipeline reproduction —
//! the shape that would hit the M14 baseline audio MD5 — requires
//! duplicating ~1500 lines out of `crates/inflect-component/` (text
//! normalize, phoneme→token, audio/rng, audio/zp, edge fade) into a
//! new crate under the "no touching existing crates" M16.9 rule.
//! That duplication is deliberately deferred to M16.9.1; the wasi:nn
//! seam being alive at all is what M16.9 is chartered to prove.
//!
//! # Envelope shape
//!
//! The satisfier accepts the JSON envelope schema at
//! `docs/milestone-16-api-mapping.md` §4b:
//!
//!   `{"tvm-bundle-ref": {"tar-path": "...", "graph-name": "..."}}`
//!
//! `tar-path` is a preopen-relative path; `graph-name` selects the
//! entry from the co-located `graph-io.json`. The satisfier reads the
//! sidecar itself (uses its own `INFLECT_MODEL_DIR` preopen root); the
//! smoke consumer just hands it the envelope bytes.

// -- WasmOS provider-manifest custom section --------------------------
// Skipped for the smoke consumer. It is not a WasmOS provider (it
// exports a custom test-facing interface, not a semantic capability
// like `tegmentum:ai/inference`). The provider-manifest custom section
// would confuse a WasmOS resolver into treating the smoke as a
// discoverable provider; leaving it out is deliberate.

// Wasm-target guest impl. Gated so `cargo build` on a native host
// (which doesn't run cargo-component and therefore has no generated
// `src/bindings.rs`) compiles the crate as an empty rlib. Same shape
// as sibling `crates/wasi-nn-tvm-component/src/lib.rs`.
#[cfg(target_family = "wasm")]
mod component {
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "wasi-nn-vits-smoke",
            path: "wit",
            generate_all,
        });
    }

    // wasi:nn import surfaces. Contrast the satisfier's
    // `exports::wasi::nn::*` — here we're on the consumer side.
    use bindings::wasi::nn::errors::Error as WasiError;
    use bindings::wasi::nn::graph::{self as graph, ExecutionTarget, GraphEncoding};
    use bindings::wasi::nn::tensor::{Tensor, TensorType};

    // Our custom export. `SplitSmokeResult` lands the session-load /
    // steady-inference split introduced for the cross-provider
    // shootout §8.5 follow-up 3 (see wit/world.wit for the docstring).
    use bindings::exports::tegmentum::wasi_nn_vits_smoke::tester::{
        Guest as TesterGuest, SmokeResult, SplitSmokeResult,
    };

    struct Component;

    /// The synthetic decoder inputs the smoke drives. Rationale:
    ///
    ///   * z_p is shape [1, 128, 128] fp32 — same rank/dtype the
    ///     inflect-component pipeline produces, but with frame_count=128
    ///     (the smallest cognition's VITS pipeline ever emits, matching
    ///     a short chunk). Values are a deterministic sine curve so
    ///     the output is a stable perceptually-audible waveform (not
    ///     silence) and multi-run divergence would jump out.
    ///
    ///   * y_mask is shape [1, 1, 128] fp32, all ones — no padding
    ///     truncation. Matches what the M14 pipeline emits for a
    ///     no-pad frame.
    ///
    /// §16.9.1: the nano-tvm decoder is compiled with PINNED input
    /// shapes `z_p=[1, 128, 1024]` / `y_mask=[1, 1, 1024]` per
    /// `compile-info.json`'s `shape_pinning.decoder` section (a
    /// `vm.builtin.match_shape` op inside the Relax VM asserts the
    /// shape on entry). Un-like `inference-provider-tvm`, cognition's
    /// wasi-nn-tvm satisfier does NOT pad the caller's inputs up to
    /// the compiled shape — it forwards the caller's shape verbatim
    /// and lets the TVM VM assertion trip. The smoke therefore has
    /// to hand the satisfier its own compiled-shape-sized tensors.
    ///
    /// Output sample count under this shape is `hop_length *
    /// frame_count = 256 * 1024 = 262144` f32 samples. The M14
    /// pipeline's audible chunk lands at whatever the encoder emitted
    /// (variable, padded on the way in, truncated on the way out via
    /// `y_mask`) so the MD5 here is a smoke-only baseline, not
    /// comparable to the M14 hybrid baseline.
    const FRAME_COUNT: u32 = 1024;
    const INTER_CHANNELS: u32 = 128;

    fn build_z_p() -> Vec<f32> {
        let mut v = Vec::with_capacity((INTER_CHANNELS * FRAME_COUNT) as usize);
        // Deterministic sine curve — see docstring above.
        let two_pi = core::f32::consts::TAU;
        for ch in 0..INTER_CHANNELS {
            for f in 0..FRAME_COUNT {
                let x = (ch as f32 * 3.0 + f as f32) / 128.0;
                v.push((two_pi * x).sin() * 0.5);
            }
        }
        v
    }

    fn build_y_mask() -> Vec<f32> {
        vec![1.0f32; FRAME_COUNT as usize]
    }

    /// Serialize a `&[f32]` slice to the wasi:nn `list<u8>` byte
    /// payload — little-endian, row-major.
    fn f32s_to_bytes(v: &[f32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(v.len() * 4);
        for f in v {
            out.extend_from_slice(&f.to_le_bytes());
        }
        out
    }

    /// Parse a wasi:nn `list<u8>` payload (little-endian, row-major)
    /// back to a `Vec<f32>`. Used to unpack the decoder waveform
    /// output for the harness-facing summary.
    fn bytes_to_f32s(v: &[u8]) -> Vec<f32> {
        let mut out = Vec::with_capacity(v.len() / 4);
        for chunk in v.chunks_exact(4) {
            let mut buf = [0u8; 4];
            buf.copy_from_slice(chunk);
            out.push(f32::from_le_bytes(buf));
        }
        out
    }

    /// Best-effort MD5 in pure-Rust so the smoke doesn't drag in a
    /// crate. Implementation is the reference from RFC 1321 §3.4
    /// (transcribed for f32 byte-array MD5 diagnostics — not security
    /// sensitive). This exists only so the harness sees the same MD5
    /// string a `md5sum` call outside the wasm would compute; used
    /// only for diagnostic display, not for any security decision.
    fn md5_hex(input: &[u8]) -> String {
        let mut state: [u32; 4] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476];
        let mut padded: Vec<u8> = Vec::with_capacity(input.len() + 64);
        padded.extend_from_slice(input);
        padded.push(0x80);
        while padded.len() % 64 != 56 {
            padded.push(0);
        }
        let bit_len = (input.len() as u64).wrapping_mul(8);
        padded.extend_from_slice(&bit_len.to_le_bytes());

        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
            5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
            4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        const K: [u32; 64] = [
            0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a,
            0xa8304613, 0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be,
            0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340,
            0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
            0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8,
            0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c,
            0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
            0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
            0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92,
            0xffeff47d, 0x85845dd1, 0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1,
            0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
        ];

        for chunk in padded.chunks_exact(64) {
            let mut m = [0u32; 16];
            for (i, w) in chunk.chunks_exact(4).enumerate() {
                m[i] = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
            }
            let (mut a, mut b, mut c, mut d) = (state[0], state[1], state[2], state[3]);
            for i in 0..64 {
                let (f, g) = if i < 16 {
                    ((b & c) | (!b & d), i)
                } else if i < 32 {
                    ((d & b) | (!d & c), (5 * i + 1) % 16)
                } else if i < 48 {
                    (b ^ c ^ d, (3 * i + 5) % 16)
                } else {
                    (c ^ (b | !d), (7 * i) % 16)
                };
                let temp = d;
                d = c;
                c = b;
                b = b.wrapping_add(
                    a.wrapping_add(f)
                        .wrapping_add(K[i])
                        .wrapping_add(m[g])
                        .rotate_left(S[i]),
                );
                a = temp;
            }
            state[0] = state[0].wrapping_add(a);
            state[1] = state[1].wrapping_add(b);
            state[2] = state[2].wrapping_add(c);
            state[3] = state[3].wrapping_add(d);
        }

        let mut out = String::with_capacity(32);
        for w in state.iter() {
            for b in w.to_le_bytes().iter() {
                out.push_str(&format!("{b:02x}"));
            }
        }
        out
    }

    /// Turn a wasi:nn `error` resource into a short diagnostic string.
    /// The satisfier populates `data()` with a human-readable message
    /// (see `docs/milestone-16-api-mapping.md` §3e); we prefix with the
    /// error-code tag so the harness can pattern-match on it.
    fn wasi_err_string(e: &WasiError) -> String {
        // wit-bindgen's `Debug` for the error-code enum spells the arm
        // name (`InvalidArgument`, `RuntimeError`, ...); pair it with
        // the human-readable `data()` payload.
        format!("wasi:nn error {:?}: {}", e.code(), e.data())
    }

    /// The load-then-compute path — factored out so the `Result` return
    /// stays legible.
    fn smoke_impl(model_dir: &str) -> Result<SmokeResult, String> {
        // 1. Build the JSON envelope pointing at decoder.so under the
        //    preopen the harness mounted. The envelope's `tar-path`
        //    resolves against the satisfier's `INFLECT_MODEL_DIR` (see
        //    `crates/wasi-nn-tvm-component/src/lib.rs::preopen_root`).
        //
        //    Note: The satisfier reads the preopen itself, not the
        //    smoke consumer — the smoke never touches `std::fs`. The
        //    `model_dir` argument here is threaded into the envelope so
        //    the harness can override the default `/models` if needed;
        //    for the M16.9 test path it's `/models/inflect-nano` so
        //    the satisfier ends up reading `/models/inflect-nano/decoder.so`
        //    but the ENV var it consults is `INFLECT_MODEL_DIR` which
        //    the harness sets separately.
        let envelope = format!(
            r#"{{"tvm-bundle-ref":{{"tar-path":"decoder.so","graph-name":"decoder"}}}}"#
        );
        let _ = model_dir; // Consumed for documentation; the satisfier reads its own preopen.

        // 2. Load the graph via wasi:nn. `autodetect` triggers the
        //    JSON-envelope arm in the satisfier (first-byte peek =
        //    b'{').
        let g = graph::load(
            &[envelope.into_bytes()],
            GraphEncoding::Autodetect,
            ExecutionTarget::Gpu,
        )
        .map_err(|e| format!("graph::load(decoder) failed: {}", wasi_err_string(&e)))?;

        // 3. Init an execution context. Per plan §5.13 the target is
        //    already bound at load time; init here is state-carrying
        //    only.
        let ctx = g
            .init_execution_context()
            .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;

        // 4. Build synthetic inputs. z_p is [1, 128, 128] fp32; y_mask
        //    is [1, 1, 128] fp32. Constructed via constants above.
        let z_p = build_z_p();
        let y_mask = build_y_mask();

        let z_p_tensor = Tensor::new(
            &[1u32, INTER_CHANNELS, FRAME_COUNT],
            TensorType::Fp32,
            &f32s_to_bytes(&z_p),
        );
        let y_mask_tensor = Tensor::new(
            &[1u32, 1u32, FRAME_COUNT],
            TensorType::Fp32,
            &f32s_to_bytes(&y_mask),
        );

        // 5. Compute — the load-bearing wasi:nn call. Output list
        //    should be one named-tensor (`waveform`) with fp32 payload.
        let outputs = ctx
            .compute(vec![
                ("z_p".to_string(), z_p_tensor),
                ("y_mask".to_string(), y_mask_tensor),
            ])
            .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;

        // 6. Locate the waveform. The satisfier names it "waveform" per
        //    graph-io.json's outputs entry; we don't hardcode the
        //    position, we look up by name so a future graph-io.json
        //    rename doesn't break the smoke silently.
        let output_summary: Vec<String> = outputs
            .iter()
            .map(|(n, t)| format!("{n}:dims={:?}:ty={:?}", t.dimensions(), t.ty()))
            .collect();
        let output_note = format!("outputs=[{}]", output_summary.join(","));
        let (name, waveform_tensor) = outputs
            .into_iter()
            .find(|(n, _)| n == "waveform")
            .ok_or_else(|| {
                format!("compute output list has no 'waveform' entry; {output_note}")
            })?;
        let _ = name;

        let waveform_bytes = waveform_tensor.data();
        let sample_count = (waveform_bytes.len() / 4) as u32;

        // 7. Summary for the harness.
        let waveform_f32 = bytes_to_f32s(&waveform_bytes);
        let md5 = md5_hex(&waveform_bytes);
        let first_samples: Vec<f32> = waveform_f32.iter().take(8).copied().collect();

        Ok(SmokeResult {
            sample_count,
            md5,
            first_samples,
            note: output_note,
            waveform_bytes,
        })
    }

    impl TesterGuest for Component {
        fn run(model_dir: String) -> Result<SmokeResult, String> {
            smoke_impl(&model_dir)
        }

        /// Split-timing variant of `run` — see wit/world.wit
        /// docstrings for the native-TVM-baseline motivation. Loads
        /// the graph + inits the execution context ONCE (measured),
        /// then calls `compute()` `iters` times on the same context
        /// (each measured individually). Guarantees `iters >= 1`.
        fn run_split(model_dir: String, iters: u32) -> Result<SplitSmokeResult, String> {
            let iters = iters.max(1) as usize;

            // Build the JSON envelope once (identical shape to the
            // one-shot `smoke_impl` path).
            let envelope = format!(
                r#"{{"tvm-bundle-ref":{{"tar-path":"decoder.so","graph-name":"decoder"}}}}"#
            );
            let _ = model_dir;

            // ── session load span ────────────────────────────────────
            //
            // `graph::load` triggers the wasi-nn-tvm satisfier's
            // `session::load` which eagerly loads BOTH enc + dec under
            // the hood per M16.9.2. `init_execution_context` binds a
            // fresh per-call state on top. Native TVM's equivalent
            // (`tvm.runtime.load_module(...)`) is amortized after the
            // first `vm["main"]` call in the industry-baseline
            // scripts, so we treat both here as the session-load
            // span.
            let load_t0 = std::time::Instant::now();
            let g = graph::load(
                &[envelope.into_bytes()],
                GraphEncoding::Autodetect,
                ExecutionTarget::Gpu,
            )
            .map_err(|e| format!("graph::load(decoder) failed: {}", wasi_err_string(&e)))?;
            let ctx = g
                .init_execution_context()
                .map_err(|e| format!("init-execution-context failed: {}", wasi_err_string(&e)))?;
            let session_load_ms = (load_t0.elapsed().as_secs_f64() * 1000.0) as f32;

            // Build the synthetic inputs once — they're identical
            // across iterations (the deterministic sine z_p +
            // all-ones y_mask fixture is a fixed test signal). Reuse
            // the byte-serialized form so each iter only pays a
            // memcpy + resource alloc, not the f32 sine loop.
            let z_p_bytes = f32s_to_bytes(&build_z_p());
            let y_mask_bytes = f32s_to_bytes(&build_y_mask());

            // ── steady-inference loop ────────────────────────────────
            let mut inference_ms_list: Vec<f32> = Vec::with_capacity(iters);
            let mut last_outputs = None;
            for _ in 0..iters {
                let z_p_tensor = Tensor::new(
                    &[1u32, INTER_CHANNELS, FRAME_COUNT],
                    TensorType::Fp32,
                    &z_p_bytes,
                );
                let y_mask_tensor = Tensor::new(
                    &[1u32, 1u32, FRAME_COUNT],
                    TensorType::Fp32,
                    &y_mask_bytes,
                );
                let compute_t0 = std::time::Instant::now();
                let outputs = ctx
                    .compute(vec![
                        ("z_p".to_string(), z_p_tensor),
                        ("y_mask".to_string(), y_mask_tensor),
                    ])
                    .map_err(|e| format!("compute failed: {}", wasi_err_string(&e)))?;
                let compute_ms = (compute_t0.elapsed().as_secs_f64() * 1000.0) as f32;
                inference_ms_list.push(compute_ms);
                last_outputs = Some(outputs);
            }

            let outputs = last_outputs.expect("iters.max(1) guarantees at least one compute");
            let output_summary: Vec<String> = outputs
                .iter()
                .map(|(n, t)| format!("{n}:dims={:?}:ty={:?}", t.dimensions(), t.ty()))
                .collect();
            let output_note = format!("outputs=[{}]", output_summary.join(","));
            let (name, waveform_tensor) = outputs
                .into_iter()
                .find(|(n, _)| n == "waveform")
                .ok_or_else(|| {
                    format!("compute output list has no 'waveform' entry; {output_note}")
                })?;
            let _ = name;

            let waveform_bytes = waveform_tensor.data();
            let sample_count = (waveform_bytes.len() / 4) as u32;
            let waveform_f32 = bytes_to_f32s(&waveform_bytes);
            let md5 = md5_hex(&waveform_bytes);
            let first_samples: Vec<f32> = waveform_f32.iter().take(8).copied().collect();

            Ok(SplitSmokeResult {
                sample_count,
                md5,
                first_samples,
                note: output_note,
                waveform_bytes,
                session_load_ms,
                inference_ms_list,
            })
        }
    }

    // ── wasi:cli/run entry point ──────────────────────────────────────
    //
    // Landed by M18.9-A so the same wasm binary that satisfies the
    // wasmos-browser Node harness (via `tester.run`) also runs directly
    // under browser-wit's standalone `browser-webgpu-host` wasmtime
    // binary. That binary's `run_component` instantiates the component
    // as a `wasi:cli/command` and calls `wasi:cli/run.run()`, so this
    // implementation is the load-bearing seam for the M18.9 regression.
    //
    // The model-dir is a preopen-relative path (identical semantics to
    // the `tester.run(model_dir)` argument). Precedence:
    //   1. `WASI_NN_SMOKE_MODEL_DIR` env var — used by the M18.9 gate
    //      because standalone-host currently has no `--dir` remapping
    //      option, so the caller sets `INFLECT_MODEL_DIR` (satisfier
    //      preopen root) and this env-var out-of-band.
    //   2. First positional CLI arg — falls back for ad-hoc runs.
    //   3. Default `"/models"` — the same string cognition's Node
    //      harness passes at `web/test/adopt-wasi-nn-tvm-webgpu.test.mjs`.
    //
    // Stdout emits two machine-readable lines the M18.9 gate greps:
    //   `SAMPLES=<u32>` — sample_count from smoke-result
    //   `MD5=<hex>`     — hex-encoded MD5 of the waveform bytes
    // A `NOTE=` line carries the diagnostic on any path that reached
    // the compute-output stage.
    //
    // Return values map to `wasi:cli/run.run() -> result`:
    //   `Ok(())` → wasmtime exit 0
    //   `Err(())` → wasmtime exit 1
    // On `Err`, the failure detail is printed to stderr before return so
    // the standalone-host caller can diagnose without needing a debugger.
    impl bindings::exports::wasi::cli::run::Guest for Component {
        fn run() -> Result<(), ()> {
            // Args come from wasi:cli/environment — first is argv[0]
            // (the program name), same POSIX convention wasmtime-wasi
            // matches.
            let args: Vec<String> = std::env::args().collect();
            let arg_dir = args.get(1).cloned();

            let env_dir = std::env::var("WASI_NN_SMOKE_MODEL_DIR").ok();

            let model_dir = env_dir
                .or(arg_dir)
                .unwrap_or_else(|| "/models".to_string());

            eprintln!("wasi-nn-vits-smoke: model-dir={model_dir}");

            // M18.10 — measure `smoke_impl` wall time inside the
            // guest so the standalone-bench driver can pluck an
            // `INFERENCE_MS=<f>` line comparable to the Node bench's
            // `inference_ms` (which wraps the JS driver's callExport
            // for the tester#run export). Both spans cover the same
            // load + init + compute path.
            let t0 = std::time::Instant::now();
            let result = smoke_impl(&model_dir);
            let inference_ms = t0.elapsed().as_secs_f64() * 1000.0;
            match result {
                Ok(res) => {
                    println!("INFERENCE_MS={:.1}", inference_ms);
                    println!("SAMPLES={}", res.sample_count);
                    println!("MD5={}", res.md5);
                    if !res.note.is_empty() {
                        println!("NOTE={}", res.note);
                    }
                    let first_str: Vec<String> = res
                        .first_samples
                        .iter()
                        .map(|f| format!("{f}"))
                        .collect();
                    println!("FIRST_SAMPLES=[{}]", first_str.join(","));

                    // M18.9.2 — cross-backend tolerance verification.
                    // Emit the raw waveform bytes as one base64 line so
                    // a driver script can save the full waveform for
                    // off-line diff against the Chrome+JSPI baseline.
                    // Marker line format: `WAVEFORM_B64=<b64>`.
                    // Standard base64 (RFC 4648) alphabet, no wrapping.
                    // ~1.4 MB on stdout for the fixed 262144-sample
                    // smoke shape — tolerable for a smoke-only path.
                    println!("WAVEFORM_B64={}", base64_encode(&res.waveform_bytes));
                    Ok(())
                }
                Err(msg) => {
                    eprintln!("wasi-nn-vits-smoke: FAILED: {msg}");
                    Err(())
                }
            }
        }
    }

    /// Standard base64 (RFC 4648) encoder — no external crate.
    /// Used for the WAVEFORM_B64 stdout marker line so the M18.9.2
    /// driver can round-trip the raw f32 waveform bytes through the
    /// wasi:cli/run stdio surface without needing a writable preopen.
    fn base64_encode(input: &[u8]) -> String {
        const A: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
        let mut i = 0;
        while i + 3 <= input.len() {
            let n = (input[i] as u32) << 16 | (input[i + 1] as u32) << 8 | input[i + 2] as u32;
            out.push(A[((n >> 18) & 0x3f) as usize] as char);
            out.push(A[((n >> 12) & 0x3f) as usize] as char);
            out.push(A[((n >> 6) & 0x3f) as usize] as char);
            out.push(A[(n & 0x3f) as usize] as char);
            i += 3;
        }
        let rem = input.len() - i;
        if rem == 1 {
            let n = (input[i] as u32) << 16;
            out.push(A[((n >> 18) & 0x3f) as usize] as char);
            out.push(A[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        } else if rem == 2 {
            let n = (input[i] as u32) << 16 | (input[i + 1] as u32) << 8;
            out.push(A[((n >> 18) & 0x3f) as usize] as char);
            out.push(A[((n >> 12) & 0x3f) as usize] as char);
            out.push(A[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        out
    }

    // ── bindings export ───────────────────────────────────────────────
    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
