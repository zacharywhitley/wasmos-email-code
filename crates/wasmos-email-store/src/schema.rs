//! SQLite schema definition + hand-rolled migration runner.
//!
//! V1 is the whole schema; V2 is a reserved slot. The migration
//! runner refuses to downgrade or to run forward from an unknown
//! version (R0-13 gap resolution — chronos pattern).

use sqlite_component_core::{Connection, Error as SqError, StepResult, Value as SqValue};

/// Schema version this binary ships. Bump + add a migration step
/// whenever the shape changes.
pub const SCHEMA_V1: i64 = 1;

/// Errors from the schema runner.
#[derive(Debug, thiserror::Error)]
pub enum SchemaError {
    /// SQLite returned an error.
    #[error("sqlite: {0}")]
    Sqlite(#[from] SqError),
    /// DB is at a version newer than this binary knows how to run.
    #[error("DB version {found} is newer than binary version {expected}")]
    NewerThanBinary {
        /// Version read from the DB.
        found: i64,
        /// Version this build understands.
        expected: i64,
    },
}

/// Hand-rolled migration runner.
pub struct SchemaRunner;

impl SchemaRunner {
    /// Bring `conn` up to [`SCHEMA_V1`]. Idempotent.
    pub fn ensure(conn: &Connection) -> Result<(), SchemaError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_meta (
                 key   TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );",
        )?;
        let current = read_version(conn)?;
        match current {
            None => {
                create_v1(conn)?;
                let mut stmt = conn
                    .prepare("INSERT INTO schema_meta (key, value) VALUES ('version', ?1)")?;
                stmt.bind(1, &SqValue::Text(SCHEMA_V1.to_string()))?;
                while let StepResult::Row = stmt.step()? {}
                Ok(())
            }
            Some(v) if v == SCHEMA_V1 => Ok(()),
            Some(v) if v > SCHEMA_V1 => Err(SchemaError::NewerThanBinary {
                found: v,
                expected: SCHEMA_V1,
            }),
            Some(_) => {
                create_v1(conn)?;
                Ok(())
            }
        }
    }
}

fn read_version(conn: &Connection) -> Result<Option<i64>, SchemaError> {
    let mut stmt =
        conn.prepare("SELECT value FROM schema_meta WHERE key = 'version'")?;
    match stmt.step()? {
        StepResult::Row => match stmt.column_value(0) {
            SqValue::Text(s) => Ok(s.parse().ok()),
            _ => Ok(None),
        },
        StepResult::Done => Ok(None),
    }
}

fn create_v1(conn: &Connection) -> Result<(), SchemaError> {
    conn.execute_batch(V1_SQL)?;
    Ok(())
}

const V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS accounts (
    id            TEXT PRIMARY KEY,
    display_name  TEXT NOT NULL,
    provider_kind TEXT NOT NULL,
    created_at    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS mailboxes (
    id          TEXT PRIMARY KEY,
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    name        TEXT NOT NULL,
    kind        TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_mailboxes_account ON mailboxes(account_id);

CREATE TABLE IF NOT EXISTS messages (
    id                 TEXT PRIMARY KEY,
    account_id         TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    provider_message_id TEXT,
    rfc_message_id     TEXT,
    content_digest     BLOB,
    subject            TEXT,
    sender_address     TEXT,
    received_at        INTEGER NOT NULL,
    size_bytes         INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_account_received
    ON messages(account_id, received_at DESC);
CREATE INDEX IF NOT EXISTS idx_messages_rfc_id ON messages(rfc_message_id);

CREATE TABLE IF NOT EXISTS message_headers (
    message_id  TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    name_lower  TEXT NOT NULL,
    value       TEXT NOT NULL,
    position    INTEGER NOT NULL,
    PRIMARY KEY (message_id, position)
);
CREATE INDEX IF NOT EXISTS idx_headers_by_name
    ON message_headers(name_lower);

CREATE TABLE IF NOT EXISTS mailbox_membership (
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    mailbox_id TEXT NOT NULL REFERENCES mailboxes(id) ON DELETE CASCADE,
    position   INTEGER NOT NULL,
    added_at   INTEGER NOT NULL,
    PRIMARY KEY (message_id, mailbox_id)
);
CREATE INDEX IF NOT EXISTS idx_membership_mailbox
    ON mailbox_membership(mailbox_id, position);

CREATE TABLE IF NOT EXISTS flags (
    message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    name       TEXT NOT NULL,
    PRIMARY KEY (message_id, name)
);

CREATE TABLE IF NOT EXISTS attachments (
    id             TEXT PRIMARY KEY,
    message_id     TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    filename       TEXT,
    media_type     TEXT NOT NULL,
    content_id     TEXT,
    disposition    TEXT NOT NULL,
    blob_digest    BLOB NOT NULL,
    size_bytes     INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_attachments_message ON attachments(message_id);
CREATE INDEX IF NOT EXISTS idx_attachments_digest ON attachments(blob_digest);

CREATE TABLE IF NOT EXISTS drafts (
    id          TEXT PRIMARY KEY,
    account_id  TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    subject     TEXT,
    state       TEXT NOT NULL,
    created_at  INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS submissions (
    id              TEXT PRIMARY KEY,
    draft_id        TEXT REFERENCES drafts(id) ON DELETE SET NULL,
    account_id      TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    state           TEXT NOT NULL,
    attempts        INTEGER NOT NULL DEFAULT 0,
    last_error      TEXT,
    provider_mid    TEXT,
    delivered_mid   TEXT,
    created_at      INTEGER NOT NULL,
    updated_at      INTEGER NOT NULL,
    finalized_at    INTEGER
);

CREATE TABLE IF NOT EXISTS blobs (
    digest     BLOB PRIMARY KEY,
    account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    size_bytes INTEGER NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS email_events (
    seq              INTEGER PRIMARY KEY AUTOINCREMENT,
    account_id       TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    lease_generation INTEGER NOT NULL,
    payload_kind     TEXT NOT NULL,
    payload_json     TEXT NOT NULL,
    created_at       INTEGER NOT NULL,
    ack_at           INTEGER
);
CREATE INDEX IF NOT EXISTS idx_events_account_seq
    ON email_events(account_id, seq);

CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
    subject, body,
    content='',
    tokenize='unicode61 remove_diacritics 2'
);

CREATE TABLE IF NOT EXISTS search_index_state (
    mailbox_id         TEXT PRIMARY KEY REFERENCES mailboxes(id) ON DELETE CASCADE,
    last_indexed_at    INTEGER NOT NULL,
    rebuild_requested_at INTEGER
);
"#;
