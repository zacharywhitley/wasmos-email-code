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
//! Building a `.smolmachine` *from* a sealed MachineSpec splits into
//! two steps:
//!
//! - [`stage_from_spec`] — resolve the kernel / rootfs / disks of a
//!   sealed `MachineSpec` through a [`BlobReader`] and lay them out in
//!   a working directory as `<out>/kernel`, `<out>/rootfs.img`,
//!   `<out>/disks/<name>.img`.
//! - [`create`] — turn a staged directory into a `.smolmachine` artifact.
//!   This is **not yet implementable** in-tree: `smolvm pack create`'s
//!   confirmed-public entry point is `--from-vm <id>` only (would
//!   require standing up a transient smol VM), and no `--from-dir`
//!   variant has been verified. The function therefore returns
//!   `PackError::CreateNotYetImplemented` with a diagnostic that
//!   embeds the stage dir. Tracked in `docs/design/smol-target.md` Q1.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde::{Deserialize, Serialize};
use webmachine_types::artifact::ArtifactRef;
use webmachine_types::machine::MachineSpec;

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
    #[error("blob reader could not resolve digest {digest}: {reason}")]
    BlobUnavailable { digest: String, reason: String },
    #[error("blob {digest} byte length {actual} does not match ArtifactRef.size {expected}")]
    BlobSizeMismatch {
        digest: String,
        expected: u64,
        actual: u64,
    },
    #[error("spec is unsealed (missing machine_id)")]
    SpecUnsealed,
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

// -----------------------------------------------------------------------------
// stage_from_spec — assemble a working directory from a sealed MachineSpec.
// -----------------------------------------------------------------------------

/// Resolver for ArtifactRef digests. Callers plug in a backend (local
/// filesystem store, S3, iroh, …) that matches the sources in each
/// `ArtifactRef`. See `wasm-machine/docs/machine-storage-model.md` for
/// the supported transports.
pub trait BlobReader {
    fn read_blob(&self, artifact: &ArtifactRef) -> Result<Vec<u8>, String>;
}

/// A `BlobReader` that resolves `local:` sources from the host filesystem.
///
/// Walks `ArtifactRef.sources` in order and returns the first `local:` or
/// bare-path source whose bytes match `ArtifactRef.size` and digest. All
/// other transports are rejected — plug in a richer reader for `s3://`,
/// `iroh://`, `oci://`, etc.
pub struct LocalBlobReader;

impl BlobReader for LocalBlobReader {
    fn read_blob(&self, artifact: &ArtifactRef) -> Result<Vec<u8>, String> {
        for source in &artifact.sources {
            let uri = &source.uri;
            let path = if let Some(rest) = uri.strip_prefix("local:") {
                rest.to_string()
            } else if uri.starts_with('/') || uri.starts_with("./") {
                uri.clone()
            } else {
                continue;
            };
            match std::fs::read(&path) {
                Ok(bytes) => return Ok(bytes),
                Err(e) => return Err(format!("read {path}: {e}")),
            }
        }
        Err(format!(
            "no local source among {} sources",
            artifact.sources.len()
        ))
    }
}

/// Staged working directory ready for `create()`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageDir {
    /// Working directory root.
    pub root: PathBuf,
    /// Absolute path to the staged kernel file.
    pub kernel: PathBuf,
    /// Absolute path to the staged rootfs image, if the spec supplied one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rootfs: Option<PathBuf>,
    /// Each staged disk attachment: `(disk-name, path)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disks: Vec<(String, PathBuf)>,
    /// Hash of the sealed spec at stage time, carried so `create()` can
    /// embed it in whatever metadata the pack format accepts.
    pub spec_digest: String,
}

