//! Shell-out wrapper around the `smolvm pack` CLI.
//!
//! The `.smolmachine` binary format is not publicly documented and the
//! smolfleet REST surface has no artifact-upload path (see
//! `wasm-machine/docs/design/smol-target.md`, decision D2). The only
//! supported publish mechanism is `smolvm pack push`, which uses OCI
//! registry conventions and the credentials under
//! `smolvm config registries edit`.
//!
//! Slice 3 covers the operations the realizer actually needs:
//!
//! - [`version()`] — `smolvm --version` sanity check so the controld can
//!   detect a missing CLI at admission time.
//! - [`inspect()`] — `smolvm pack inspect <file>` to recover size and
//!   digest for the artifact store.
//! - [`push()`]   — `smolvm pack push <ref> -f <file>` to publish an
//!   artifact to a registry that smolfleet can later pull from.
//!
//! Building a `.smolmachine` *from* a sealed MachineSpec (`stage_from_spec`
//! + `pack create`) is a documented follow-on — the `smolvm pack create`
//! CLI only confirms a `--from-vm` entry point today, and WasmMachine
//! produces its artifacts as (kernel, rootfs, disks) rather than as a
//! running smol VM. Tracked in `docs/design/smol-target.md` Q1.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde::{Deserialize, Serialize};

/// Locate the `smolvm` CLI. Honours `$SMOLVM` for test harnesses.
fn smolvm_bin() -> OsString {
    std::env::var_os("SMOLVM").unwrap_or_else(|| OsString::from("smolvm"))
}

/// `smolvm --version` output; thin so callers can log it unmodified.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmolvmVersion {
    pub raw: String,
}

/// Metadata recovered from `smolvm pack inspect`.
///
/// `size` is read via the local filesystem (always available). The
/// remaining fields are best-effort — `smolvm pack inspect`'s exact
/// output format isn't publicly specified, so we parse a few labelled
/// lines leniently and leave the raw stdout available on `raw`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackInspection {
    pub path: PathBuf,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    /// Raw stdout from `smolvm pack inspect` for callers that want to
    /// preserve or re-parse it later.
    pub raw: String,
}

#[derive(Debug, thiserror::Error)]
pub enum PackError {
    #[error("smolvm CLI not found or not executable (set $SMOLVM to override)")]
    SmolvmMissing,
    #[error("pack file does not exist: {0}")]
    FileNotFound(PathBuf),
    #[error("smolvm {op} exited with status {status}: {stderr}")]
    CommandFailed {
        op: &'static str,
        status: i32,
        stderr: String,
    },
    #[error("io error running smolvm {op}: {source}")]
    Io {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },
}

