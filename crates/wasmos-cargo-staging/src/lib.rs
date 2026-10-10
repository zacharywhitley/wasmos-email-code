//! Per-job workspace layout + staging for the Cargo capability.
//!
//! Implements design doc §7:
//!
//! ```text
//! /var/lib/wasmmachine/jobs/<job-id>/
//!   source/
//!   home/
//!   target/
//!   tmp/
//!   cargo-home/
//!   artifacts/
//!   metadata/
//! ```
//!
//! All directories are created with restrictive permissions (0o700)
//! and host-canonicalized before any sandbox-mount construction
//! happens upstream. The host-visible absolute paths this crate
//! returns are the only ones consumers should mount; the
//! sandbox-visible guest paths come from
//! [`wasmos_exec_workspace::Namespace::guest_path`].

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub mod request;

#[derive(Debug, thiserror::Error)]
pub enum StagingError {
    #[error("job id {0:?} is not a bare slug (reject on `/`, `..`, empty)")]
    InvalidJobId(String),
    #[error("io error during staging {op}: {source}")]
    Io {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("source {path} does not exist")]
    SourceMissing { path: PathBuf },
    #[error("source {path} is not a directory")]
    SourceNotDir { path: PathBuf },
    #[error("symlink inside source dir points outside the workspace: {link}")]
    EscapingSymlink { link: PathBuf },
}

/// Per-job absolute paths on the host. Each field is a canonicalised
/// directory the host owns; sandbox providers mount them to the guest
/// paths named in [`wasmos_exec_workspace::Namespace::guest_path`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobLayout {
    pub job_root: PathBuf,
    pub source: PathBuf,
    pub home: PathBuf,
    pub target: PathBuf,
    pub tmp: PathBuf,
    pub cargo_home: PathBuf,
    pub artifacts: PathBuf,
    pub metadata: PathBuf,
}

impl JobLayout {
    /// Create the full per-job directory tree under `base` for the
    /// given `job_id`. Idempotent — re-running on an existing layout
    /// does not fail. Rejects `job_id` with path separators / `..` /
    /// empty.
    ///
    /// Permissions are set to `0o700` on Unix so cross-tenant
    /// snooping is prevented at the OS level even when the host
    /// filesystem is shared.
    pub fn create(base: &Path, job_id: &str) -> Result<Self, StagingError> {
        if job_id.is_empty() || job_id.contains('/') || job_id.contains("..") {
            return Err(StagingError::InvalidJobId(job_id.to_string()));
        }
        let job_root = base.join(job_id);
        fs::create_dir_all(&job_root).map_err(|e| StagingError::Io {
            op: "mkdir job_root",
            source: e,
        })?;
        set_restrictive_perms(&job_root)?;
        let layout = JobLayout {
            source: job_root.join("source"),
            home: job_root.join("home"),
            target: job_root.join("target"),
            tmp: job_root.join("tmp"),
            cargo_home: job_root.join("cargo-home"),
            artifacts: job_root.join("artifacts"),
            metadata: job_root.join("metadata"),
            job_root,
        };
        for p in [
            &layout.source,
            &layout.home,
            &layout.target,
            &layout.tmp,
            &layout.cargo_home,
            &layout.artifacts,
            &layout.metadata,
        ] {
            fs::create_dir_all(p).map_err(|e| StagingError::Io {
                op: "mkdir subdir",
                source: e,
            })?;
            set_restrictive_perms(p)?;
        }
        Ok(layout)
    }

    /// Delete the entire job tree. Idempotent.
    pub fn destroy(&self) -> Result<(), StagingError> {
        if self.job_root.exists() {
            fs::remove_dir_all(&self.job_root).map_err(|e| StagingError::Io {
                op: "rm -rf job_root",
                source: e,
            })?;
        }
        Ok(())
    }
}

#[cfg(unix)]
fn set_restrictive_perms(p: &Path) -> Result<(), StagingError> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(p)
        .map_err(|e| StagingError::Io {
            op: "stat for chmod",
            source: e,
        })?
        .permissions();
    perms.set_mode(0o700);
    fs::set_permissions(p, perms).map_err(|e| StagingError::Io {
        op: "chmod 0700",
        source: e,
    })?;
    Ok(())
}

