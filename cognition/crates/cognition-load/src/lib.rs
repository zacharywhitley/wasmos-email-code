//! One-call CMP → wasmtime-ready bundle.
//!
//! Every composed-host / demo / runner today re-implements
//! ~40 lines of the same boilerplate: open a `.cognition`
//! archive, parse `cognition.toml`, extract
//! `composed/pipeline.wasm` to a temp file, resolve
//! xet-scheme artifacts against a local Xet store, and
//! materialize them into a preopen directory the composed
//! wasm expects.
//!
//! This crate exposes that flow as one call —
//! [`load_cmp`] — returning a [`LoadedCmp`] handle with
//! every path a wasmtime embedder needs.
//!
//! Consumers: `piper-cognition-demo`, `PiperSpeechRunner`,
//! and future `TranscribeRunner` / `EmbedRunner` /
//! `TextGenerationRunner`. The temp working directory is
//! held on the returned handle; dropping it cleans up.
//!
//! # Preopen layout
//!
//! `LoadedCmp::preopen_root` is the parent directory the
//! composed wasm's WASI code preopens. By convention (the
//! shape `piper-tts-composed-host` established):
//!
//! ```text
//! preopen_root/
//!   piper-voice/
//!     config.json
//!     model.onnx
//! ```
//!
//! The subdirectory name comes from
//! [`LoadOptions::preopen_subdir`], defaulting to
//! `"piper-voice"` for backward compat with the shipped
//! piper demo. Callers with different conventions pass
//! their own (e.g. `"whisper-ort"` for whisper CMPs).
//!
//! Artifact-to-filename mapping comes from
//! [`LoadOptions::filename_map`], a callback given the
//! artifact + returning the filename to write it under. The
//! default map handles the most common media-types
//! (config.json / model.onnx); a caller with a different
//! layout provides a custom mapper.

use std::io::Read;
use std::path::PathBuf;

use cognition_manifest::{ArtifactLocation, CmpArtifact, CmpManifest};
use cognitionc::{ArtifactResolver, LocalStoreArtifactResolver};
use tempfile::TempDir;
use thiserror::Error;

/// Result of a successful [`load_cmp`] call. Holds the
/// extracted wasm path + preopen root; drops the underlying
/// TempDir when dropped, so callers must keep the handle
/// alive for the duration of the wasm's lifecycle.
#[derive(Debug)]
pub struct LoadedCmp {
    /// Path to composed/pipeline.wasm on disk (temp file).
    pub composed_wasm: PathBuf,

    /// Parent dir the composed wasm's WASI preopens. Holds a
    /// subdirectory named `LoadOptions::preopen_subdir`
    /// containing the resolved artifact files.
    pub preopen_root: PathBuf,

    /// Parsed manifest — the caller may want to inspect
    /// capabilities / [package] / etc. without re-opening
    /// the archive.
    pub manifest: CmpManifest,

    /// Per-artifact resolution record.
    pub artifacts: Vec<LoadedArtifact>,

    /// TempDir handle — dropped when this LoadedCmp drops.
    /// Composed_wasm and preopen_root are inside it.
    _work_dir: TempDir,
}

/// One artifact's load record. Documents where the bytes
/// came from + what filename they were written under.
#[derive(Debug, Clone)]
pub struct LoadedArtifact {
    pub name: String,
    pub scheme: ArtifactScheme,
    pub bytes_len: u64,
    /// Filename inside preopen_root/<subdir>/ under which
    /// the bytes were written.
    pub filename: String,
}

/// Which location scheme the artifact used in the manifest.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum ArtifactScheme {
    Path,
    Xet,
}

/// Errors surfaced by [`load_cmp`].
#[derive(Debug, Error)]
pub enum LoadError {
    #[error("reading {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("archive {path:?}: not a valid zip: {source}")]
    ZipRead {
        path: PathBuf,
        #[source]
        source: zip::result::ZipError,
    },

