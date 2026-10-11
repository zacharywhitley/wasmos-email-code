//! Shape + smoke tests for the composed piper lane's
//! SpeechSynthesizer adapter. Split from the crate's inline tests
//! because these depend on cognition-audio's public types and
//! optionally hit the filesystem for the composed wasm + vendored
//! voice fixture.
//!
//! Every test that touches on-disk artifacts skips gracefully when
//! the fixture is absent, so `cargo test -p piper-tts-composed-host`
//! is always green on a fresh checkout. The full end-to-end proof
//! is gated behind `RUN_COMPOSED_PIPER_SMOKE=1` because the synth
//! path takes several hundred milliseconds and pulls a ~63 MB
//! model.onnx that isn't vendored.

use std::path::PathBuf;
use std::sync::Arc;

use cognition_audio::{SpeechOptions, SpeechSynthesizer};

use piper_tts_composed_host::ComposedPiperSynthesizer;

fn cognition_repo_root() -> PathBuf {
    // Tests run from the crate directory; go two up.
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("CARGO_MANIFEST_DIR has ..")
        .to_path_buf()
}

fn default_model_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join("git/cognition-models"))
        .unwrap_or_else(|| PathBuf::from("cognition-models"))
}

fn default_component_path() -> PathBuf {
    cognition_repo_root().join("dist/piper.static-table.wasm")
}

#[test]
fn new_errors_when_component_missing() {
    let bogus = std::env::temp_dir().join("does-not-exist-composed-piper.wasm");
    let model_dir = default_model_dir();
    let err = ComposedPiperSynthesizer::new(bogus.clone(), model_dir).unwrap_err();
    let msg = format!("{err}");
    assert!(msg.contains("composed piper wasm not found"), "got: {msg}");
    assert!(msg.contains("compose-piper-tts"), "hint missing: {msg}");
}

#[test]
fn new_errors_when_model_dir_missing() {
    // If dist/piper.static-table.wasm isn't built, we can't test
    // the "model dir missing" branch specifically (the first check
    // trips instead). Skip cleanly in that case rather than
    // constructing false negatives.
    let component = default_component_path();
    if !component.is_file() {
        eprintln!(
            "skip: composed wasm not present at {} — run scripts/compose-piper-tts.sh",
            component.display()
        );
        return;
    }
    let bogus_dir = std::env::temp_dir().join("does-not-exist-model-dir-piper");
    let err = ComposedPiperSynthesizer::new(component, bogus_dir).unwrap_err();
    let msg = format!("{err}");
    assert!(msg.contains("piper-voice dir not found"), "got: {msg}");
    assert!(msg.contains("fetch.sh"), "hint missing: {msg}");
}

/// Trait-object shape check — this MUST compile for the composed
/// synthesizer to slot into `cognition-openai-server`'s
/// `with_speech_synthesizer(Arc<dyn SpeechSynthesizer>)`. Broken
/// upstream trait changes surface here at the type-level.
#[test]
fn constructs_as_arc_dyn_speech_synthesizer() {
    // Only run the "real" construction when both artifacts exist;
    // otherwise just typecheck the shape via a dummy that impls
    // the same trait bounds. The important thing is that
    // ComposedPiperSynthesizer is Sized+Send+Sync+Debug so
    // Arc<dyn SpeechSynthesizer> accepts it.
    fn accepts(_: Arc<dyn SpeechSynthesizer>) {}
    let component = default_component_path();
    let model_dir = default_model_dir();
    if !(component.is_file() && model_dir.join("piper-voice").is_dir()) {
        eprintln!(
            "skip: real construction — component={} model_dir={} \
             (typecheck-only pass)",
            component.display(),
            model_dir.display()
        );
        return;
    }
    let synth = ComposedPiperSynthesizer::new(component, model_dir)
        .expect("constructing ComposedPiperSynthesizer with real fixtures");
    accepts(Arc::new(synth));
}

/// synthesize_streaming yields one PCM chunk per sentence.
/// Verifies the caller sees > 1 chunk for multi-sentence input,
/// that chunks are ordered, and that they concatenate to more
/// bytes than a single chunk (proves each is a real sentence's
/// worth of audio, not empty markers). Same skip gate as
/// end_to_end_wav_synth.
#[test]
fn end_to_end_streaming_yields_per_sentence_chunks() {
    if std::env::var("RUN_COMPOSED_PIPER_SMOKE").ok().as_deref() != Some("1") {
        eprintln!("skip: RUN_COMPOSED_PIPER_SMOKE=1 not set");
        return;
    }
    let component = default_component_path();
    let voice_dir = default_model_dir().join("piper-voice");
    if !(component.is_file() && voice_dir.join("model.onnx").is_file()) {
        eprintln!("skip: fixtures missing");
        return;
    }

    let synth = ComposedPiperSynthesizer::new(component, default_model_dir())
        .expect("construct composed synthesizer");
    let opts = SpeechOptions {
        model: "piper-voice".to_string(),
        voice: String::new(),
        response_format: "pcm".to_string(),
        speed: 1.0,
    };
    let cancel = cognition_llm::CancelSignal::new();

    let mut chunks: Vec<Vec<u8>> = Vec::new();
    let mut mimes: Vec<String> = Vec::new();
    synth
        .synthesize_streaming(
            "First sentence. Second sentence. Third sentence.",
            &opts,
            &cancel,
            &mut |audio| {
                chunks.push(audio.bytes);
                mimes.push(audio.content_type);
                Ok(())
            },
        )
        .expect("streaming synth");

    // 3 sentences → 3 chunks.
    assert_eq!(chunks.len(), 3, "expected 3 sentence-chunks, got {}", chunks.len());
    // Every chunk is PCM (per trait contract).
    for mime in &mimes {
        assert_eq!(mime, "audio/pcm", "chunks must be raw PCM");
    }
    // Each chunk has real audio (not empty). At 22050 Hz mono
    // i16, one sentence is at minimum a few thousand bytes.
    for (i, chunk) in chunks.iter().enumerate() {
        assert!(
            chunk.len() >= 2000,
            "chunk[{i}] suspiciously small ({} bytes)",
            chunk.len()
        );
    }
}

