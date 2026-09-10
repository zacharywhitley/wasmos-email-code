//! `FsRootBackend` — resolve names to files under a root directory.
//!
//! Path-traversal defence: `lookup(name)` rejects any segment that
//! is `.`, `..`, or absolute BEFORE opening the file. There is no
//! `Path::canonicalize` in the hot path — the check is per-segment so
//! it works on missing files (which is the not-found case we want
//! to surface, not a "canonicalize failed" case).

use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::error::to_artifact_error;
use crate::{ArtifactError, ArtifactManifest, HostArtifactServiceBackend};

/// Filesystem-rooted artifact backend. `lookup(name)` opens
/// `<root>/<name>` after validating `name` contains no traversal.
///
/// Content-type / role hints are always `None` — the plain-file
/// backend has no side-channel for those. `digest` in the manifest
/// is `""` (not computed). `size` is the file length at `lookup()`
/// time.
pub struct FsRootBackend {
    root: PathBuf,
}

impl FsRootBackend {
    /// Construct rooted at `root`. `root` must exist and be a
    /// directory at the time embedders call the backend; the
    /// constructor does not stat.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Reject absolute paths, empty names, `.` / `..` segments.
    /// Returned `PathBuf` is `<root>/<name>` joined, safe to open.
    fn safe_join(&self, name: &str) -> Result<PathBuf, ArtifactError> {
        if name.is_empty() {
            return Err(ArtifactError::NotFound);
        }
        let candidate = Path::new(name);
        if candidate.is_absolute() {
            return Err(ArtifactError::Internal(format!(
                "artifact name must be relative, got absolute: {name}"
            )));
        }
        for comp in candidate.components() {
            match comp {
                Component::Normal(_) => {}
                _ => {
                    return Err(ArtifactError::Internal(format!(
                        "artifact name must contain only normal path segments, got: {name}"
                    )));
                }
            }
        }
        Ok(self.root.join(candidate))
    }
}

impl HostArtifactServiceBackend for FsRootBackend {
    fn lookup(&self, name: &str, _hint: &str) -> Result<ArtifactManifest, ArtifactError> {
        let path = self.safe_join(name)?;
        let meta = fs::metadata(&path).map_err(to_artifact_error)?;
        if !meta.is_file() {
            return Err(ArtifactError::NotFound);
        }
        Ok(ArtifactManifest {
            name: name.to_string(),
            digest: String::new(),
            size: meta.len(),
            content_type: None,
            role: None,
            source: None,
        })
    }

    fn read(&self, name: &str, _hint: &str) -> Result<Vec<u8>, ArtifactError> {
        let path = self.safe_join(name)?;
        fs::read(&path).map_err(to_artifact_error)
    }

    fn list_artifacts(&self) -> Vec<ArtifactManifest> {
        let entries = match fs::read_dir(&self.root) {
            Ok(e) => e,
            Err(_) => return Vec::new(),
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = match entry.file_name().into_string() {
                Ok(n) => n,
                Err(_) => continue,
            };
            let meta = match entry.metadata() {
                Ok(m) => m,
                Err(_) => continue,
            };
            if !meta.is_file() {
                continue;
            }
            out.push(ArtifactManifest {
                name,
                digest: String::new(),
                size: meta.len(),
                content_type: None,
                role: None,
                source: None,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traversal_rejected() {
        let backend = FsRootBackend::new(std::env::temp_dir());
        assert!(matches!(
            backend.lookup("../etc/passwd", ""),
            Err(ArtifactError::Internal(_))
        ));
        assert!(matches!(
            backend.lookup("/etc/passwd", ""),
            Err(ArtifactError::Internal(_))
        ));
        assert!(matches!(
            backend.lookup("./foo", ""),
            Err(ArtifactError::Internal(_))
        ));
        assert!(matches!(
            backend.lookup("", ""),
            Err(ArtifactError::NotFound)
        ));
    }

    #[test]
    fn lookup_and_read_roundtrip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let payload = b"hello wasmos\n";
        std::fs::write(dir.path().join("greeting.txt"), payload).expect("write");
        let backend = FsRootBackend::new(dir.path().to_path_buf());
        let manifest = backend.lookup("greeting.txt", "").expect("lookup");
        assert_eq!(manifest.name, "greeting.txt");
        assert_eq!(manifest.size, payload.len() as u64);
        assert_eq!(manifest.digest, "");
        let bytes = backend.read("greeting.txt", "").expect("read");
        assert_eq!(bytes, payload);
    }

    #[test]
    fn missing_is_not_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        let backend = FsRootBackend::new(dir.path().to_path_buf());
        assert!(matches!(
            backend.lookup("nope.bin", ""),
            Err(ArtifactError::NotFound)
        ));
    }

    #[test]
    fn list_returns_files_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.bin"), b"a").expect("write a");
        std::fs::write(dir.path().join("b.bin"), b"bb").expect("write b");
        std::fs::create_dir(dir.path().join("subdir")).expect("mkdir");
        let backend = FsRootBackend::new(dir.path().to_path_buf());
        let mut names: Vec<String> = backend
            .list_artifacts()
            .into_iter()
            .map(|m| m.name)
            .collect();
        names.sort();
        assert_eq!(names, vec!["a.bin".to_string(), "b.bin".to_string()]);
    }
}