    #[error("archive missing {entry:?} — {reason}")]
    MissingEntry { entry: String, reason: &'static str },

    #[error("parsing archived cognition.toml: {0}")]
    ManifestParse(#[from] toml::de::Error),

    #[error("manifest failed structural validation: {0}")]
    ManifestInvalid(#[from] cognition_manifest::CmpValidationError),

    #[error(
        "opening --xet-store {path:?}: {source}"
    )]
    XetStoreOpen {
        path: PathBuf,
        #[source]
        source: cognition_store::StoreError,
    },

    #[error(
        "resolving xet artifact {name:?} digest {digest}: {reason}"
    )]
    XetResolve {
        name: String,
        digest: cognition_model::Digest,
        reason: String,
    },

    #[error(
        "no filename mapping for artifact {name:?} with media-type {media_type:?} — \
         supply LoadOptions::filename_map"
    )]
    NoFilenameMapping { name: String, media_type: String },
}

/// Options for [`load_cmp`]. Every field has a sensible
/// default; callers only override what their component's
/// preopen convention needs.
pub struct LoadOptions<'a> {
    /// Local Xet store to resolve xet-scheme artifacts
    /// against. Required if the manifest has any xet-scheme
    /// artifacts; a manifest with only path-scheme artifacts
    /// can pass `None`.
    pub xet_store: Option<&'a std::path::Path>,

    /// Subdirectory name under preopen_root. Composed wasms
    /// preopen `<preopen_root>/<subdir>` at their WASI
    /// path (e.g. `/models/piper-voice`). Defaults to
    /// `"piper-voice"` for backward-compat with the shipped
    /// piper demo.
    pub preopen_subdir: &'a str,

    /// Callback deciding what filename an artifact gets
    /// under the preopen. Default handles config.json +
    /// model.onnx; override for other conventions.
    pub filename_map: fn(&CmpArtifact) -> Option<&'static str>,
}

impl Default for LoadOptions<'_> {
    fn default() -> Self {
        Self {
            xet_store: None,
            preopen_subdir: "piper-voice",
            filename_map: default_filename_map,
        }
    }
}

/// Default filename mapping — recognizes the two file types
/// the shipped piper CMP uses.
pub fn default_filename_map(artifact: &CmpArtifact) -> Option<&'static str> {
    match artifact.media_type.as_str() {
        "application/json" => Some("config.json"),
        "application/vnd.onnx" => Some("model.onnx"),
        _ => None,
    }
}

