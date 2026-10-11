// End-to-end integration test for the Path A wasmos-linked embedder.
//
// The correctness gate per docs/wasmos-integration-plan.md §4 is
// unchanged from the sibling host: bit-exact MD5
// `65c75c8498be18675f140118953cb406` on nano / CPU / seed=7 through
// the composed path. Bit-exactness holds iff wasmos-runtime is a
// transparent wrapper — same wasi behaviour (stdin, random, clocks),
// same linker order — which the plan predicts.
//
// If wasmos ever changes wasi behaviour in a way that flips a bit,
// this test falls back to the same tolerance-band envelope the
// sibling host uses (≤1.6 % samples differ by ≤2 / 32768). That's
// the M5 divergence signal, not a wasmos-specific one; keeping the
// same fallback makes the two crates directly comparable.
//
// Also exercises `wasmos_runtime::boot::parse_manifest_from_wasm`
// against the composed artifact as the manifest-parse smoke test
// (§4, item 3). The composed component carries a
// `wasmos-provider-manifest` custom section per docs/wasmos-
// integration-plan.md §2 (611 bytes on `inflect.composed.wasm`).

use std::path::PathBuf;

use inflect_component_wasmos_linked::{
    parse_provider_manifest, run_synthesize, SynthesisRequest,
};

const BASELINE_MD5_NANO_CPU_SEED7: &str = "65c75c8498be18675f140118953cb406";

fn inflect_tts_root() -> PathBuf {
    if let Ok(p) = std::env::var("INFLECT_TTS_ROOT") {
        PathBuf::from(p)
    } else {
        PathBuf::from("/Users/zacharywhitley/git/inflect-tts")
    }
}

fn release_wasm(name: &str) -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest.parent().unwrap().parent().unwrap();
    workspace_root.join(format!("target/wasm32-wasip1/release/{name}"))
}

fn model_dir() -> PathBuf {
    inflect_tts_root().join("inference-nodejs/models/nano")
}

fn required_prereqs(component: &PathBuf) -> Vec<PathBuf> {
    vec![
        model_dir().join("encoder.onnx"),
        model_dir().join("decoder.onnx"),
        model_dir().join("config.json"),
        component.clone(),
    ]
}

fn skip_if_missing(paths: &[PathBuf]) -> bool {
    for p in paths {
        if !p.exists() {
            println!(
                "SKIP: {} not present; skipping end-to-end pipeline test",
                p.display()
            );
            return true;
        }
    }
    false
}

fn baseline_request(component: PathBuf) -> SynthesisRequest {
    SynthesisRequest {
        component_wasm: component,
        model_dir: model_dir(),
        text: "A small voice can still have something meaningful to say.".to_string(),
        speed: None,
        variation: None,
        seed: Some(7),
    }
}

fn assert_baseline_shape(result: &inflect_component_wasmos_linked::SynthesisResult) {
    assert_eq!(result.sample_rate, 24000, "sample rate mismatch");
    assert_eq!(result.channels, 1, "channel count mismatch");
    let expected_samples = (155692 - 44) / 2;
    assert_eq!(
        result.samples.len(),
        expected_samples,
        "sample count differs from M5 baseline"
    );
}

#[test]
fn parse_manifest_finds_provider_manifest_custom_section() {
    let component = release_wasm("inflect.composed.wasm");
    if skip_if_missing(&[component.clone()]) {
        return;
    }
    let bytes = std::fs::read(&component).expect("read composed wasm");
    let manifest = parse_provider_manifest(&bytes)
        .expect("wasmos resolver should parse composed component's manifest");
    println!(
        "resolver parsed manifest: name='{}' provides={:?} requires={:?} priority={}",
        manifest.name, manifest.provides, manifest.requires, manifest.priority
    );
    // The composed artifact carries the manifest from
    // `crates/inflect-component/provider-manifest.json` (see
    // docs/wasmos-integration-plan.md §2). Assert the name is
    // non-empty so a future manifest-carrier regression trips the
    // test rather than silently no-oping.
    assert!(!manifest.name.is_empty(), "manifest name should be non-empty");
}

#[test]
fn synthesize_via_wasmos_linker_matches_baseline() {
    let component = release_wasm("inflect.composed.wasm");
    if skip_if_missing(&required_prereqs(&component)) {
        return;
    }

    let result = run_synthesize(&baseline_request(component)).expect("run_synthesize");
    println!(
        "wasmos-linked composed result: sample_rate={} channels={} samples={} inference={:.2}s md5={}",
        result.sample_rate,
        result.channels,
        result.samples.len(),
        result.inference_seconds,
        result.wav_md5_hex,
    );

    assert_baseline_shape(&result);

    if result.wav_md5_hex == BASELINE_MD5_NANO_CPU_SEED7 {
        println!(
            "bit-exact MD5 match against M5 baseline through wasmos-runtime + host:onnx-runtime"
        );
        return;
    }

    // Fallback to the M5 tolerance-band. Same envelope as the sibling
    // host's composed test. If we're outside it, the plan's assumption
    // that wasmos is transparent has broken — document and dig in
    // rather than accepting silent drift.
    let baseline_bytes =
        std::fs::read(baseline_wav_path()).expect("read baseline WAV for tolerance-band check");
    let (differ_count, max_delta) =
        compare_wav_bodies(&result.wav_bytes, &baseline_bytes);
    let total = result.samples.len() as f64;
    let percent = 100.0 * (differ_count as f64) / total;
    println!(
        "wasmos-linked drift vs M5 baseline: {differ_count} samples differ (~{percent:.3}%), max delta {max_delta}"
    );
    assert!(
        max_delta <= 2 && percent <= 1.6,
        "wasmos-linked MD5 {} differs from M5 baseline {} beyond tolerance band",
        result.wav_md5_hex,
        BASELINE_MD5_NANO_CPU_SEED7
    );
}

/// Baseline WAV path — historically written by the retired
/// `inflect-component-wasmos-host/tests/e2e.rs` on its bit-exact
/// partial-plug run. Only consulted on divergence, so it's OK if
/// it's absent (that sibling was retired in the Q3 dep-discipline
/// revisit; anyone re-establishing the baseline would drop a fresh
/// WAV at this path from an equivalent source).
fn baseline_wav_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("target/wasmos-linked-baseline.wav")
}

fn compare_wav_bodies(a: &[u8], b: &[u8]) -> (usize, i32) {
    let a = &a[44..];
    let b = &b[44..];
    assert_eq!(a.len(), b.len(), "sample bytes differ in length");
    let mut differ = 0;
    let mut max_delta = 0;
    for pair in 0..(a.len() / 2) {
        let av = i16::from_le_bytes([a[2 * pair], a[2 * pair + 1]]) as i32;
        let bv = i16::from_le_bytes([b[2 * pair], b[2 * pair + 1]]) as i32;
        if av != bv {
            differ += 1;
            let d = (av - bv).abs();
            if d > max_delta {
                max_delta = d;
            }
        }
    }
    (differ, max_delta)
}
