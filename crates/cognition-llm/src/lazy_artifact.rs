//! Lazy artifact loading — Rust-side counterpart to
//! `cognition:artifact-source@1.0.0` (§32/§33 of the LLM
//! runtime spec).
//!
//! An adapter that would otherwise `std::fs::read` a
//! multi-gigabyte model into linear memory consumes a
//! `LazyArtifact` instead: per-tensor `read_range(offset, len)`
//! reads without materializing the whole file.
//!
//! Ships two concrete impls that cover the common cases:
//!
//! - `InMemoryArtifact` — wraps a `Vec<u8>` you already have.
//!   Used by tests + adapters that fetched the artifact eagerly
//!   (backward-compat shim).
//! - `MmapArtifact` (feature-gated `mmap`, default off) — memory-
//!   maps a file on disk and serves ranges from the map.
//!   Native hosts with mmap-friendly filesystems land here.
//!
//! A caller that wants to bridge from the WIT
//! `artifact-source` resource writes a third impl that calls
//! the resource's `read-range` method — this crate can't ship
//! that because it doesn't depend on wasmtime.  The
//! LazyArtifactBridge type below is the shape a wasmtime host
//! would implement.

use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Runtime errors an artifact source may raise.  Mirror of
/// `cognition:artifact-source@1.0.0/types/artifact-source-
/// error` — kept in Rust space so adapters don't need to
/// import the WIT crate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LazyArtifactError {
    /// Requested range exceeds the artifact's length.
    OutOfRange {
        offset: u64,
        length: u64,
        total: u64,
    },
    /// Underlying storage failed (I/O error, network drop,
    /// OPFS quota exceeded).
    IoError(String),
    /// Content digest mismatch — the source served bytes that
    /// don't match the expected identity.
    DigestMismatch {
        expected: String,
        actual: String,
    },
}

impl std::fmt::Display for LazyArtifactError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OutOfRange { offset, length, total } => write!(
                f,
                "range {offset}+{length} out of bounds (artifact is {total} bytes)"
            ),
            Self::IoError(msg) => write!(f, "artifact I/O error: {msg}"),
            Self::DigestMismatch { expected, actual } => write!(
                f,
                "artifact digest mismatch: expected {expected}, got {actual}"
            ),
        }
    }
}

impl std::error::Error for LazyArtifactError {}

/// The lazy-artifact trait.  Adapters that don't need the
/// whole artifact in memory consume this instead of a bare
/// `&[u8]`.  Every method is fallible — network / disk I/O
/// can fail even after `open`.
pub trait LazyArtifact: Send + Sync {
    /// Total bytes in the artifact.  Used by callers to size
    /// output buffers + decide whether to `read_all` or
    /// range-load.
    fn len(&self) -> u64;

    /// True when `len() == 0`.  Provided for the `Vec<u8>`-
    /// idiom parity.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Read a byte range.  `offset + length` MUST be `<= len()`;
    /// violation surfaces as `LazyArtifactError::OutOfRange`.
    fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>, LazyArtifactError>;

    /// Read the entire artifact.  Convenience for small
    /// artifacts + eager loaders; large-artifact adapters
    /// should prefer `read_range` to keep peak memory bounded.
    fn read_all(&self) -> Result<Vec<u8>, LazyArtifactError> {
        self.read_range(0, self.len())
    }

    /// Identity (TRI or content digest) for diagnostics +
    /// verification.  Callers may compare against the model
    /// manifest's declared artifact digest to catch source-swap
    /// mismatches before hydration begins.
    fn identity(&self) -> String;

    /// Optional filesystem path this artifact is backed by, if
    /// any.  Adapters whose underlying runtime can load from a
    /// path (llama.cpp `LlamaModel::load_from_file`, ORT
    /// `SessionBuilder::commit_from_file`) call this in their
    /// `load_lazy` override to skip the byte-copy path entirely
    /// when the source is a file the runtime can open itself.
    ///
    /// Returns `None` when the artifact isn't file-backed
    /// (in-memory buffer, HTTP range fetch, OPFS blob).
    /// Default impl returns `None` so existing sources inherit
    /// "no path — use read_range / read_all" semantics.
    fn source_path(&self) -> Option<&Path> {
        None
    }
}

