//! `Store` handle tying SQLite metadata to the filesystem blob
//! layer. Narrow API — the full WIT-backed surface lives in the
//! `wasmos-email-service` crate (E3-S2).

use std::path::PathBuf;
use std::sync::Mutex;

use sqlite_component_core::{Connection, OpenFlags, StepResult, Value as SqValue};

use wasmos_email_types::{AccountId, ContentDigest};

use crate::blobs::{BlobError, BlobStore, FsBlobStore, StagedBlob};
use crate::schema::{SchemaError, SchemaRunner};

/// Combined store errors.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Schema failure (migrate or structure-check).
    #[error("schema: {0}")]
    Schema(#[from] SchemaError),
    /// SQLite-level error.
    #[error("sqlite: {0}")]
    Sqlite(#[from] sqlite_component_core::Error),
    /// Blob-layer error.
    #[error("blob: {0}")]
    Blob(#[from] BlobError),
}

/// The live store handle. Holds one `Connection` (behind a `Mutex`
/// so `&self` methods compose) and an `FsBlobStore`.
pub struct Store {
    conn: Mutex<Connection>,
    blobs: FsBlobStore,
}

impl Store {
    /// Open or create a store at `db_path` (SQLite file) and
    /// `blob_root` (filesystem root for blobs).
    pub fn open(db_path: impl Into<PathBuf>, blob_root: impl Into<PathBuf>) -> Result<Self, StoreError> {
        let db_path_s = db_path.into();
        let conn = Connection::open(
            db_path_s.to_string_lossy().as_ref(),
            OpenFlags::READ_WRITE | OpenFlags::CREATE,
        )?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")?;
        SchemaRunner::ensure(&conn)?;
        let blobs = FsBlobStore::new(blob_root)?;
        Ok(Self {
            conn: Mutex::new(conn),
            blobs,
        })
    }

    /// Register an account row. Idempotent.
    pub fn register_account(
        &self,
        id: &AccountId,
        display_name: &str,
        provider_kind: &str,
        created_at: i64,
    ) -> Result<(), StoreError> {
        let g = self.conn.lock().unwrap();
        let mut stmt = g.prepare(
            "INSERT OR IGNORE INTO accounts (id, display_name, provider_kind, created_at)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        stmt.bind(1, &SqValue::Text(id.as_str().to_owned()))?;
        stmt.bind(2, &SqValue::Text(display_name.to_owned()))?;
        stmt.bind(3, &SqValue::Text(provider_kind.to_owned()))?;
        stmt.bind(4, &SqValue::Integer(created_at))?;
        drain(&mut stmt)?;
        Ok(())
    }

    /// Open a staged blob writer for `account`.
    pub fn stage_blob(&self, account: &AccountId) -> Result<StagedBlob, StoreError> {
        Ok(self.blobs.open_write(account)?)
    }

    /// Finalize a staged blob and record it in the `blobs` table.
    pub fn finalize_blob(
        &self,
        account: &AccountId,
        staged: StagedBlob,
        now: i64,
    ) -> Result<ContentDigest, StoreError> {
        let fin = self.blobs.finalize(staged)?;
        let g = self.conn.lock().unwrap();
        let mut stmt = g.prepare(
            "INSERT OR IGNORE INTO blobs (digest, account_id, size_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        stmt.bind(1, &SqValue::Blob(fin.digest.0.to_vec()))?;
        stmt.bind(2, &SqValue::Text(account.as_str().to_owned()))?;
        stmt.bind(3, &SqValue::Integer(fin.length as i64))?;
        stmt.bind(4, &SqValue::Integer(now))?;
        drain(&mut stmt)?;
        Ok(fin.digest)
    }

    /// Open a reader on an existing blob. Enforces per-account scope.
    pub fn open_blob(
        &self,
        account: &AccountId,
        digest: &ContentDigest,
    ) -> Result<Box<dyn std::io::Read + Send>, StoreError> {
        let g = self.conn.lock().unwrap();
        let mut stmt =
            g.prepare("SELECT account_id FROM blobs WHERE digest = ?1")?;
        stmt.bind(1, &SqValue::Blob(digest.0.to_vec()))?;
        let belongs = match stmt.step()? {
            StepResult::Row => match stmt.column_value(0) {
                SqValue::Text(s) => Some(s),
                _ => None,
            },
            StepResult::Done => None,
        };
        match belongs {
            Some(a) if a == account.as_str() => {
                drop(stmt);
                drop(g);
                Ok(self.blobs.open_read(account, digest)?)
            }
            Some(_) => Err(StoreError::Blob(BlobError::AccountMismatch)),
            None => Err(StoreError::Blob(BlobError::NotFound(*digest))),
        }
    }

    /// Simple blob reference count.
    pub fn blob_refcount(&self, digest: &ContentDigest) -> Result<i64, StoreError> {
        let g = self.conn.lock().unwrap();
        let mut stmt =
            g.prepare("SELECT COUNT(*) FROM attachments WHERE blob_digest = ?1")?;
        stmt.bind(1, &SqValue::Blob(digest.0.to_vec()))?;
        match stmt.step()? {
            StepResult::Row => match stmt.column_value(0) {
                SqValue::Integer(n) => Ok(n),
                _ => Ok(0),
            },
            StepResult::Done => Ok(0),
        }
    }

    /// Reference-counted sweep. Removes blob files + rows for any
    /// digest with refcount 0.
    pub fn sweep_unreferenced(&self) -> Result<usize, StoreError> {
        let g = self.conn.lock().unwrap();
        let mut stmt = g.prepare(
            "SELECT b.digest, b.account_id FROM blobs b
             WHERE NOT EXISTS (
                 SELECT 1 FROM attachments a WHERE a.blob_digest = b.digest
             )",
        )?;
        let mut rows: Vec<(Vec<u8>, String)> = Vec::new();
        while let StepResult::Row = stmt.step()? {
            let digest = match stmt.column_value(0) {
                SqValue::Blob(b) => b,
                _ => continue,
            };
            let account = match stmt.column_value(1) {
                SqValue::Text(s) => s,
                _ => continue,
            };
            rows.push((digest, account));
        }
        drop(stmt);
        let mut reclaimed = 0usize;
        for (digest_bytes, account_str) in rows {
            if digest_bytes.len() != 32 {
                continue;
            }
            let mut arr = [0u8; 32];
            arr.copy_from_slice(&digest_bytes);
            let digest = ContentDigest(arr);
            let account = AccountId::from(account_str.as_str());
            let _ = self.blobs.remove(&account, &digest);
            let mut del = g.prepare("DELETE FROM blobs WHERE digest = ?1")?;
            del.bind(1, &SqValue::Blob(digest.0.to_vec()))?;
            drain(&mut del)?;
            reclaimed += 1;
        }
        Ok(reclaimed)
    }

    /// Insert an attachment row referencing a finalized blob.
    #[allow(clippy::too_many_arguments)]
    pub fn insert_attachment(
        &self,
        id: &str,
        message_id: &str,
        filename: Option<&str>,
        media_type: &str,
        content_id: Option<&str>,
        disposition: &str,
        digest: &ContentDigest,
        size_bytes: u64,
    ) -> Result<(), StoreError> {
        let g = self.conn.lock().unwrap();
        let mut stmt = g.prepare(
            "INSERT INTO attachments
                 (id, message_id, filename, media_type, content_id, disposition,
                  blob_digest, size_bytes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        stmt.bind(1, &SqValue::Text(id.to_owned()))?;
        stmt.bind(2, &SqValue::Text(message_id.to_owned()))?;
        stmt.bind(3, &text_or_null(filename))?;
        stmt.bind(4, &SqValue::Text(media_type.to_owned()))?;
        stmt.bind(5, &text_or_null(content_id))?;
        stmt.bind(6, &SqValue::Text(disposition.to_owned()))?;
        stmt.bind(7, &SqValue::Blob(digest.0.to_vec()))?;
        stmt.bind(8, &SqValue::Integer(size_bytes as i64))?;
        drain(&mut stmt)?;
        Ok(())
    }

    /// Insert a message row + its headers.
    pub fn insert_message(
        &self,
        id: &str,
        account: &AccountId,
        subject: Option<&str>,
        rfc_message_id: Option<&str>,
        received_at: i64,
        size_bytes: u64,
        headers: &[(String, String)],
    ) -> Result<(), StoreError> {
        let g = self.conn.lock().unwrap();
        g.execute_batch("BEGIN")?;
        let res = (|| -> Result<(), StoreError> {
            let mut stmt = g.prepare(
                "INSERT INTO messages
                     (id, account_id, rfc_message_id, subject, received_at, size_bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            stmt.bind(1, &SqValue::Text(id.to_owned()))?;
            stmt.bind(2, &SqValue::Text(account.as_str().to_owned()))?;
            stmt.bind(3, &text_or_null(rfc_message_id))?;
            stmt.bind(4, &text_or_null(subject))?;
            stmt.bind(5, &SqValue::Integer(received_at))?;
            stmt.bind(6, &SqValue::Integer(size_bytes as i64))?;
            drain(&mut stmt)?;
            drop(stmt);
            for (pos, (name, value)) in headers.iter().enumerate() {
                let mut h = g.prepare(
                    "INSERT INTO message_headers (message_id, name_lower, value, position)
                     VALUES (?1, ?2, ?3, ?4)",
                )?;
                h.bind(1, &SqValue::Text(id.to_owned()))?;
                h.bind(2, &SqValue::Text(name.to_ascii_lowercase()))?;
                h.bind(3, &SqValue::Text(value.clone()))?;
                h.bind(4, &SqValue::Integer(pos as i64))?;
                drain(&mut h)?;
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                g.execute_batch("COMMIT")?;
                Ok(())
            }
            Err(e) => {
                let _ = g.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Full-text search over `messages_fts`. Returns the rowids of
    /// matching rows in rank order (caller maps rowid → message_id).
    pub fn fts_search(&self, query: &str, limit: usize) -> Result<Vec<i64>, StoreError> {
        let g = self.conn.lock().unwrap();
        let mut stmt =
            g.prepare("SELECT rowid FROM messages_fts WHERE messages_fts MATCH ?1 LIMIT ?2")?;
        stmt.bind(1, &SqValue::Text(query.to_owned()))?;
        stmt.bind(2, &SqValue::Integer(limit as i64))?;
        let mut rows: Vec<i64> = Vec::new();
        while let StepResult::Row = stmt.step()? {
            if let SqValue::Integer(id) = stmt.column_value(0) {
                rows.push(id);
            }
        }
        Ok(rows)
    }

    /// Insert into `messages_fts` with a caller-chosen rowid.
    pub fn index_fts(&self, rowid: i64, subject: &str, body: &str) -> Result<(), StoreError> {
        let g = self.conn.lock().unwrap();
        let mut stmt = g.prepare(
            "INSERT INTO messages_fts (rowid, subject, body) VALUES (?1, ?2, ?3)",
        )?;
        stmt.bind(1, &SqValue::Integer(rowid))?;
        stmt.bind(2, &SqValue::Text(subject.to_owned()))?;
        stmt.bind(3, &SqValue::Text(body.to_owned()))?;
        drain(&mut stmt)?;
        Ok(())
    }

    /// Count rows in the `messages` table — convenient smoke-test
    /// helper used by the corpus import harness.
    pub fn message_count(&self) -> Result<i64, StoreError> {
        let g = self.conn.lock().unwrap();
        let mut stmt = g.prepare("SELECT COUNT(*) FROM messages")?;
        match stmt.step()? {
            StepResult::Row => match stmt.column_value(0) {
                SqValue::Integer(n) => Ok(n),
                _ => Ok(0),
            },
            StepResult::Done => Ok(0),
        }
    }
}

fn drain(stmt: &mut sqlite_component_core::Statement<'_>) -> Result<(), StoreError> {
    while let StepResult::Row = stmt.step()? {}
    Ok(())
}

fn text_or_null(s: Option<&str>) -> SqValue {
    match s {
        Some(v) => SqValue::Text(v.to_owned()),
        None => SqValue::Null,
    }
}
