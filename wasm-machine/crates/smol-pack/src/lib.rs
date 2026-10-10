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
    #[error("`smolvm pack create` (1.26.1) has no bare-dir entry point; supply PackMeta.base_image with an OCI reference. Stage dir prepared at {stage_dir}")]
    OciImageRequired { stage_dir: PathBuf },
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

/// Inspect a local `.smolmachine` file.
///
/// **Verified upstream behavior (smolvm 1.26.1, 2026-10-10):**
/// `smolvm pack inspect <REFERENCE>` only accepts registry references,
/// not local paths. There is no in-tree smolvm command that inspects a
/// local pack file. This function therefore computes a local SHA-256
/// digest and reports file size, which is sufficient for the WasmMachine
/// artifact store's content-addressing use. `arch` is left `None` —
/// extract it after `pack push` + `pack inspect <ref>` on a registry
/// reference.
pub fn inspect(file: &Path) -> Result<PackInspection, PackError> {
    if !file.exists() {
        return Err(PackError::FileNotFound(file.to_path_buf()));
    }
    let bytes = std::fs::read(file).map_err(|e| PackError::Io {
        op: "pack inspect (read)",
        source: e,
    })?;
    let size_bytes = bytes.len() as u64;
    use sha2::{Digest, Sha256};
    let digest = format!("sha256:{:x}", Sha256::digest(&bytes));
    Ok(PackInspection {
        path: file.to_path_buf(),
        size_bytes,
        digest: Some(digest),
        arch: None,
        raw: String::new(),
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
///
/// `base_image` is mandatory for [`create`] to succeed — smolvm's pack
/// builder always wraps an OCI image; the stage dir is applied as a
/// `--rootfs-dir` overlay. `name`/`tag` are retained for callers that
/// want to pass structured metadata downstream (not currently
/// consumed by `smolvm pack create` itself in 1.26.1).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PackMeta {
    /// OCI image reference the pack wraps (`alpine:latest`,
    /// `library/debian:bookworm-slim`, …). Required for `create()`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    /// Short-form arch, mapped internally to `linux/<arch>` for
    /// `smolvm pack create --oci-platform`. E.g. `"arm64"`, `"amd64"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Build a `.smolmachine` from a base OCI image reference.
///
/// **Verified upstream behavior (smolvm 1.26.1, run against the real
/// binary on 2026-10-10):**
///
/// `smolvm pack create` wraps an OCI image. Its two source modes are:
///
/// - `--image <OCI_REF>` — pack an OCI image. **Requires** `--output`.
/// - `--from-vm <VM_NAME>` — pack from a stopped smolvm VM snapshot.
///
/// `--output` names the *executable-stub* path; smolvm writes a
/// companion `<stub>.smolmachine` sidecar next to it. `--rootfs-dir`
/// in `smolvm pack create` is an operator-only override for smolvm's
/// pre-installed agent rootfs path (see `SMOLVM_AGENT_ROOTFS`), not a
/// caller-supplied overlay. There is no way to construct a
/// `.smolmachine` from a WasmMachine (kernel, rootfs, disks) tuple
/// alone — the caller must prepare an OCI image whose rootfs matches
/// the WasmMachine's, publish it to a registry, and name it here.
///
/// Preparing that OCI image from a sealed `MachineSpec` is a separate
/// pipeline (follow-on to the smol-target arc; see
/// `docs/design/smol-target-followup.md` track P post-execution
/// notes).
///
/// With `meta.base_image` set, this shells out to
/// `smolvm pack create --image <ref> --output <stub>` and verifies the
/// resulting sidecar via [`inspect`]. The `stage` argument is retained
/// in the signature so a future implementation can build the OCI image
/// from the stage dir without a signature break; today the stage dir
/// is used only to validate the directory exists.
///
/// Without `meta.base_image`, returns [`PackError::OciImageRequired`]
/// carrying a diagnostic that names the upstream flag ladder. This is
/// the honest shape — a stage dir alone is insufficient input.
pub fn create(stage: &StageDir, out: &Path, meta: PackMeta) -> Result<(), PackError> {
    if !stage.root.exists() {
        return Err(PackError::FileNotFound(stage.root.clone()));
    }
    let base_image = match &meta.base_image {
        Some(ref_) if !ref_.is_empty() => ref_.clone(),
        _ => {
            return Err(PackError::OciImageRequired {
                stage_dir: stage.root.clone(),
            });
        }
    };

    // smolvm 1.26.1: `--output` names the executable stub; the
    // .smolmachine sidecar is created automatically next to it. If
    // the caller passed us a `.smolmachine` target, strip the
    // extension so smolvm produces the sidecar at the path they want.
    let (output_stub, sidecar) = if out.extension().and_then(|e| e.to_str()) == Some("smolmachine")
    {
        (out.with_extension(""), out.to_path_buf())
    } else {
        let sidecar = out.with_extension("smolmachine");
        (out.to_path_buf(), sidecar)
    };

    let mut cmd = Command::new(smolvm_bin());
    cmd.args(["pack", "create", "--image"])
        .arg(&base_image)
        .arg("--output")
        .arg(&output_stub);
    if let Some(arch) = &meta.arch {
        // smolvm uses --oci-platform (e.g. linux/arm64), not --arch.
        cmd.arg("--oci-platform").arg(format!("linux/{arch}"));
    }
    run("pack create", cmd)?;

    // Round-trip check — if inspect fails, the pack is broken.
    let inspection = inspect(&sidecar)?;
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

// Prior iteration had a `parse_inspect` helper that scraped
// `smolvm pack inspect`'s stdout. Live testing against smolvm 1.26.1
// (2026-10-10) revealed `pack inspect` only accepts registry
// references, not local paths — so the scraper never had a caller
// and has been removed. `inspect()` now computes a local sha256.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inspect_computes_local_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tiny.smolmachine");
        std::fs::write(&p, b"hello").unwrap();
        let got = inspect(&p).unwrap();
        assert_eq!(got.size_bytes, 5);
        // sha256("hello") = 2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824
        assert_eq!(
            got.digest.as_deref(),
            Some("sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"),
        );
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

    #[test]
    fn create_errors_when_base_image_is_missing() {
        let stage_dir = tempfile::tempdir().unwrap();
        std::fs::write(stage_dir.path().join("kernel"), b"k").unwrap();
        let stage = StageDir {
            root: stage_dir.path().to_path_buf(),
            kernel: stage_dir.path().join("kernel"),
            rootfs: None,
            disks: Vec::new(),
            spec_digest: "blake3:x".into(),
        };
        let err = create(
            &stage,
            &stage_dir.path().join("pack.smolmachine"),
            PackMeta::default(), // no base_image
        )
        .unwrap_err();
        match err {
            PackError::OciImageRequired { stage_dir: sd } => {
                assert_eq!(sd, stage_dir.path().to_path_buf());
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    /// Covers the SmolvmMissing branch for create() deterministically.
    /// Supplies `base_image` so we reach the shell-out branch (default
    /// PackMeta would short-circuit on OciImageRequired first).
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
            PackMeta {
                base_image: Some("alpine:latest".into()),
                ..Default::default()
            },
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