/// In-memory implementation.  Wraps an `Arc<Vec<u8>>` so clones
/// share the buffer; `read_range` copies out the requested slice.
///
/// Use case: adapter that fetched the artifact eagerly + wants
/// to expose it through the LazyArtifact contract for API
/// uniformity.
#[derive(Clone, Debug)]
pub struct InMemoryArtifact {
    bytes: Arc<Vec<u8>>,
    identity: String,
}

impl InMemoryArtifact {
    pub fn new(bytes: Vec<u8>, identity: impl Into<String>) -> Self {
        Self {
            bytes: Arc::new(bytes),
            identity: identity.into(),
        }
    }
}

impl LazyArtifact for InMemoryArtifact {
    fn len(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>, LazyArtifactError> {
        let total = self.bytes.len() as u64;
        let end = offset.checked_add(length).ok_or(LazyArtifactError::OutOfRange {
            offset,
            length,
            total,
        })?;
        if end > total {
            return Err(LazyArtifactError::OutOfRange { offset, length, total });
        }
        Ok(self.bytes[offset as usize..end as usize].to_vec())
    }

    fn identity(&self) -> String {
        self.identity.clone()
    }
}

/// File-backed lazy artifact — the artifact is a regular file
/// on disk that adapters can read range-wise via a
/// `File::seek + read` pair, or hand off to a runtime that
/// prefers a file path (llama.cpp, ORT).
///
/// # Why this is separate from InMemoryArtifact
///
/// `InMemoryArtifact` copies bytes.  `FileArtifact::source_path`
/// returns `Some(&Path)` so an adapter's `load_lazy` override
/// can call `LlamaModel::load_from_file(path, ...)` directly
/// and never allocate a `Vec<u8>` for the whole model — a big
/// win for multi-GiB GGUF / ONNX weights.
///
/// Range reads on a `FileArtifact` open the file per call and
/// seek — cheap for occasional metadata pokes; if a caller
/// wants a mmap-style hot loop, use the sibling
/// `MmapArtifact` (feature-gated `mmap`).
pub struct FileArtifact {
    path: PathBuf,
    identity: String,
    len: u64,
}

impl FileArtifact {
    /// Construct from a filesystem path.  Reads the file's
    /// metadata immediately to snapshot the length; the file
    /// contents are NOT loaded.
    ///
    /// # Errors
    ///
    /// `LazyArtifactError::IoError` if the path can't be
    /// stat'd (missing file, permission denied).
    pub fn open(
        path: impl Into<PathBuf>,
        identity: impl Into<String>,
    ) -> Result<Self, LazyArtifactError> {
        let path = path.into();
        let meta = std::fs::metadata(&path)
            .map_err(|e| LazyArtifactError::IoError(format!("stat {}: {e}", path.display())))?;
        Ok(Self {
            path,
            identity: identity.into(),
            len: meta.len(),
        })
    }
}

impl std::fmt::Debug for FileArtifact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileArtifact")
            .field("path", &self.path)
            .field("len", &self.len)
            .field("identity", &self.identity)
            .finish()
    }
}

impl LazyArtifact for FileArtifact {
    fn len(&self) -> u64 {
        self.len
    }

    fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>, LazyArtifactError> {
        use std::io::{Read, Seek, SeekFrom};
        let end = offset.checked_add(length).ok_or(LazyArtifactError::OutOfRange {
            offset,
            length,
            total: self.len,
        })?;
        if end > self.len {
            return Err(LazyArtifactError::OutOfRange { offset, length, total: self.len });
        }
        let mut f = std::fs::File::open(&self.path).map_err(|e| {
            LazyArtifactError::IoError(format!("open {}: {e}", self.path.display()))
        })?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| {
            LazyArtifactError::IoError(format!("seek {}: {e}", self.path.display()))
        })?;
        let mut out = vec![0u8; length as usize];
        f.read_exact(&mut out).map_err(|e| {
            LazyArtifactError::IoError(format!("read {}: {e}", self.path.display()))
        })?;
        Ok(out)
    }

    fn identity(&self) -> String {
        self.identity.clone()
    }

    fn source_path(&self) -> Option<&Path> {
        Some(&self.path)
    }
}