/// Open a `.cognition` archive + materialize everything a
/// wasmtime embedder needs. Returns a [`LoadedCmp`] whose
/// TempDir lifetime spans the caller's use — drop the
/// handle to clean up.
pub fn load_cmp(
    archive: &std::path::Path,
    options: &LoadOptions<'_>,
) -> Result<LoadedCmp, LoadError> {
    let bytes = std::fs::read(archive).map_err(|e| LoadError::Io {
        path: archive.to_path_buf(),
        source: e,
    })?;
    let cursor = std::io::Cursor::new(&bytes);
    let mut zip = zip::ZipArchive::new(cursor).map_err(|e| LoadError::ZipRead {
        path: archive.to_path_buf(),
        source: e,
    })?;

    // 1. Manifest.
    let manifest: CmpManifest = {
        let mut f = zip.by_name("cognition.toml").map_err(|_| {
            LoadError::MissingEntry {
                entry: "cognition.toml".into(),
                reason: "archive is not a valid CMP",
            }
        })?;
        let mut s = String::new();
        f.read_to_string(&mut s).map_err(|e| LoadError::Io {
            path: archive.to_path_buf(),
            source: e,
        })?;
        toml::from_str(&s)?
    };
    manifest.validate()?;

    // 2. Temp work dir + composed wasm extraction.
    let work_dir = TempDir::new().map_err(|e| LoadError::Io {
        path: archive.to_path_buf(),
        source: e,
    })?;
    let composed_wasm = work_dir.path().join("composed.wasm");
    {
        let mut f = zip.by_name("composed/pipeline.wasm").map_err(|_| {
            LoadError::MissingEntry {
                entry: "composed/pipeline.wasm".into(),
                reason: "archive has no composed pipeline to load",
            }
        })?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).map_err(|e| LoadError::Io {
            path: archive.to_path_buf(),
            source: e,
        })?;
        std::fs::write(&composed_wasm, &buf).map_err(|e| LoadError::Io {
            path: composed_wasm.clone(),
            source: e,
        })?;
    }

    // 3. Preopen root + resolver (only opened if any xet
    //    artifact exists — a path-only CMP works without
    //    xet_store).
    let preopen_root = work_dir.path().join("preopen");
    let subdir_path = preopen_root.join(options.preopen_subdir);
    std::fs::create_dir_all(&subdir_path).map_err(|e| LoadError::Io {
        path: subdir_path.clone(),
        source: e,
    })?;

    let needs_xet = manifest
        .artifacts
        .iter()
        .any(|a| matches!(a.location(), ArtifactLocation::Xet(_)));
    let resolver = if needs_xet {
        let path = options.xet_store.ok_or_else(|| LoadError::XetStoreOpen {
            path: PathBuf::from("<none>"),
            source: cognition_store::StoreError::Io(std::io::Error::other(
                "manifest has xet-scheme artifacts but options.xet_store is None",
            )),
        })?;
        Some(
            LocalStoreArtifactResolver::open(path).map_err(|e| LoadError::XetStoreOpen {
                path: path.to_path_buf(),
                source: e,
            })?,
        )
    } else {
        None
    };

    // 4. Materialize each artifact into the preopen subdir.
    let mut loaded_artifacts = Vec::new();
    for artifact in &manifest.artifacts {
        let (bytes, scheme) = match artifact.location() {
            ArtifactLocation::Xet(_) => {
                let r = resolver.as_ref().expect("needs_xet gate + resolver init");
                let b = r.resolve(&artifact.digest).map_err(|e| {
                    LoadError::XetResolve {
                        name: artifact.name.clone(),
                        digest: artifact.digest.clone(),
                        reason: e.to_string(),
                    }
                })?;
                (b, ArtifactScheme::Xet)
            }
            ArtifactLocation::Path(rel) => {
                let mut f = zip.by_name(rel).map_err(|_| LoadError::MissingEntry {
                    entry: rel.to_string(),
                    reason: "path-scheme artifact missing from archive",
                })?;
                let mut buf = Vec::new();
                f.read_to_end(&mut buf).map_err(|e| LoadError::Io {
                    path: archive.to_path_buf(),
                    source: e,
                })?;
                (buf, ArtifactScheme::Path)
            }
        };
        let filename = (options.filename_map)(artifact)
            .ok_or_else(|| LoadError::NoFilenameMapping {
                name: artifact.name.clone(),
                media_type: artifact.media_type.clone(),
            })?;
        let dest = subdir_path.join(filename);
        let bytes_len = bytes.len() as u64;
        std::fs::write(&dest, &bytes).map_err(|e| LoadError::Io {
            path: dest,
            source: e,
        })?;
        loaded_artifacts.push(LoadedArtifact {
            name: artifact.name.clone(),
            scheme,
            bytes_len,
            filename: filename.to_string(),
        });
    }

    Ok(LoadedCmp {
        composed_wasm,
        preopen_root,
        manifest,
        artifacts: loaded_artifacts,
        _work_dir: work_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// Build a minimal path-scheme CMP archive in a temp dir
    /// + return its path.
    fn build_path_scheme_cmp(dir: &std::path::Path) -> PathBuf {
        use std::io::Write;
        let src = dir.join("tiny.cognition.zip");
        let file = std::fs::File::create(&src).unwrap();
        let mut w = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        w.start_file("cognition.toml", opts).unwrap();
        w.write_all(
            br#"[package]
format = "cognition-model-package"
format-version = "1"
name = "tiny"
namespace = "tegmentum"
version = "0.1.0"
digest = "sha256:0000000000000000000000000000000000000000000000000000000000000000"

[[capability]]
interface = "tegmentum:ai/speech@0.1.0"
implementation = "pipeline:speak"

[[artifact]]
name = "voice-config"
digest = "sha256:5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03"
media-type = "application/json"
path = "models/voice-config.json"
"#,
        )
        .unwrap();
        w.start_file("composed/pipeline.wasm", opts).unwrap();
        w.write_all(b"\0asm\x01\0\0\0").unwrap();
        w.start_file("models/voice-config.json", opts).unwrap();
        w.write_all(b"hi").unwrap();
        w.finish().unwrap();
        src
    }

    #[test]
    fn loads_path_scheme_cmp_without_xet_store() {
        let dir = tempdir().unwrap();
        let archive = build_path_scheme_cmp(dir.path());
        let loaded = load_cmp(&archive, &LoadOptions::default()).unwrap();
        // Composed wasm extracted.
        assert!(loaded.composed_wasm.is_file());
        assert_eq!(std::fs::read(&loaded.composed_wasm).unwrap(), b"\0asm\x01\0\0\0");
        // Preopen shape.
        assert!(loaded.preopen_root.is_dir());
        let voice = loaded.preopen_root.join("piper-voice/config.json");
        assert!(voice.is_file());
        assert_eq!(std::fs::read(&voice).unwrap(), b"hi");
        // Artifact record.
        assert_eq!(loaded.artifacts.len(), 1);
        assert_eq!(loaded.artifacts[0].scheme, ArtifactScheme::Path);
        assert_eq!(loaded.artifacts[0].filename, "config.json");
    }

    #[test]
    fn missing_composed_wasm_reports_clean_error() {
        let dir = tempdir().unwrap();
        use std::io::Write;
        let src = dir.path().join("nowasm.zip");
        let file = std::fs::File::create(&src).unwrap();
        let mut w = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file("cognition.toml", opts).unwrap();
        w.write_all(
            br#"[package]
format = "cognition-model-package"
format-version = "1"
name = "x"
namespace = "y"
version = "0.1.0"

[[capability]]
interface = "a:b/c@1.0.0"
implementation = "pipeline:x"
"#,
        )
        .unwrap();
        w.finish().unwrap();
        let err = load_cmp(&src, &LoadOptions::default()).unwrap_err();
        assert!(
            matches!(err, LoadError::MissingEntry { ref entry, .. }
                if entry == "composed/pipeline.wasm"),
            "got: {err:?}"
        );
    }

    #[test]
    fn custom_preopen_subdir_honored() {
        let dir = tempdir().unwrap();
        let archive = build_path_scheme_cmp(dir.path());
        let opts = LoadOptions {
            xet_store: None,
            preopen_subdir: "whisper-voice",
            filename_map: default_filename_map,
        };
        let loaded = load_cmp(&archive, &opts).unwrap();
        assert!(loaded.preopen_root.join("whisper-voice/config.json").is_file());
        assert!(!loaded.preopen_root.join("piper-voice").exists());
    }

    #[test]
    fn missing_filename_mapping_reports_media_type() {
        let dir = tempdir().unwrap();
        let archive = build_path_scheme_cmp(dir.path());
        let opts = LoadOptions {
            xet_store: None,
            preopen_subdir: "test",
            filename_map: |_| None, // reject everything
        };
        let err = load_cmp(&archive, &opts).unwrap_err();
        assert!(
            matches!(err, LoadError::NoFilenameMapping { ref name, .. }
                if name == "voice-config"),
            "got: {err:?}"
        );
    }
}