fn run(op: &'static str, mut cmd: Command) -> Result<Output, PackError> {
    let out = cmd.output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => PackError::SmolvmMissing,
        _ => PackError::Io { op, source: e },
    })?;
    if !out.status.success() {
        return Err(PackError::CommandFailed {
            op,
            status: out.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(out)
}

/// `smolvm --version`.
pub fn version() -> Result<SmolvmVersion, PackError> {
    let mut cmd = Command::new(smolvm_bin());
    cmd.arg("--version");
    let out = run("--version", cmd)?;
    Ok(SmolvmVersion {
        raw: String::from_utf8_lossy(&out.stdout).trim().to_string(),
    })
}

/// `smolvm pack inspect <file>`.
pub fn inspect(file: &Path) -> Result<PackInspection, PackError> {
    if !file.exists() {
        return Err(PackError::FileNotFound(file.to_path_buf()));
    }
    let size_bytes = std::fs::metadata(file)
        .map_err(|e| PackError::Io {
            op: "pack inspect (stat)",
            source: e,
        })?
        .len();

    let mut cmd = Command::new(smolvm_bin());
    cmd.args(["pack", "inspect"]).arg(file);
    let out = run("pack inspect", cmd)?;
    let raw = String::from_utf8_lossy(&out.stdout).into_owned();
    let (digest, arch) = parse_inspect(&raw);
    Ok(PackInspection {
        path: file.to_path_buf(),
        size_bytes,
        digest,
        arch,
        raw,
    })
}

/// `smolvm pack push <reference> -f <file>`.
///
/// Registry credentials come from `smolvm config registries edit`;
/// if `registry_base` is set it is prepended to `reference` with a
/// `/` separator, matching the OCI reference convention
/// (e.g. `registry.example.com/team/python-tools:v1`).
pub fn push(file: &Path, reference: &str, registry_base: Option<&str>) -> Result<(), PackError> {
    if !file.exists() {
        return Err(PackError::FileNotFound(file.to_path_buf()));
    }
    let full_ref = match registry_base {
        Some(base) => format!("{}/{}", base.trim_end_matches('/'), reference),
        None => reference.to_string(),
    };
    let mut cmd = Command::new(smolvm_bin());
    cmd.args(["pack", "push", &full_ref, "-f"]).arg(file);
    run("pack push", cmd)?;
    Ok(())
}

/// Lenient parse of `smolvm pack inspect` labelled output. The CLI's
/// exact format is not publicly specified, so we recognise a few common
/// shapes without hard-failing when they are missing.
fn parse_inspect(raw: &str) -> (Option<String>, Option<String>) {
    let mut digest = None;
    let mut arch = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        let (key, value) = match trimmed.split_once(':') {
            Some((k, v)) => (k.trim().to_ascii_lowercase(), v.trim()),
            None => continue,
        };
        match key.as_str() {
            "digest" | "sha256" | "content-digest" => digest = Some(value.to_string()),
            "arch" | "architecture" | "platform" => arch = Some(value.to_string()),
            _ => {}
        }
    }
    (digest, arch)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_inspect_extracts_digest_and_arch() {
        let raw = "name: library/go\n\
                   Digest: sha256:deadbeef\n\
                   Arch: arm64\n\
                   size: 123456";
        let (digest, arch) = parse_inspect(raw);
        assert_eq!(digest.as_deref(), Some("sha256:deadbeef"));
        assert_eq!(arch.as_deref(), Some("arm64"));
    }

    #[test]
    fn parse_inspect_tolerates_missing_fields() {
        let (digest, arch) = parse_inspect("name: foo\nsize: 42\n");
        assert!(digest.is_none());
        assert!(arch.is_none());
    }

    #[test]
    fn parse_inspect_handles_empty_input() {
        let (digest, arch) = parse_inspect("");
        assert!(digest.is_none());
        assert!(arch.is_none());
    }

    #[test]
    fn inspect_errors_on_missing_file() {
        let err = inspect(Path::new("/nonexistent/does-not-exist.smolmachine")).unwrap_err();
        assert!(matches!(err, PackError::FileNotFound(_)));
    }

    #[test]
    fn push_errors_on_missing_file() {
        let err = push(
            Path::new("/nonexistent/does-not-exist.smolmachine"),
            "library/go:latest",
            None,
        )
        .unwrap_err();
        assert!(matches!(err, PackError::FileNotFound(_)));
    }

    /// Covers the SmolvmMissing branch deterministically via $SMOLVM.
    #[test]
    fn version_reports_missing_binary() {
        // Previous value gets restored at scope end.
        let prev = std::env::var_os("SMOLVM");
        // SAFETY: tests in this file run under cargo's default serial
        // mode; no other thread observes $SMOLVM at the same time.
        unsafe { std::env::set_var("SMOLVM", "/nonexistent/smolvm-does-not-exist") };
        let err = version().unwrap_err();
        match prev {
            Some(p) => unsafe { std::env::set_var("SMOLVM", p) },
            None => unsafe { std::env::remove_var("SMOLVM") },
        }
        assert!(matches!(err, PackError::SmolvmMissing));
    }
}