/// Memory-mapped lazy artifact — the file is `mmap()`ed once at
/// construction and `read_range` becomes a plain slice copy out
/// of the mapping.  Feature-gated on `mmap` because it pulls a
/// small crate (`memmap2`) that adapters relying only on
/// `source_path` don't need.
///
/// # When to reach for this vs FileArtifact
///
/// - `FileArtifact` — opens + seeks + reads per range call.
///   Cheap for occasional metadata pokes, no long-lived map.
/// - `MmapArtifact` — pays the mmap cost once, hot-loop range
///   reads are just memcpy from the map.  Right choice when
///   cognition itself walks the artifact (e.g. GGUF tensor
///   directory scan) without immediately handing to a runtime.
///
/// Note: BOTH types return `Some(&path)` from `source_path`, so
/// an adapter's `load_lazy` override handles them
/// interchangeably — the mmap variant is a hint that ranged
/// reads will be efficient, not a change in surface.
#[cfg(feature = "mmap")]
pub struct MmapArtifact {
    // `memmap2::Mmap` is Send + Sync + implements Deref<Target=[u8]>.
    map: memmap2::Mmap,
    path: PathBuf,
    identity: String,
}

#[cfg(feature = "mmap")]
impl MmapArtifact {
    /// Open a file and `mmap()` it read-only.  The map lives as
    /// long as the returned `MmapArtifact`.
    ///
    /// # Errors
    ///
    /// `LazyArtifactError::IoError` if the file can't be opened
    /// or mapped (missing file, zero-length file on some
    /// platforms, EACCES, ENOMEM for very large files on
    /// 32-bit hosts).
    pub fn open(
        path: impl Into<PathBuf>,
        identity: impl Into<String>,
    ) -> Result<Self, LazyArtifactError> {
        let path = path.into();
        let file = std::fs::File::open(&path).map_err(|e| {
            LazyArtifactError::IoError(format!("open {}: {e}", path.display()))
        })?;
        // SAFETY: mmap unsafety is documented on memmap2 as "the
        // file might be modified concurrently".  We open O_RDONLY
        // and expect a stable artifact; if the file is mutated
        // out from under us the read yields garbage but does not
        // crash the process.  This is the standard trade-off for
        // read-only mapping of model files.
        let map = unsafe {
            memmap2::MmapOptions::new().map(&file).map_err(|e| {
                LazyArtifactError::IoError(format!(
                    "mmap {}: {e}",
                    path.display()
                ))
            })?
        };
        Ok(Self {
            map,
            path,
            identity: identity.into(),
        })
    }
}

#[cfg(feature = "mmap")]
impl std::fmt::Debug for MmapArtifact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MmapArtifact")
            .field("path", &self.path)
            .field("len", &(self.map.len() as u64))
            .field("identity", &self.identity)
            .finish()
    }
}

#[cfg(feature = "mmap")]
impl LazyArtifact for MmapArtifact {
    fn len(&self) -> u64 {
        self.map.len() as u64
    }

    fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>, LazyArtifactError> {
        let total = self.map.len() as u64;
        let end = offset.checked_add(length).ok_or(LazyArtifactError::OutOfRange {
            offset,
            length,
            total,
        })?;
        if end > total {
            return Err(LazyArtifactError::OutOfRange { offset, length, total });
        }
        Ok(self.map[offset as usize..end as usize].to_vec())
    }

    fn identity(&self) -> String {
        self.identity.clone()
    }

    fn source_path(&self) -> Option<&Path> {
        Some(&self.path)
    }
}

/// Bridge type — a caller that wants to plug an artifact-source
/// resource impl (WIT-hosted, browser OPFS, HTTP-ranged) constructs
/// one of these with a boxed closure that drives their transport.
/// Kept generic so this crate doesn't depend on wasmtime or reqwest.
pub struct LazyArtifactBridge {
    inner: Box<dyn LazyArtifact>,
}

impl LazyArtifactBridge {
    pub fn new(inner: Box<dyn LazyArtifact>) -> Self {
        Self { inner }
    }
}

impl LazyArtifact for LazyArtifactBridge {
    fn len(&self) -> u64 {
        self.inner.len()
    }