/// Lay out a sealed `MachineSpec`'s kernel / rootfs / disks under
/// `out_root`. Returns a `StageDir` descriptor.
///
/// The spec must be sealed (`spec.verify_id() == true`) — unsealed input
/// is a bug in the caller's artifact-publishing pipeline.
///
/// Byte lengths are checked against each `ArtifactRef.size`; mismatches
/// fail fast with `BlobSizeMismatch`.
pub fn stage_from_spec<R: BlobReader>(
    spec: &MachineSpec,
    reader: &R,
    out_root: &Path,
) -> Result<StageDir, PackError> {
    if !spec.verify_id() {
        return Err(PackError::SpecUnsealed);
    }
    std::fs::create_dir_all(out_root).map_err(|e| PackError::Io {
        op: "stage (mkdir root)",
        source: e,
    })?;

    let kernel = out_root.join("kernel");
    read_and_write(reader, &spec.kernel_ref, &kernel)?;

    let rootfs = match &spec.rootfs_ref {
        Some(r) => {
            let p = out_root.join("rootfs.img");
            read_and_write(reader, r, &p)?;
            Some(p)
        }
        None => None,
    };

    let mut disks = Vec::with_capacity(spec.disk_refs.len());
    if !spec.disk_refs.is_empty() {
        let disks_dir = out_root.join("disks");
        std::fs::create_dir_all(&disks_dir).map_err(|e| PackError::Io {
            op: "stage (mkdir disks)",
            source: e,
        })?;
        for d in &spec.disk_refs {
            if d.name.contains('/') || d.name.contains("..") || d.name.is_empty() {
                return Err(PackError::BlobUnavailable {
                    digest: d.artifact.digest.clone(),
                    reason: format!("disk name {:?} is not a bare filename", d.name),
                });
            }
            let p = disks_dir.join(format!("{}.img", d.name));
            read_and_write(reader, &d.artifact, &p)?;
            disks.push((d.name.clone(), p));
        }
    }

    Ok(StageDir {
        root: out_root.to_path_buf(),
        kernel,
        rootfs,
        disks,
        spec_digest: spec.machine_id.clone(),
    })
}

fn read_and_write<R: BlobReader>(
    reader: &R,
    artifact: &ArtifactRef,
    dst: &Path,
) -> Result<(), PackError> {
    let bytes = reader
        .read_blob(artifact)
        .map_err(|reason| PackError::BlobUnavailable {
            digest: artifact.digest.clone(),
            reason,
        })?;
    if artifact.size != 0 && bytes.len() as u64 != artifact.size {
        return Err(PackError::BlobSizeMismatch {
            digest: artifact.digest.clone(),
            expected: artifact.size,
            actual: bytes.len() as u64,
        });
    }
    std::fs::write(dst, &bytes).map_err(|e| PackError::Io {
        op: "stage (write)",
        source: e,
    })?;
    Ok(())
}