#[cfg(not(unix))]
fn set_restrictive_perms(_p: &Path) -> Result<(), StagingError> {
    Ok(())
}

/// Copy a source directory into the job's `source/` dir with the
/// §7 unsafe-entry rejection policy:
///
/// 1. Reject symbolic links whose target escapes the source root.
///    (TOCTOU-safe: we read `symlink_metadata` + the link target
///    *before* following, then compare the canonicalised target
///    against the canonicalised source root.)
/// 2. Preserve regular files and directories verbatim.
/// 3. Compute + return a sha256 content digest over the copied
///    directory structure for provenance.
pub fn stage_source(src: &Path, layout: &JobLayout) -> Result<String, StagingError> {
    if !src.exists() {
        return Err(StagingError::SourceMissing {
            path: src.to_path_buf(),
        });
    }
    if !src.is_dir() {
        return Err(StagingError::SourceNotDir {
            path: src.to_path_buf(),
        });
    }
    let src_canon = fs::canonicalize(src).map_err(|e| StagingError::Io {
        op: "canonicalize src",
        source: e,
    })?;

    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    copy_tree(&src_canon, &layout.source, &src_canon, &mut hasher)?;
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

fn copy_tree(
    cur: &Path,
    dst_cur: &Path,
    src_root: &Path,
    hasher: &mut sha2::Sha256,
) -> Result<(), StagingError> {
    use sha2::Digest;
    fs::create_dir_all(dst_cur).map_err(|e| StagingError::Io {
        op: "mkdir dst dir",
        source: e,
    })?;
    let entries = fs::read_dir(cur).map_err(|e| StagingError::Io {
        op: "read_dir",
        source: e,
    })?;
    let mut sorted: Vec<_> = entries.filter_map(Result::ok).collect();
    sorted.sort_by_key(|e| e.file_name());
    for entry in sorted {
        let name = entry.file_name();
        let path = entry.path();
        let dst = dst_cur.join(&name);
        let meta = fs::symlink_metadata(&path).map_err(|e| StagingError::Io {
            op: "symlink_metadata",
            source: e,
        })?;
        if meta.file_type().is_symlink() {
            // §7 unsafe-entry rejection: canonicalise target and
            // make sure it stays under src_root.
            let link_target = fs::read_link(&path).map_err(|e| StagingError::Io {
                op: "read_link",
                source: e,
            })?;
            let resolved = if link_target.is_absolute() {
                link_target.clone()
            } else {
                cur.join(&link_target)
            };
            let canon = fs::canonicalize(&resolved).unwrap_or(resolved.clone());
            if !canon.starts_with(src_root) {
                return Err(StagingError::EscapingSymlink { link: path });
            }
            // Contained — materialise as a regular copy to avoid
            // symlink-based ToCToU inside the sandbox.
            let bytes = fs::read(&canon).map_err(|e| StagingError::Io {
                op: "read symlink target",
                source: e,
            })?;
            hasher.update(name.as_encoded_bytes());
            hasher.update(&bytes);
            fs::write(&dst, &bytes).map_err(|e| StagingError::Io {
                op: "write materialised symlink",
                source: e,
            })?;
        } else if meta.is_dir() {
            hasher.update(b"D:");
            hasher.update(name.as_encoded_bytes());
            copy_tree(&path, &dst, src_root, hasher)?;
        } else {
            let bytes = fs::read(&path).map_err(|e| StagingError::Io {
                op: "read file",
                source: e,
            })?;
            hasher.update(b"F:");
            hasher.update(name.as_encoded_bytes());
            hasher.update(&bytes);
            fs::write(&dst, &bytes).map_err(|e| StagingError::Io {
                op: "write file",
                source: e,
            })?;
        }
    }
    Ok(())
}

/// Materialise the build-request JSON inside the job's `metadata/`
/// dir so the fixed command wrapper (`wasmos-cargo-wrapper`) can read
/// it from a known path without the agent's argv ever reaching the
/// shell. The wrapper reads this file at `<metadata>/build-request.json`.
pub fn write_build_request(
    layout: &JobLayout,
    req: &request::BuildRequest,
) -> Result<PathBuf, StagingError> {
    let dst = layout.metadata.join("build-request.json");
    let json = serde_json::to_vec_pretty(req).map_err(|e| StagingError::Io {
        op: "serialize build-request",
        source: std::io::Error::new(std::io::ErrorKind::InvalidData, e),
    })?;
    let mut f = fs::File::create(&dst).map_err(|e| StagingError::Io {
        op: "create build-request.json",
        source: e,
    })?;
    f.write_all(&json).map_err(|e| StagingError::Io {
        op: "write build-request.json",
        source: e,
    })?;
    Ok(dst)
}

/// Export selected build artifacts from `<target>/` into the
/// host-controlled `<artifacts>/` dir. Patterns are relative-path
/// *suffixes* that each candidate must match; a candidate is
/// included iff `target.join(pattern)` exists as a regular file.
/// No globbing — the design brief's §7 mount policy keeps
/// `artifacts/` host-owned; patterns are an allowlist.
///
/// Returns `(copied_count, exported_digests)` where each digest is a
/// sha256 of the artifact file bytes.
pub fn export_artifacts(
    layout: &JobLayout,
    patterns: &[&str],
) -> Result<(usize, Vec<(String, String)>), StagingError> {
    use sha2::{Digest, Sha256};
    let mut digests = Vec::new();
    let mut n = 0usize;
    for pat in patterns {
        if pat.is_empty() || pat.starts_with('/') || pat.contains("..") {
            return Err(StagingError::InvalidJobId((*pat).to_string()));
        }
        let candidate = layout.target.join(pat);
        if !candidate.is_file() {
            continue;
        }
        let bytes = fs::read(&candidate).map_err(|e| StagingError::Io {
            op: "read artifact",
            source: e,
        })?;
        let digest = format!("sha256:{:x}", Sha256::digest(&bytes));
        let dst = layout.artifacts.join(pat);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| StagingError::Io {
                op: "mkdir artifact parent",
                source: e,
            })?;
        }
        fs::write(&dst, &bytes).map_err(|e| StagingError::Io {
            op: "write artifact",
            source: e,
        })?;
        digests.push(((*pat).to_string(), digest));
        n += 1;
    }
    Ok((n, digests))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_lays_out_subdirs() {
        let base = tempfile::tempdir().unwrap();
        let layout = JobLayout::create(base.path(), "job-abc").unwrap();
        for p in [
            &layout.source,
            &layout.home,
            &layout.target,
            &layout.tmp,
            &layout.cargo_home,
            &layout.artifacts,
            &layout.metadata,
        ] {
            assert!(p.is_dir(), "missing: {p:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn create_sets_restrictive_perms() {
        use std::os::unix::fs::PermissionsExt;
        let base = tempfile::tempdir().unwrap();
        let layout = JobLayout::create(base.path(), "job-perms").unwrap();
        let mode = fs::metadata(&layout.source).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "got mode {mode:o}");
    }

    #[test]
    fn create_rejects_bad_job_ids() {
        let base = tempfile::tempdir().unwrap();
        for bad in ["", "foo/bar", "..", "../escape"] {
            let err = JobLayout::create(base.path(), bad).unwrap_err();
            assert!(matches!(err, StagingError::InvalidJobId(_)), "{bad}");
        }
    }

    #[test]
    fn create_is_idempotent() {
        let base = tempfile::tempdir().unwrap();
        let _one = JobLayout::create(base.path(), "idemp").unwrap();
        let _two = JobLayout::create(base.path(), "idemp").unwrap();
    }

    #[test]
    fn destroy_removes_tree() {
        let base = tempfile::tempdir().unwrap();
        let layout = JobLayout::create(base.path(), "gone").unwrap();
        layout.destroy().unwrap();
        assert!(!layout.job_root.exists());
    }

    #[test]
    fn stage_source_copies_files_and_returns_digest() {
        let base = tempfile::tempdir().unwrap();
        let layout = JobLayout::create(base.path(), "stage1").unwrap();
        let src = tempfile::tempdir().unwrap();
        fs::write(src.path().join("Cargo.toml"), b"[package]\n").unwrap();
        fs::create_dir(src.path().join("sub")).unwrap();
        fs::write(src.path().join("sub/main.rs"), b"fn main() {}\n").unwrap();

        let d1 = stage_source(src.path(), &layout).unwrap();
        assert!(d1.starts_with("sha256:"));
        assert!(layout.source.join("Cargo.toml").is_file());
        assert!(layout.source.join("sub/main.rs").is_file());

        // Idempotent + deterministic digest for identical trees.
        let base2 = tempfile::tempdir().unwrap();
        let layout2 = JobLayout::create(base2.path(), "stage2").unwrap();
        let d2 = stage_source(src.path(), &layout2).unwrap();
        assert_eq!(d1, d2);
    }

    #[test]
    fn stage_source_rejects_escaping_symlink() {
        #[cfg(unix)]
        {
            let base = tempfile::tempdir().unwrap();
            let layout = JobLayout::create(base.path(), "esc").unwrap();
            let src = tempfile::tempdir().unwrap();
            // Target outside src.
            let outside = tempfile::NamedTempFile::new().unwrap();
            std::os::unix::fs::symlink(outside.path(), src.path().join("evil")).unwrap();
            let err = stage_source(src.path(), &layout).unwrap_err();
            assert!(matches!(err, StagingError::EscapingSymlink { .. }));
        }
    }

    #[test]
    fn stage_source_errors_on_missing() {
        let base = tempfile::tempdir().unwrap();
        let layout = JobLayout::create(base.path(), "nope").unwrap();
        let err = stage_source(Path::new("/nonexistent/path/really"), &layout).unwrap_err();
        assert!(matches!(err, StagingError::SourceMissing { .. }));
    }

    #[test]
    fn export_artifacts_copies_matching_patterns_and_digests_them() {
        let base = tempfile::tempdir().unwrap();
        let layout = JobLayout::create(base.path(), "exp").unwrap();
        // Place two "built" artifacts under target/.
        fs::create_dir_all(layout.target.join("release")).unwrap();
        fs::write(layout.target.join("release/my-bin"), b"ELF-bytes").unwrap();
        fs::write(layout.target.join("release/my-bin.d"), b"deps").unwrap();
        // Not in the allowlist; must not be exported.
        fs::write(layout.target.join("release/leaked.bin"), b"nope").unwrap();

        let (n, digests) =
            export_artifacts(&layout, &["release/my-bin", "release/my-bin.d"]).unwrap();
        assert_eq!(n, 2);
        assert_eq!(digests.len(), 2);
        assert!(layout.artifacts.join("release/my-bin").is_file());
        assert!(layout.artifacts.join("release/my-bin.d").is_file());
        assert!(!layout.artifacts.join("release/leaked.bin").exists());
        assert!(digests[0].1.starts_with("sha256:"));
    }

    #[test]
    fn export_artifacts_rejects_path_escape_patterns() {
        let base = tempfile::tempdir().unwrap();
        let layout = JobLayout::create(base.path(), "esc").unwrap();
        for bad in ["/abs/path", "../escape", ""] {
            let err = export_artifacts(&layout, &[bad]).unwrap_err();
            assert!(matches!(err, StagingError::InvalidJobId(_)), "{bad}");
        }
    }

    #[test]
    fn export_artifacts_skips_missing_without_error() {
        let base = tempfile::tempdir().unwrap();
        let layout = JobLayout::create(base.path(), "miss").unwrap();
        let (n, _) = export_artifacts(&layout, &["debug/absent-bin"]).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn write_build_request_lands_in_metadata() {
        let base = tempfile::tempdir().unwrap();
        let layout = JobLayout::create(base.path(), "req").unwrap();
        let req = request::BuildRequest {
            operation: request::Operation::Build,
            release: false,
            target: None,
            features: vec!["foo".into()],
            source_digest: "sha256:deadbeef".into(),
            toolchain: "stable".into(),
        };
        let p = write_build_request(&layout, &req).unwrap();
        assert_eq!(p, layout.metadata.join("build-request.json"));
        let text = fs::read_to_string(&p).unwrap();
        assert!(text.contains("\"operation\": \"build\""), "got: {text}");
        assert!(text.contains("\"features\": ["), "got: {text}");
    }
}