    fn read_range(&self, offset: u64, length: u64) -> Result<Vec<u8>, LazyArtifactError> {
        self.inner.read_range(offset, length)
    }

    fn identity(&self) -> String {
        self.inner.identity()
    }

    fn source_path(&self) -> Option<&Path> {
        self.inner.source_path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_read_range() {
        let a = InMemoryArtifact::new(
            (0..100u8).collect(),
            "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        );
        assert_eq!(a.len(), 100);
        assert!(!a.is_empty());
        let r = a.read_range(10, 5).unwrap();
        assert_eq!(r, vec![10, 11, 12, 13, 14]);
    }

    #[test]
    fn in_memory_read_all() {
        let a = InMemoryArtifact::new(vec![1, 2, 3, 4, 5], "");
        let r = a.read_all().unwrap();
        assert_eq!(r, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn out_of_range_surfaces_details() {
        let a = InMemoryArtifact::new(vec![0, 1, 2], "");
        let err = a.read_range(2, 5).unwrap_err();
        assert_eq!(
            err,
            LazyArtifactError::OutOfRange { offset: 2, length: 5, total: 3 },
        );
    }

    #[test]
    fn integer_overflow_bounds_are_safe() {
        let a = InMemoryArtifact::new(vec![0, 1, 2], "");
        // offset + length would wrap u64.
        let err = a.read_range(u64::MAX, 10).unwrap_err();
        assert!(matches!(err, LazyArtifactError::OutOfRange { .. }));
    }

    #[test]
    fn identity_passes_through() {
        let a = InMemoryArtifact::new(vec![0], "sha256:abcdef");
        assert_eq!(a.identity(), "sha256:abcdef");
    }

    #[test]
    fn bridge_delegates_to_inner() {
        let inner: Box<dyn LazyArtifact> =
            Box::new(InMemoryArtifact::new(vec![1, 2, 3, 4, 5], "test"));
        let bridge = LazyArtifactBridge::new(inner);
        assert_eq!(bridge.len(), 5);
        assert_eq!(bridge.identity(), "test");
        assert_eq!(bridge.read_range(1, 3).unwrap(), vec![2, 3, 4]);
    }

    #[test]
    fn empty_artifact_is_empty() {
        let a = InMemoryArtifact::new(vec![], "");
        assert!(a.is_empty());
        assert_eq!(a.read_all().unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn in_memory_source_path_is_none() {
        let a = InMemoryArtifact::new(vec![0], "id");
        assert!(a.source_path().is_none(), "in-memory has no on-disk path");
    }

    #[test]
    fn file_artifact_reports_path_and_reads_ranges() {
        use std::io::Write;
        let dir = std::env::temp_dir();
        let path = dir.join(format!(
            "cognition-llm-fileartifact-{}.bin",
            std::process::id()
        ));
        {
            let mut f = std::fs::File::create(&path).unwrap();
            f.write_all(&(0u8..100).collect::<Vec<_>>()).unwrap();
        }
        let a = FileArtifact::open(&path, "sha256:abc").expect("open");
        assert_eq!(a.len(), 100);
        assert_eq!(a.source_path(), Some(path.as_path()));
        let r = a.read_range(10, 5).unwrap();
        assert_eq!(r, vec![10, 11, 12, 13, 14]);
        assert_eq!(a.identity(), "sha256:abc");
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn file_artifact_missing_file_errors_at_open() {
        let bogus = std::env::temp_dir().join("cognition-llm-does-not-exist-xyz.bin");
        let err = FileArtifact::open(&bogus, "").unwrap_err();
        assert!(matches!(err, LazyArtifactError::IoError(_)));
    }

    #[test]
    fn file_artifact_range_out_of_bounds_reports() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!(
            "cognition-llm-fa-oob-{}.bin",
            std::process::id()
        ));
        {
            let mut f = std::fs::File::create(&path).unwrap();
            f.write_all(&[0, 1, 2]).unwrap();
        }
        let a = FileArtifact::open(&path, "").unwrap();
        let err = a.read_range(2, 5).unwrap_err();
        match err {
            LazyArtifactError::OutOfRange { offset, length, total } => {
                assert_eq!((offset, length, total), (2, 5, 3));
            }
            other => panic!("expected OutOfRange, got {other:?}"),
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn bridge_forwards_source_path() {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!(
            "cognition-llm-bridge-path-{}.bin",
            std::process::id()
        ));
        {
            let mut f = std::fs::File::create(&path).unwrap();
            f.write_all(b"hi").unwrap();
        }
        let fa = FileArtifact::open(&path, "").unwrap();
        let expected = path.clone();
        let bridge = LazyArtifactBridge::new(Box::new(fa));
        assert_eq!(bridge.source_path(), Some(expected.as_path()));
        std::fs::remove_file(&path).ok();
    }

    #[cfg(feature = "mmap")]
    mod mmap_tests {
        use super::*;

        #[test]
        fn mmap_read_range_matches_file_bytes() {
            use std::io::Write;
            let path = std::env::temp_dir().join(format!(
                "cognition-llm-mmap-rr-{}.bin",
                std::process::id()
            ));
            {
                let mut f = std::fs::File::create(&path).unwrap();
                f.write_all(&(0u8..64).collect::<Vec<_>>()).unwrap();
            }
            let a = MmapArtifact::open(&path, "sha256:abc").unwrap();
            assert_eq!(a.len(), 64);
            assert_eq!(a.source_path(), Some(path.as_path()));
            let r = a.read_range(8, 4).unwrap();
            assert_eq!(r, vec![8, 9, 10, 11]);
            assert_eq!(a.identity(), "sha256:abc");
            drop(a);
            std::fs::remove_file(&path).ok();
        }

        #[test]
        fn mmap_out_of_range_reports_details() {
            use std::io::Write;
            let path = std::env::temp_dir().join(format!(
                "cognition-llm-mmap-oob-{}.bin",
                std::process::id()
            ));
            {
                let mut f = std::fs::File::create(&path).unwrap();
                f.write_all(&[1, 2, 3, 4]).unwrap();
            }
            let a = MmapArtifact::open(&path, "").unwrap();
            let err = a.read_range(3, 5).unwrap_err();
            match err {
                LazyArtifactError::OutOfRange { offset, length, total } => {
                    assert_eq!((offset, length, total), (3, 5, 4));
                }
                other => panic!("expected OutOfRange, got {other:?}"),
            }
            drop(a);
            std::fs::remove_file(&path).ok();
        }

        #[test]
        fn mmap_missing_file_errors_at_open() {
            let bogus = std::env::temp_dir()
                .join("cognition-llm-mmap-does-not-exist-abc.bin");
            let err = MmapArtifact::open(&bogus, "").unwrap_err();
            assert!(matches!(err, LazyArtifactError::IoError(_)));
        }

        #[test]
        fn mmap_and_file_artifact_return_same_bytes() {
            // Parity sanity: for the same underlying file, the
            // mmap variant + the seek-based FileArtifact yield
            // byte-identical ranged reads.
            use std::io::Write;
            let path = std::env::temp_dir().join(format!(
                "cognition-llm-parity-{}.bin",
                std::process::id()
            ));
            {
                let mut f = std::fs::File::create(&path).unwrap();
                f.write_all(&(0u8..128).collect::<Vec<_>>()).unwrap();
            }
            let m = MmapArtifact::open(&path, "").unwrap();
            let s = FileArtifact::open(&path, "").unwrap();
            for (offset, length) in [(0u64, 4u64), (10, 20), (100, 28)] {
                assert_eq!(
                    m.read_range(offset, length).unwrap(),
                    s.read_range(offset, length).unwrap(),
                    "mmap vs seek-based disagreed at {offset}+{length}"
                );
            }
            drop(m);
            std::fs::remove_file(&path).ok();
        }
    }

    #[test]
    fn error_display() {
        let e = LazyArtifactError::OutOfRange { offset: 10, length: 5, total: 8 };
        assert_eq!(
            e.to_string(),
            "range 10+5 out of bounds (artifact is 8 bytes)"
        );
        let io = LazyArtifactError::IoError("connection reset".into());
        assert_eq!(io.to_string(), "artifact I/O error: connection reset");
        let dm = LazyArtifactError::DigestMismatch {
            expected: "sha256:aaa".into(),
            actual: "sha256:bbb".into(),
        };
        assert!(dm.to_string().contains("sha256:aaa"));
    }
}
