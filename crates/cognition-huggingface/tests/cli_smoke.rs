//! CLI-shape integration tests — spawn `cognition-hf` and
//! assert its output against synthesized inputs.  Complements
//! the crate's unit tests (plan.rs::tests + card.rs::tests +
//! xet_fetch::tests): unit tests cover library logic; this
//! file covers the binary's argv parsing + subcommand
//! dispatch + user-facing output shape.

use std::fs;
use std::process::Command;

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_cognition-hf")
}

/// `cognition-hf list <bundle-dir>` prints the manifest header
/// + file table for a synthesized bundle.  Uses a hand-written
/// manifest.json shaped like `plan.to_manifest_json()` output.
#[test]
fn list_prints_bundle_summary_for_synthesized_bundle() {
    let tmp = tempdir();
    let bundle = tmp.join("test-bundle");
    fs::create_dir_all(&bundle).unwrap();

    // Minimal manifest matching ImportPlan's serde shape.
    let manifest = r#"{
      "source": {
        "repo": "test-owner/test-model",
        "revision": "main",
        "pipeline_tag": "image-classification"
      },
      "capability": "Classify",
      "runtime_component": "cognition-vit-component",
      "wit_world": "tegmentum:ai/image-classification",
      "plugs": [{
        "name": "inference-provider",
        "satisfier_crate": "inference-provider-ort",
        "required_interface": "tegmentum:ai/inference"
      }],
      "artifacts": [
        {"runtime": "weights", "path": "onnx/model.onnx", "precision": null},
        {"runtime": "config", "path": "config.json", "precision": null}
      ],
      "preprocessor": null,
      "tokenizer": null
    }"#;
    fs::write(bundle.join("manifest.json"), manifest).unwrap();

    // Populate a couple of files so list has sizes to report.
    fs::create_dir_all(bundle.join("onnx")).unwrap();
    fs::write(bundle.join("onnx/model.onnx"), b"\0asm\r\0\x01\0dummy").unwrap();
    fs::write(bundle.join("config.json"), r#"{"model_type": "test"}"#).unwrap();

    let out = Command::new(bin_path())
        .args(["list", bundle.to_str().unwrap()])
        .output()
        .expect("spawn cognition-hf");

    assert!(
        out.status.success(),
        "list should exit 0, got {:?}\nstderr:\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);

    // Header assertions.
    assert!(stdout.contains("repo:         test-owner/test-model@main"), "got: {stdout}");
    assert!(stdout.contains("capability:   Classify"));
    assert!(stdout.contains("runtime:      cognition-vit-component"));
    assert!(stdout.contains("wit-world:    tegmentum:ai/image-classification"));

    // File table assertions.
    assert!(stdout.contains("onnx/model.onnx"));
    assert!(stdout.contains("config.json"));
    assert!(stdout.contains("(weights)"));
    assert!(stdout.contains("(config)"));
}

/// `cognition-hf list` with a nonexistent path exits non-zero.
#[test]
fn list_missing_bundle_dir_errors() {
    let out = Command::new(bin_path())
        .args(["list", "/tmp/definitely-not-a-real-bundle-dir-xxxxx"])
        .output()
        .expect("spawn cognition-hf");
    assert!(!out.status.success());
}

/// `cognition-hf` with no args prints help + exits 0.
#[test]
fn no_args_prints_help() {
    let out = Command::new(bin_path())
        .output()
        .expect("spawn cognition-hf");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("cognition-hf"));
    assert!(stdout.contains("plan"));
    assert!(stdout.contains("fetch"));
    assert!(stdout.contains("pack"));
    assert!(stdout.contains("list"));
}

/// `cognition-hf plan` warns about the Xenova decoder gotcha when
/// the plan is Transcribe.  Uses a whisper card fixture so the
/// plan actually resolves to Transcribe.
#[test]
fn plan_transcribe_emits_decoder_gotcha_warning() {
    let tmp = tempdir();
    let card_dir = tmp.join("whisper-card");
    fs::create_dir_all(&card_dir).unwrap();

    // Minimal whisper card — model_type + architecture is enough
    // to reach Transcribe.
    fs::write(
        card_dir.join("config.json"),
        r#"{
          "model_type": "whisper",
          "architectures": ["WhisperForConditionalGeneration"]
        }"#,
    ).unwrap();

    let out = Command::new(bin_path())
        .args([
            "plan",
            card_dir.to_str().unwrap(),
            "--repo",
            "openai/whisper-tiny.en",
        ])
        .output()
        .expect("spawn cognition-hf");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("decoder_model.onnx"),
        "expected decoder gotcha warning in stderr:\n{stderr}"
    );
    assert!(
        stderr.contains("use_cache_branch"),
        "expected the specific reason in stderr:\n{stderr}"
    );
}

// Ad-hoc tempdir helper — the tempfile crate would be another
// build-time dep just for these three tests, keep it local.
fn tempdir() -> std::path::PathBuf {
    let base = std::env::temp_dir().join(format!(
        "cognition-hf-cli-smoke-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&base).unwrap();
    base
}
