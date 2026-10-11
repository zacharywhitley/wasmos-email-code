// Host implementation of `tegmentum:inflect/phonemizer.phonemize`. Shells
// out to Node running scripts/phonemize.js. The node script requires
// `piper-phonemize` from the working directory, so the working directory
// (== INFLECT_TTS_ROOT env, default /Users/zacharywhitley/git/inflect-tts/inference-nodejs)
// must contain a compatible install. See docs/milestone-4-plan.md §11 for
// the per-call cost note.

use std::path::PathBuf;
use std::process::Command;

/// Where the phonemizer subprocess runs. Node resolves `piper-phonemize`
/// from this directory, so it needs a `node_modules/piper-phonemize`
/// underneath it.
pub fn phonemizer_working_dir() -> PathBuf {
    if let Ok(root) = std::env::var("INFLECT_TTS_ROOT") {
        PathBuf::from(root).join("inference-nodejs")
    } else {
        PathBuf::from("/Users/zacharywhitley/git/inflect-tts/inference-nodejs")
    }
}

/// Absolute path to the phonemize.js helper script that ships with the
/// host crate. `env!("CARGO_MANIFEST_DIR")` resolves at build time to the
/// host crate root, so this stays correct wherever the binary is run from.
pub fn phonemize_script_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join("phonemize.js")
}

/// Runs the phonemizer subprocess once for `text`. Returns the IPA string
/// on success; any launch/exit/utf8 failure becomes an `Err` string
/// suitable to hand back through the WIT `result<string, string>` boundary.
pub fn phonemize(text: &str) -> Result<String, String> {
    let script = phonemize_script_path();
    let cwd = phonemizer_working_dir();
    let output = Command::new("node")
        .current_dir(&cwd)
        .arg(&script)
        .arg(text)
        .output()
        .map_err(|e| format!("failed to spawn node: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "phonemize.js exited {:?}: {}",
            output.status, stderr
        ));
    }
    String::from_utf8(output.stdout).map_err(|e| format!("non-utf8 phonemizer output: {e}"))
}
