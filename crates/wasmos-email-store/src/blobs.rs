//! Content-addressed blob store with staged-finalize.
//!
//! Layout on disk:
//!
//! ```text
//! <root>/<account_id>/_staging/<uuid>.tmp   — in-flight writes
//! <root>/<account_id>/blobs/<dd>/<digest>   — finalized, where
//!                                             <dd> is digest[0..2]
//! ```
//!
//! Per-account directories enforce R0-08 tenant isolation at the
//! filesystem layer; a service-layer authorization check enforces
//! it a second time.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use blake3::Hasher;
use uuid::Uuid;

use wasmos_email_types::{AccountId, ContentDigest};

/// Blob-layer errors.
#[derive(Debug, thiserror::Error)]
pub enum BlobError {
    /// Filesystem I/O error.
    #[error("io: {0}")]
    Io(#[from] io::Error),
    /// Cross-account access attempt.
    #[error("account mismatch")]
    AccountMismatch,
    /// Blob with this digest not found.
    #[error("blob not found: {0:?}")]
    NotFound(ContentDigest),
}

/// Trait for the blob backend. The default impl writes to the local
/// filesystem; a future ZeroFS impl plugs in behind the same trait.
pub trait BlobStore {
    /// Open a staged writer for `account`. Caller streams bytes
    /// into the returned writer and then calls
    /// [`Self::finalize`] to publish.
    fn open_write(&self, account: &AccountId) -> Result<StagedBlob, BlobError>;

    /// Finalize a staged blob. Returns the content digest.
    /// Idempotent — a second finalize of the same bytes maps to
    /// the same digest and is a no-op on disk.
    fn finalize(&self, staged: StagedBlob) -> Result<FinalizedBlob, BlobError>;

    /// Open a reader for an already-finalized blob.
    fn open_read(
        &self,
        account: &AccountId,
        digest: &ContentDigest,
    ) -> Result<Box<dyn Read + Send>, BlobError>;

    /// Remove `digest` from `account`'s storage. Idempotent.
    fn remove(&self, account: &AccountId, digest: &ContentDigest) -> Result<(), BlobError>;

    /// Report whether the blob exists.
    fn exists(&self, account: &AccountId, digest: &ContentDigest) -> bool;
}

/// Result of a successful finalize.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FinalizedBlob {
    /// blake3 digest of the bytes written.
    pub digest: ContentDigest,
    /// Byte count written.
    pub length: u64,
}

/// A staged blob writer. Writes go to a temp file; `finalize`
/// atomically renames to the digest-addressed final path.
pub struct StagedBlob {
    account: AccountId,
    staging_path: PathBuf,
    file: File,
    hasher: Hasher,
    len: u64,
}

impl StagedBlob {
    /// Write `data` to the staging file. Can be called repeatedly.
    pub fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.hasher.update(data);
        self.len = self.len.saturating_add(data.len() as u64);
        self.file.write_all(data)
    }

    /// Byte count written so far.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// `true` when nothing has been written yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Current (running) digest.
    pub fn current_digest(&self) -> ContentDigest {
        let hash = self.hasher.clone().finalize();
        ContentDigest(*hash.as_bytes())
    }

    fn account(&self) -> &AccountId {
        &self.account
    }
}

impl Drop for StagedBlob {
    fn drop(&mut self) {
        // Best-effort: leave no orphan on abort.
        let _ = fs::remove_file(&self.staging_path);
    }
}

impl Write for StagedBlob {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.hasher.update(buf);
        self.len = self.len.saturating_add(buf.len() as u64);
        self.file.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Filesystem-backed blob store.
#[derive(Debug, Clone)]
pub struct FsBlobStore {
    root: PathBuf,
}

impl FsBlobStore {
    /// Construct a store rooted at `root`. Creates the directory if
    /// missing.
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, BlobError> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    fn account_dir(&self, account: &AccountId) -> PathBuf {
        self.root.join(account.as_str())
    }

    fn staging_dir(&self, account: &AccountId) -> PathBuf {
        self.account_dir(account).join("_staging")
    }

    fn blob_dir(&self, account: &AccountId) -> PathBuf {
        self.account_dir(account).join("blobs")
    }

    fn final_path(&self, account: &AccountId, digest: &ContentDigest) -> PathBuf {
        let hex = hex(&digest.0);
        let shard = &hex[..2];
        self.blob_dir(account).join(shard).join(hex)
    }
}

impl BlobStore for FsBlobStore {
    fn open_write(&self, account: &AccountId) -> Result<StagedBlob, BlobError> {
        let staging = self.staging_dir(account);
        fs::create_dir_all(&staging)?;
        let name = format!("{}.tmp", Uuid::new_v4());
        let staging_path = staging.join(name);
        let file = File::create(&staging_path)?;
        Ok(StagedBlob {
            account: account.clone(),
            staging_path,
            file,
            hasher: Hasher::new(),
            len: 0,
        })
    }

    fn finalize(&self, mut staged: StagedBlob) -> Result<FinalizedBlob, BlobError> {
        staged.file.flush()?;
        staged.file.sync_all()?;
        let digest = staged.current_digest();
        let final_path = self.final_path(staged.account(), &digest);
        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent)?;
        }
        // If a blob with this digest already exists, idempotent: drop
        // the staging file and return. Otherwise move into place.
        if final_path.exists() {
            let _ = fs::remove_file(&staged.staging_path);
        } else {
            atomic_rename(&staged.staging_path, &final_path)?;
        }
        let length = staged.len;
        // Prevent StagedBlob's Drop from removing the final file; we
        // moved it, so the staging_path no longer exists either way.
        std::mem::forget(staged);
        Ok(FinalizedBlob { digest, length })
    }

    fn open_read(
        &self,
        account: &AccountId,
        digest: &ContentDigest,
    ) -> Result<Box<dyn Read + Send>, BlobError> {
        let p = self.final_path(account, digest);
        match File::open(&p) {
            Ok(f) => Ok(Box::new(f)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Err(BlobError::NotFound(*digest)),
            Err(e) => Err(BlobError::Io(e)),
        }
    }

    fn remove(&self, account: &AccountId, digest: &ContentDigest) -> Result<(), BlobError> {
        let p = self.final_path(account, digest);
        match fs::remove_file(&p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(BlobError::Io(e)),
        }
    }

    fn exists(&self, account: &AccountId, digest: &ContentDigest) -> bool {
        self.final_path(account, digest).exists()
    }
}

fn atomic_rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(*b >> 4) as usize] as char);
        out.push(HEX[(*b & 0x0f) as usize] as char);
    }
    out
}
