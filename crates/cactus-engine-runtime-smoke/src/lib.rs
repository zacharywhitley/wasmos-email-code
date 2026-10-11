//! W6 — numerical correctness fixture harness for the cactus-wasm port.
//!
//! Three phases:
//!   1. Build-artifact smoke (today): `libcactus_wasm.a` exists at
//!      the configured build dir + exports the expected public C
//!      API symbols.
//!   2. Scalar-kernel correctness (when W3.a completes): run the
//!      stub-free library through a wasmtime embedder, compare
//!      numerical output against reference transcripts.
//!   3. SIMD correctness (W3.b-c): same, after wasm_simd128 paths
//!      light up.
//!
//! See `docs/cactus-engine-port-plan-2026-10-09.md` §W6.

use std::path::PathBuf;

pub struct SmokeConfig {
    pub build_dir: PathBuf,
}

impl SmokeConfig {
    pub fn from_env() -> Option<Self> {
        std::env::var("CACTUS_WASM_BUILD_DIR").ok().map(|p| Self { build_dir: PathBuf::from(p) })
    }

    pub fn default_build_dir() -> PathBuf {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/".into());
        PathBuf::from(home).join("git/cactus-wasm/cactus-kernels/build-wasip2")
    }
}

/// Public C API symbols the wasm archive MUST export.  Matches
/// cactus-wasm/cactus-kernels/cactus_kernels.h.  Expanded in W3.a round-two
/// to assert the real kernels we ported (matmul/attention/conv family,
/// nn activations + sampling, fused Gemma-3 ops) are present.
pub const EXPECTED_SYMBOLS: &[&str] = &[
    // Quant family (W3.c mostly stubbed; signatures resolve for link)
    "cactus_quant_packed_group_bytes",
    "cactus_quant_matmul",
    "cactus_quant_matmul_pair",
    "cactus_quant_matmul_triple",
    "cactus_quant_orthogonal_matmul",
    "cactus_quant_dequantize_hadamard_embedding_row",
    "cactus_quant_dequantize_orthogonal_embedding_row",
    // Audio preproc (dsp.cpp)
    "cactus_hertz_to_mel",
    "cactus_mel_to_hertz",
    "cactus_generate_mel_filter_bank",
    "cactus_spectrogram_to_db",
    // Image codec/preproc
    "cactus_image_load",
    "cactus_image_free",
    "cactus_image_info",
    "cactus_image_convert_to_rgb",
    "cactus_image_resize_float",
    "cactus_image_normalize",
    "cactus_image_to_patches",
    "cactus_image_failure_reason",
    // Core linear-algebra kernels (W3.a round-two)
    "cactus_matmul_f16",
    "cactus_attention_f16",
    "cactus_attention_hybrid_int8_fp16",
    "cactus_conv1d_f16",
    "cactus_conv2d_f16_k3s2p1_nchw",
    "cactus_conv2d_depthwise_f16_k3s2p1_nchw",
    "cactus_conv2d_pointwise_f16_1x1_nchw_gemm",
    "cactus_conv2d_f16_k3s1p1_nchw",
    "cactus_conv1d_pointwise_f16_gemm",
    "cactus_maxpool1d_f16",
    // Reductions + norms + RoPE
    "cactus_sum_axis_f16",
    "cactus_mean_axis_f16",
    "cactus_variance_axis_f16",
    "cactus_rms_norm_f16",
    "cactus_layer_norm_f16",
    "cactus_rope_f16",
    // Elementwise + BLAS-like
    "cactus_add_f16",
    "cactus_multiply_f16",
    "cactus_scalar_op_f16",
    // Activations
    "cactus_relu_f16",
    "cactus_silu_f16",
    "cactus_gelu_f16",
    "cactus_sigmoid_f16",
    "cactus_softcap_f16",
    "cactus_softmax_f16",
    "cactus_glu_f16",
    "cactus_gelu_scaled_multiply_f16",
    "cactus_batchnorm_f16",
    // Sampling (needed for Needle text generation)
    "cactus_sample_f16",
    "cactus_sample_f16_ex",
    "cactus_sample_f32",
    "cactus_sample_f32_ex",
    // Fused Gemma 3 paths
    "cactus_gaussian_topk_f16",
    "cactus_altup_predict_f16",
    "cactus_altup_correct_f16",
    "cactus_gated_deltanet_decode_f16",
    "cactus_gated_deltanet_prefill_f16",
    // KV-cache quant (feeds hybrid attention)
    "cactus_quantize_kv_fp16_to_int8",
    // Quant conversions
    "cactus_int8_to_fp32",
    "cactus_fp32_to_int8",
    "cactus_fp16_to_fp32",
    "cactus_fp32_to_fp16",
    "cactus_fp16_max_abs",
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn get_build_dir() -> Option<PathBuf> {
        SmokeConfig::from_env()
            .map(|c| c.build_dir)
            .or_else(|| {
                let d = SmokeConfig::default_build_dir();
                if d.exists() { Some(d) } else { None }
            })
    }

    #[test]
    fn artifact_exists() {
        let Some(build_dir) = get_build_dir() else {
            eprintln!("skip: CACTUS_WASM_BUILD_DIR unset and default path missing");
            return;
        };
        let archive = build_dir.join("libcactus_wasm.a");
        let kernels = build_dir.join("libcactus_kernels.a");
        assert!(
            archive.exists() || kernels.exists(),
            "no libcactus_wasm.a or libcactus_kernels.a at {:?}",
            build_dir
        );
    }

    #[test]
    fn exported_symbols() {
        let Some(build_dir) = get_build_dir() else {
            eprintln!("skip: CACTUS_WASM_BUILD_DIR unset and default path missing");
            return;
        };
        let archive = build_dir.join("libcactus_wasm.a");
        let archive = if archive.exists() {
            archive
        } else {
            build_dir.join("libcactus_kernels.a")
        };
        if !archive.exists() {
            eprintln!("skip: no cactus wasm archive at {:?}", archive);
            return;
        }
        // Find llvm-nm in common wasi-sdk locations.
        let home = std::env::var("HOME").unwrap_or_default();
        let candidates = [
            format!("{home}/wasi-sdk/bin/llvm-nm"),
            "llvm-nm".to_string(),
            "nm".to_string(),
        ];
        let nm = candidates
            .iter()
            .find(|p| std::path::Path::new(p).exists() || p.as_str() == "nm")
            .cloned()
            .unwrap_or_else(|| "nm".to_string());
        let output = Command::new(&nm)
            .arg("--defined-only")
            .arg(&archive)
            .output();
        let Ok(output) = output else {
            eprintln!("skip: {nm} not usable: {:?}", output.err());
            return;
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut missing: Vec<&str> = Vec::new();
        for sym in EXPECTED_SYMBOLS {
            // Clang mangles C++ names; look for the demangled or
            // mangled form via a substring probe.
            if !stdout.contains(sym) {
                missing.push(*sym);
            }
        }
        assert!(
            missing.is_empty(),
            "missing symbols in {:?}: {:?}",
            archive, missing
        );
    }

    // W6 phase-2 — drive the ported kernels through wasmtime using a
    // C++ harness built against the archive.  Covers five kernels
    // with hand-computed reference values:
    //
    //   matmul_f16, softmax_f16, relu_f16, silu_f16, rms_norm_f16
    //
    // The harness `kernel-smoke.cpp` is at
    // `~/git/cactus-wasm/cactus-kernels/fixtures/kernel-smoke.cpp`;
    // its `main` prints each fixture's PASS/FAIL line to stderr and
    // exits with the number of fails.  We shell-execute wasmtime
    // (same binary used in the compose scripts) and parse the exit
    // code + stderr summary.
    #[test]
    fn kernel_numerical_fixtures() {
        let Some(build_dir) = get_build_dir() else {
            eprintln!("skip: CACTUS_WASM_BUILD_DIR unset and default path missing");
            return;
        };
        let smoke_wasm = build_dir.join("kernel-smoke.wasm");
        if !smoke_wasm.exists() {
            // Try to build it on the fly.
            let fixture_dir = build_dir.parent().and_then(|p| Some(p.join("fixtures")));
            if let Some(fd) = fixture_dir.as_ref() {
                let script = fd.join("build-kernel-smoke.sh");
                if script.exists() {
                    let _ = Command::new("bash").arg(&script).status();
                }
            }
        }
        if !smoke_wasm.exists() {
            eprintln!("skip: kernel-smoke.wasm not at {:?}; run fixtures/build-kernel-smoke.sh in the fork", smoke_wasm);
            return;
        }
        let wasmtime = Command::new("wasmtime").arg("--version").output();
        if wasmtime.is_err() {
            eprintln!("skip: wasmtime binary not available on PATH");
            return;
        }
        // Stage a WASI preopen for fixtures-data so the engine-layer
        // bundle-load fixture (test_engine_init_staged_bundle) can
        // reach the real whisper-small-int4 bundle on disk.
        let fixtures_dir = build_dir.parent().and_then(|p| Some(p.parent()))
            .flatten()
            .map(|p| p.join("fixtures-data"))
            .filter(|p| p.exists());
        let mut cmd = Command::new("wasmtime");
        if let Some(fd) = &fixtures_dir {
            cmd.arg(format!("--dir={}::/bundle", fd.display()))
               .arg("--env").arg("CACTUS_WASM_BUNDLE_STAGED=1");
            // End-to-end transcription fixture runs cactus_transcribe
            // on test.wav through needle-cq4; opt-in by env since the
            // forward pass takes ~30-90s under scalar wasm.
            if std::env::var("CACTUS_WASM_TRANSCRIBE").is_ok() {
                cmd.arg("--env").arg("CACTUS_WASM_TRANSCRIBE=1");
            }
        }
        let out = cmd.arg(&smoke_wasm).output().expect("spawn wasmtime");
        let stderr = String::from_utf8_lossy(&out.stderr);
        println!("kernel-smoke stderr:\n{}", stderr);
        assert!(
            out.status.success(),
            "kernel-smoke.wasm exited non-zero ({:?}): {}",
            out.status.code(), stderr
        );
        // Belt-and-suspenders: parse the SUMMARY line.
        let fails = stderr
            .lines()
            .rev()
            .find_map(|l| l.strip_prefix("SUMMARY: "))
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|n| n.parse::<u32>().ok())
            .expect("missing SUMMARY line");
        assert_eq!(fails, 0, "kernel-smoke reported {fails} numerical failures");
    }

    // W6 phase-3 — engine-layer fixture.  Drives the full ported
    // engine body (cactus_init / cactus_destroy / cactus_get_last_error)
    // through wasmtime, confirming the real engine (not a stub)
    // takes a model path, parses it, and surfaces an error via the
    // standard FFI contract.  Reuses the same kernel-smoke binary;
    // when the engine archive is detected by build-kernel-smoke.sh,
    // it adds `test_engine_init_rejects_bad_path` to the fixture
    // list.  Passes when SUMMARY: 0 failed includes the engine
    // check — folded into `kernel_numerical_fixtures` above.
    //
    // Reserved slot for end-to-end CER-tier fixtures that need HF
    // model weights on disk (Whistle on jfk.wav, Needle on reference
    // transcript).  Those live outside the pure-source port scope
    // because the model-weight staging is a separate concern.
    #[test]
    #[ignore]
    fn whistle_cer_jfk_wav() {
        panic!("W6 phase-4: end-to-end CER needs HF model weights staged on disk; the engine layer is already linked and running (see kernel_numerical_fixtures::engine_init).");
    }
}