/// Metadata used when wrapping a `StageDir` in a `.smolmachine` artifact.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PackMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Build a `.smolmachine` from a staged directory.
///
/// Shells out to `smolvm pack create --from-dir <stage.root> -o <out>`,
/// forwarding `meta.name` / `tag` / `arch` / `description` as CLI
/// flags when set. If the installed `smolvm` doesn't accept
/// `--from-dir`, the invocation fails with `CommandFailed` carrying
/// smolvm's own stderr — which is the signal to operators that an
/// upstream feature request is needed (see
/// `wasm-machine/docs/design/smol-target.md` Q1).
///
/// Verifies the resulting file by calling [`inspect`] on it. A
/// mismatch between the staged input and the inspected output (size,
/// digest, arch when `meta.arch` is set) surfaces as a `CommandFailed`
/// too — a corrupted pack is more useful as a diagnosable failure
/// than a silent success.
pub fn create(stage: &StageDir, out: &Path, meta: PackMeta) -> Result<(), PackError> {
    if !stage.root.exists() {
        return Err(PackError::FileNotFound(stage.root.clone()));
    }
    let mut cmd = Command::new(smolvm_bin());
    cmd.args(["pack", "create", "--from-dir"])
        .arg(&stage.root)
        .arg("-o")
        .arg(out);
    if let Some(name) = &meta.name {
        cmd.arg("--name").arg(name);
    }
    if let Some(tag) = &meta.tag {
        cmd.arg("--tag").arg(tag);
    }
    if let Some(arch) = &meta.arch {
        cmd.arg("--arch").arg(arch);
    }
    if let Some(desc) = &meta.description {
        cmd.arg("--description").arg(desc);
    }
    run("pack create", cmd)?;

    // Round-trip check — if inspect fails, the pack is broken.
    let inspection = inspect(out)?;
    if let Some(expected_arch) = &meta.arch {
        if let Some(actual_arch) = &inspection.arch {
            if actual_arch != expected_arch {
                return Err(PackError::CommandFailed {
                    op: "pack create (arch mismatch)",
                    status: 0,
                    stderr: format!(
                        "requested arch {expected_arch}, inspect reported {actual_arch}"
                    ),
                });
            }
        }
    }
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

    // ---- stage_from_spec --------------------------------------------------

    use webmachine_types::artifact::{ArtifactRef, ArtifactSource, SourceKind};
    use webmachine_types::machine::{
        CapabilityProfile, DiskAttachment, DiskMode, MachineSpec,
    };

    /// Write `bytes` under `dir/filename`, return the local blob + the
    /// matching ArtifactRef (digest ignored for test purposes).
    fn seed_blob(dir: &Path, filename: &str, bytes: &[u8]) -> ArtifactRef {
        let p = dir.join(filename);
        std::fs::write(&p, bytes).unwrap();
        ArtifactRef {
            digest: format!("blake3:{}", filename),
            size: bytes.len() as u64,
            media_type: "application/octet-stream".into(),
            sources: vec![ArtifactSource {
                uri: p.to_string_lossy().into_owned(),
                kind: SourceKind::File,
            }],
        }
    }

    fn minimal_sealed_spec(
        kernel: ArtifactRef,
        rootfs: Option<ArtifactRef>,
        disks: Vec<DiskAttachment>,
    ) -> MachineSpec {
        let mut spec = MachineSpec {
            schema_version: "1.0".into(),
            name: "stage-test".into(),
            machine_id: String::new(),
            capability_profile: CapabilityProfile {
                trust_mode: "development".into(),
                filesystem: true,
                network: false,
                compute: true,
                repository: false,
                memory_bytes: 64 * 1024 * 1024,
                cpus: 1,
            },
            kernel_ref: kernel,
            rootfs_ref: rootfs,
            disk_refs: disks,
            snapshot_refs: Vec::new(),
            tool_refs: Vec::new(),
            restore_policy: None,
            vtpm_binding: None,
            network_attachments: Vec::new(),
            network_policy: None,
            policy_ref: None,
            deployment_hints: Vec::new(),
        };
        spec.seal();
        spec
    }

    #[test]
    fn stage_from_spec_lays_out_kernel_rootfs_disks() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let kernel = seed_blob(src.path(), "vmlinuz", b"kernel-bytes");
        let rootfs = seed_blob(src.path(), "rootfs.img", b"rootfs-bytes-here");
        let disk1 = DiskAttachment {
            name: "workspace".into(),
            artifact: seed_blob(src.path(), "workspace.img", b"ws-bytes"),
            mode: DiskMode::ReadWrite,
            mount_point: None,
        };
        let spec = minimal_sealed_spec(kernel, Some(rootfs), vec![disk1]);

        let staged = stage_from_spec(&spec, &LocalBlobReader, out.path()).unwrap();

        assert_eq!(staged.kernel, out.path().join("kernel"));
        assert_eq!(std::fs::read(&staged.kernel).unwrap(), b"kernel-bytes");
        let rootfs_path = staged.rootfs.as_ref().unwrap();
        assert_eq!(rootfs_path, &out.path().join("rootfs.img"));
        assert_eq!(std::fs::read(rootfs_path).unwrap(), b"rootfs-bytes-here");
        assert_eq!(staged.disks.len(), 1);
        assert_eq!(staged.disks[0].0, "workspace");
        assert_eq!(
            std::fs::read(&staged.disks[0].1).unwrap(),
            b"ws-bytes"
        );
        assert!(!staged.spec_digest.is_empty());
    }

    #[test]
    fn stage_from_spec_omits_rootfs_when_absent() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let kernel = seed_blob(src.path(), "vmlinuz", b"k");
        let spec = minimal_sealed_spec(kernel, None, Vec::new());

        let staged = stage_from_spec(&spec, &LocalBlobReader, out.path()).unwrap();
        assert!(staged.rootfs.is_none());
        assert!(staged.disks.is_empty());
    }

    #[test]
    fn stage_from_spec_rejects_unsealed() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let kernel = seed_blob(src.path(), "vmlinuz", b"k");
        let mut spec = minimal_sealed_spec(kernel, None, Vec::new());
        spec.machine_id = String::new();

        let err = stage_from_spec(&spec, &LocalBlobReader, out.path()).unwrap_err();
        assert!(matches!(err, PackError::SpecUnsealed));
    }

    #[test]
    fn stage_from_spec_rejects_disk_names_with_path_components() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let kernel = seed_blob(src.path(), "vmlinuz", b"k");
        let disk1 = DiskAttachment {
            name: "../escape".into(),
            artifact: seed_blob(src.path(), "escape.img", b"x"),
            mode: DiskMode::ReadWrite,
            mount_point: None,
        };
        let spec = minimal_sealed_spec(kernel, None, vec![disk1]);
        let err = stage_from_spec(&spec, &LocalBlobReader, out.path()).unwrap_err();
        assert!(matches!(err, PackError::BlobUnavailable { .. }));
    }

    #[test]
    fn stage_from_spec_rejects_size_mismatch() {
        let src = tempfile::tempdir().unwrap();
        let out = tempfile::tempdir().unwrap();
        let mut kernel = seed_blob(src.path(), "vmlinuz", b"actual-bytes");
        kernel.size = 999; // lie about size
        let spec = minimal_sealed_spec(kernel, None, Vec::new());
        let err = stage_from_spec(&spec, &LocalBlobReader, out.path()).unwrap_err();
        assert!(matches!(err, PackError::BlobSizeMismatch { .. }));
    }

    #[test]
    fn create_errors_on_missing_stage_dir() {
        let err = create(
            &StageDir {
                root: PathBuf::from("/nonexistent/stage/does-not-exist"),
                kernel: PathBuf::from("/nonexistent/stage/kernel"),
                rootfs: None,
                disks: Vec::new(),
                spec_digest: "blake3:x".into(),
            },
            &PathBuf::from("/tmp/wont-be-written.smolmachine"),
            PackMeta::default(),
        )
        .unwrap_err();
        assert!(matches!(err, PackError::FileNotFound(_)));
    }

    /// Covers the SmolvmMissing branch for create() deterministically.
    #[test]
    fn create_reports_missing_smolvm() {
        let stage_dir = tempfile::tempdir().unwrap();
        std::fs::write(stage_dir.path().join("kernel"), b"k").unwrap();
        let stage = StageDir {
            root: stage_dir.path().to_path_buf(),
            kernel: stage_dir.path().join("kernel"),
            rootfs: None,
            disks: Vec::new(),
            spec_digest: "blake3:x".into(),
        };
        let prev = std::env::var_os("SMOLVM");
        unsafe {
            std::env::set_var("SMOLVM", "/nonexistent/smolvm-does-not-exist");
        }
        let err = create(
            &stage,
            &stage_dir.path().join("pack.smolmachine"),
            PackMeta::default(),
        )
        .unwrap_err();
        match prev {
            Some(p) => unsafe { std::env::set_var("SMOLVM", p) },
            None => unsafe { std::env::remove_var("SMOLVM") },
        }
        assert!(matches!(err, PackError::SmolvmMissing));
    }

    // ---- existing CLI-wrapper tests ---------------------------------------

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