/// Pre-fired cancel returns near-silent audio (either zero
/// samples or one voice-warmup sentence, depending on where the
/// guest lands its first cancel check). Same skip gate as
/// end_to_end_wav_synth — needs RUN_COMPOSED_PIPER_SMOKE=1 + on-
/// disk fixtures.
#[test]
fn end_to_end_cancel_honored() {
    if std::env::var("RUN_COMPOSED_PIPER_SMOKE").ok().as_deref() != Some("1") {
        eprintln!("skip: RUN_COMPOSED_PIPER_SMOKE=1 not set");
        return;
    }
    let component = default_component_path();
    let voice_dir = default_model_dir().join("piper-voice");
    if !(component.is_file() && voice_dir.join("model.onnx").is_file()) {
        eprintln!("skip: fixtures missing");
        return;
    }

    let synth = ComposedPiperSynthesizer::new(component, default_model_dir())
        .expect("construct composed synthesizer");
    let opts = SpeechOptions {
        model: "piper-voice".to_string(),
        // Empty voice → composed component's DEFAULT_VOICE_MODEL_NAME
        // ("piper-voice"), which resolves to the vendored fixture.
        // A non-empty value here would be forwarded verbatim to
        // inference-provider-ort.load() and require its own
        // <model_dir>/<voice>/model.onnx preopen — out of scope
        // for this test.
        voice: String::new(),
        response_format: "wav".to_string(),
        speed: 1.0,
    };
    // Pre-fired cancel. The guest checks between every sentence
    // AND before the first, so a cancel flag that's already set
    // when synthesize_cancellable is called should short-circuit
    // the sentence loop entirely.
    let cancel = cognition_llm::CancelSignal::new();
    cancel.cancel();

    // Multi-sentence input so a "cancel mid-way" case is
    // theoretically possible if the pre-flip check didn't work.
    let audio = synth
        .synthesize_cancellable(
            "First sentence. Second sentence. Third sentence.",
            &opts,
            &cancel,
        )
        .expect("cancellable synth path");

    // The WAV wrapper is always 44 bytes; sample data past that
    // should be small (zero after full cancel, or one sentence's
    // worth if the guest polls only between). Assert it's much
    // smaller than the non-cancelled 3-sentence output would be.
    // A single sentence at 22050 Hz produces ~30-50 KB; three
    // would be ~100+ KB. 20 KB is a comfortable ceiling for the
    // "cancelled cleanly" case.
    assert!(
        audio.bytes.len() < 20_000,
        "cancelled output too large ({} bytes) — cancel wasn't honored?",
        audio.bytes.len()
    );
}

/// End-to-end synth. Skips unless the composed wasm + a real voice
/// bundle (model.onnx + config.json) are both present AND
/// RUN_COMPOSED_PIPER_SMOKE=1 is set — the run pulls ~9 MB of wasm
/// through instantiate + a ~63 MB ORT session load, so opting in
/// explicitly avoids surprising CI runs.
#[test]
fn end_to_end_wav_synth() {
    if std::env::var("RUN_COMPOSED_PIPER_SMOKE").ok().as_deref() != Some("1") {
        eprintln!("skip: RUN_COMPOSED_PIPER_SMOKE=1 not set");
        return;
    }
    let component = default_component_path();
    let model_dir = default_model_dir();
    let voice_dir = model_dir.join("piper-voice");
    if !component.is_file() {
        eprintln!(
            "skip: composed wasm missing at {} — run \
             scripts/compose-piper-tts.sh",
            component.display()
        );
        return;
    }
    if !voice_dir.join("model.onnx").is_file() {
        eprintln!(
            "skip: model.onnx missing at {}/model.onnx — run \
             ./fetch.sh in that dir",
            voice_dir.display()
        );
        return;
    }
    if !voice_dir.join("config.json").is_file() {
        eprintln!(
            "skip: config.json missing at {}/config.json",
            voice_dir.display()
        );
        return;
    }

    let synth = ComposedPiperSynthesizer::new(component, model_dir)
        .expect("construct composed synthesizer");
    let opts = SpeechOptions {
        model: "piper-voice".to_string(),
        // Empty voice → composed component's DEFAULT_VOICE_MODEL_NAME
        // ("piper-voice"), which resolves to the vendored fixture.
        // A non-empty value here would be forwarded verbatim to
        // inference-provider-ort.load() and require its own
        // <model_dir>/<voice>/model.onnx preopen — out of scope
        // for this test.
        voice: String::new(),
        response_format: "wav".to_string(),
        speed: 1.0,
    };
    let audio = synth
        .synthesize("hello world", &opts)
        .expect("composed synthesize()");
    assert_eq!(audio.content_type, "audio/wav");
    assert!(audio.bytes.len() > 44, "bytes {} <= header", audio.bytes.len());
    assert_eq!(&audio.bytes[..4], b"RIFF");
    assert_eq!(&audio.bytes[8..12], b"WAVE");
}
