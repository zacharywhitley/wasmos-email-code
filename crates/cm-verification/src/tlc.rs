//! Thin wrapper around spawning `java -cp tla2tools.jar tlc2.TLC`.
//!
//! The runner locates `tools/_install/tla2tools.jar` under the
//! verification root. If the jar is absent, invocation returns
//! [`TlcError::ToolchainMissing`] with the exact installer command
//! the caller should run — the orchestrator surfaces this as the
//! `Unsupported` verification status.
//!
//! TLC is run with `-tool`, which emits structured `@!@!@STARTMSG`
//! blocks that [`crate::trace_extract`] parses. The runner itself
//! does not interpret the output — it captures stdout + stderr into
//! a single [`TlcRun`] and returns it.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// Outcome of running TLC on one (`.tla`, `.cfg`) pair.
#[derive(Debug)]
pub struct TlcRun {
    /// Combined stdout + stderr.
    pub output: String,
    /// Process exit code. Non-zero when TLC reports a violation OR
    /// when TLC itself fails to parse; callers must consult `output`
    /// to tell those apart.
    pub exit_code: i32,
}

/// Errors from spawning TLC.
#[derive(Debug, thiserror::Error)]
pub enum TlcError {
    /// `tools/_install/tla2tools.jar` is missing.
    #[error(
        "TLA+ toolchain not installed at {jar}; run `./verification/component-model/tools/install.sh`"
    )]
    ToolchainMissing {
        /// Where the jar was expected.
        jar: PathBuf,
    },
    /// `java` not found on PATH or spawn failed.
    #[error("could not spawn java: {source}")]
    SpawnFailed {
        /// Underlying IO error.
        #[source]
        source: std::io::Error,
    },
    /// The named .tla or .cfg file does not exist.
    #[error("file not found: {path}")]
    FileNotFound {
        /// The missing file.
        path: PathBuf,
    },
}

/// Run TLC on a (spec, cfg) pair located under `verification_root`.
///
/// # Errors
///
/// Returns [`TlcError::ToolchainMissing`] when the pinned jar is
/// absent, [`TlcError::FileNotFound`] when the spec/cfg don't exist,
/// and [`TlcError::SpawnFailed`] when the Java process fails to start.
pub fn run(verification_root: &Path, spec: &Path, cfg: &Path) -> Result<TlcRun, TlcError> {
    let jar = verification_root.join("tools/_install/tla2tools.jar");
    if !jar.exists() {
        return Err(TlcError::ToolchainMissing { jar });
    }
    if !spec.exists() {
        return Err(TlcError::FileNotFound {
            path: spec.to_path_buf(),
        });
    }
    if !cfg.exists() {
        return Err(TlcError::FileNotFound {
            path: cfg.to_path_buf(),
        });
    }

    let output = Command::new("java")
        .arg("-XX:+UseParallelGC")
        .arg("-cp")
        .arg(&jar)
        .arg("tlc2.TLC")
        .arg("-tool")
        .arg("-config")
        .arg(cfg)
        .arg(spec)
        .output()
        .map_err(|e| TlcError::SpawnFailed { source: e })?;

    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    combined.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(TlcRun {
        output: combined,
        exit_code: output.status.code().unwrap_or(-1),
    })
}
