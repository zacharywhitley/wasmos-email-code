//! Gated live integration test: PiperSpeechRunner against
//! the shipped piper.cognition + Xet store.
//!
//! Needs:
//!   - piper.cognition archive at
//!     ~/git/cognition-models/piper.cognition.zip (see
//!     scripts/pack-piper-cmp.sh)
//!   - populated Xet store at ~/.cache/cognition/xet-store
//!     with the two voice-bundle artifacts
//!
//! Gate: RUN_PIPER_SPEECH_RUNNER_SMOKE=1

use std::io::Read;
use std::path::PathBuf;

use cognition_manifest::{ArtifactLocation, CmpManifest};
use cognition_verify::{CapabilityRunner, VectorOutcome};
use cognitionc::{ArtifactResolver, LocalStoreArtifactResolver};
use piper_cognition_demo::PiperSpeechRunner;

fn run_gated<F: FnOnce()>(f: F) {
    if std::env::var("RUN_PIPER_SPEECH_RUNNER_SMOKE").ok().as_deref() != Some("1") {
        eprintln!("skip: RUN_PIPER_SPEECH_RUNNER_SMOKE=1 not set");
        return;
    }
    f();
}

#[test]
fn passes_a_realistic_speech_vector_end_to_end() {
    run_gated(|| {
        let home = std::env::var("HOME").unwrap();
        let archive = PathBuf::from(&home).join("git/cognition-models/piper.cognition.zip");
        let xet_store = PathBuf::from(&home).join(".cache/cognition/xet-store");
        if !archive.is_file() || !xet_store.is_dir() {
            eprintln!(
                "skip: fixture archive or xet store missing (archive={}, xet_store={})",
                archive.display(),
                xet_store.display()
            );
            return;
        }

        // Extract composed wasm + voice files into a temp dir
        // shaped like piper-tts-composed-host expects.
        let work_dir = tempfile::tempdir().unwrap();
        let bytes = std::fs::read(&archive).unwrap();
        let mut zip =
            zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        let composed_wasm = work_dir.path().join("piper.static-table.wasm");
        {
            let mut f = zip.by_name("composed/pipeline.wasm").unwrap();
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).unwrap();
            std::fs::write(&composed_wasm, &buf).unwrap();
        }
        let manifest: CmpManifest = {
            let mut f = zip.by_name("cognition.toml").unwrap();
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            toml::from_str(&s).unwrap()
        };
        let resolver = LocalStoreArtifactResolver::open(&xet_store).unwrap();
        let models_root = work_dir.path().join("models_root");
        let voice_dir = models_root.join("piper-voice");
        std::fs::create_dir_all(&voice_dir).unwrap();
        for artifact in &manifest.artifacts {
            let bytes = match artifact.location() {
                ArtifactLocation::Xet(_) => resolver.resolve(&artifact.digest).unwrap(),
                ArtifactLocation::Path(rel) => {
                    let mut f = zip.by_name(rel).unwrap();
                    let mut buf = Vec::new();
                    f.read_to_end(&mut buf).unwrap();
                    buf
                }
            };
            let filename = match artifact.media_type.as_str() {
                "application/json" => "config.json",
                "application/vnd.onnx" => "model.onnx",
                other => panic!("unexpected media_type {other:?}"),
            };
            std::fs::write(voice_dir.join(filename), &bytes).unwrap();
        }

        // Run a realistic vector.
        let runner = PiperSpeechRunner::new(composed_wasm, models_root);
        let vector = cognition_manifest::VerificationVector {
            name: "hello".into(),
            capability: "tegmentum:ai/speech@0.1.0".into(),
            input: toml::from_str(r#"text = "Hello world""#).unwrap(),
            expected: toml::from_str(
                r#"
sample-rate = 22050
min-samples = 4000
max-samples = 100000
"#,
            )
            .unwrap(),
            tolerance: None,
        };
        let outcome = runner.run(&vector, &[]);
        assert!(
            matches!(outcome, VectorOutcome::Passed),
            "expected Passed, got {outcome:?}"
        );
    });
}

#[test]
fn fails_a_vector_whose_sample_rate_expectation_is_wrong() {
    run_gated(|| {
        let home = std::env::var("HOME").unwrap();
        let archive = PathBuf::from(&home).join("git/cognition-models/piper.cognition.zip");
        let xet_store = PathBuf::from(&home).join(".cache/cognition/xet-store");
        if !archive.is_file() || !xet_store.is_dir() {
            return;
        }
        let work_dir = tempfile::tempdir().unwrap();
        let bytes = std::fs::read(&archive).unwrap();
        let mut zip =
            zip::ZipArchive::new(std::io::Cursor::new(&bytes)).unwrap();
        let composed_wasm = work_dir.path().join("piper.static-table.wasm");
        {
            let mut f = zip.by_name("composed/pipeline.wasm").unwrap();
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).unwrap();
            std::fs::write(&composed_wasm, &buf).unwrap();
        }
        let manifest: CmpManifest = {
            let mut f = zip.by_name("cognition.toml").unwrap();
            let mut s = String::new();
            f.read_to_string(&mut s).unwrap();
            toml::from_str(&s).unwrap()
        };
        let resolver = LocalStoreArtifactResolver::open(&xet_store).unwrap();
        let models_root = work_dir.path().join("models_root");
        let voice_dir = models_root.join("piper-voice");
        std::fs::create_dir_all(&voice_dir).unwrap();
        for artifact in &manifest.artifacts {
            let bytes = match artifact.location() {
                ArtifactLocation::Xet(_) => resolver.resolve(&artifact.digest).unwrap(),
                ArtifactLocation::Path(rel) => {
                    let mut f = zip.by_name(rel).unwrap();
                    let mut buf = Vec::new();
                    f.read_to_end(&mut buf).unwrap();
                    buf
                }
            };
            let filename = match artifact.media_type.as_str() {
                "application/json" => "config.json",
                "application/vnd.onnx" => "model.onnx",
                _ => continue,
            };
            std::fs::write(voice_dir.join(filename), &bytes).unwrap();
        }
        let runner = PiperSpeechRunner::new(composed_wasm, models_root);
        let vector = cognition_manifest::VerificationVector {
            name: "wrong-sr".into(),
            capability: "tegmentum:ai/speech@0.1.0".into(),
            input: toml::from_str(r#"text = "Hi""#).unwrap(),
            // Wrong: piper is 22050, not 16000.
            expected: toml::from_str(r#"sample-rate = 16000"#).unwrap(),
            tolerance: None,
        };
        let outcome = runner.run(&vector, &[]);
        match outcome {
            VectorOutcome::Failed { diff } => {
                assert!(diff.contains("sample-rate"), "diff: {diff}");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    });
}
