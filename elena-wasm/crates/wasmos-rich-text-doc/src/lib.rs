//! `wasmos-rich-text-doc` — DuckDB-dataset-backed reference
//! implementation of the [`wasmos:rich-text-doc`] WIT ABI.
//!
//! Peer to `wasmos-blob-store` + `wasmos-dataset-duckdb` at the
//! runtime tier — where `wasmos-blob-store` owns the Rust-side
//! counterpart to `wasmos:blob-store/blob-store` and
//! `wasmos-dataset-duckdb` owns the Rust-side counterpart to
//! `wasmos:dataset/dataset`, this crate owns the Rust-side
//! counterpart to `wasmos:rich-text-doc/rich-text-doc` plus a
//! working reference provider ([`DatasetBackedStore`]) that
//! composes on top of [`wasmos_dataset_duckdb::DuckDbDataset`].
//!
//! # Central position
//!
//! Landed as row A1 of the block-based rich-text editor plan
//! ([`docs/vela-rich-text-editor.md`]) that unblocks the CMS
//! Phase-3 rewrite (row A3) and the multi-user Notion Phase-3
//! rewrite (rows B1 + B2). The plan doc picks Lexical as the
//! JS-side editor library and designs a
//! `wasmos:rich-text-doc` WIT boundary between the editor and the
//! document persistence provider; this crate is the Phase A
//! reference for that boundary — a small, honest DuckDB adapter
//! that satisfies the [`RichTextDoc`] trait. Real consumers plug in
//! their own provider (a CRDT-native provider in Phase B, a
//! filesystem-shape reference, a remote WasmOS instance
//! federated over the wire).
//!
//! # What ships in Phase A
//!
//! - **[`DocumentMetadata`]** — Rust mirror of the WIT record.
//!   Field-for-field 1:1 with the wire shape.
//! - **[`DocError`]** — Rust mirror of the WIT variant. Every arm of
//!   the WIT enum has a variant here.
//! - **[`RichTextDoc`]** — the async trait every provider satisfies.
//!   Six store-level verbs (`list_documents`, `create_document`,
//!   `delete_document`, `document` factory) + four per-document
//!   verbs (`get_metadata`, `load`, `apply_patch`, `subscribe`)
//!   mirroring the WIT.
//! - **[`DatasetBackedStore`]** — the reference provider. Composes
//!   on top of [`wasmos_dataset_duckdb::DuckDbDataset`]; documents
//!   live as rows in the `rich_text_documents` DuckDB table.
//!   Constructor default uses the system clock + UUID v4 ids;
//!   builders pin a fixed clock ([`DatasetBackedStore::with_fixed_clock`])
//!   and swap to sequential ids ([`DatasetBackedStore::with_sequential_ids`])
//!   for deterministic tests.
//! - **[`Document`]** — the WIT `document` resource peer. Bound to
//!   a document-id at construction; every verb delegates to the
//!   parent store.
//! - **[`Subscription`]** — the WIT `subscription` resource peer.
//!   Async `next().await` returns the next patch; document
//!   deletion surfaces [`DocError::NotFound`] on the next `next`
//!   so subscribers unwind cleanly.
//!
//! # What does NOT ship in Phase A
//!
//! - **Authorization.** [`DocError::PermissionDenied`] exists in
//!   the error enum for a wrapping provider integrated with D-016
//!   / D-017 policy to propagate a denial; the reference impl
//!   trusts its caller — authorization sits at the route boundary
//!   above, same split the dataset write side + blob-store
//!   committed to.
//! - **CRDT collaboration.** A Yjs-backed provider satisfying the
//!   same trait is Phase B (row B1 of the plan doc). The reference
//!   is single-writer per document; concurrent writers race
//!   through the optimistic-concurrency check.
//! - **Version history across sessions.** The `version` counter is
//!   monotonic; the row is overwritten. Ephemeral in-editor
//!   undo/redo lives in the editor's memory only. Time-travel is a
//!   Phase C landing.
//! - **Cross-document subscriptions.** `document.subscribe` is
//!   per-document. Cross-tab document-list-changed events land as
//!   a follow-up when a demo demands them.
//!
//! [`wasmos:rich-text-doc`]: ../../../wit/deps/wasmos-rich-text-doc/rich-text-doc.wit
//! [`docs/vela-rich-text-editor.md`]: ../../../docs/vela-rich-text-editor.md

#![deny(rust_2018_idioms)]

pub mod document;
pub mod error;
pub mod store;
pub mod subscription;

pub use document::Document;
pub use error::{DocError, Result};
pub use store::{DatasetBackedStore, DocumentMetadata, MAX_DOCUMENT_ID_BYTES, MAX_TITLE_BYTES};
pub use subscription::{SubscribeMessage, Subscription, BROADCAST_CAPACITY};

use async_trait::async_trait;

/// Rust-side counterpart to `wasmos:rich-text-doc/rich-text-doc`.
/// See the module doc for the contract.
///
/// Every provider (dataset-backed reference here; a CRDT-native
/// provider in Phase B; a filesystem-shape reference; a remote
/// WasmOS instance) satisfies this trait. `Send + Sync` so a
/// caller can share one implementation across threads.
#[async_trait]
pub trait RichTextDoc: Send + Sync {
    /// Enumerate every document's metadata. Sorted by document id
    /// in ASCII byte order, ascending.
    async fn list_documents(&self) -> Result<Vec<DocumentMetadata>>;

    /// Create a new document. Provider mints a fresh id, sets
    /// `version = 0`, records creation timestamps. Fails with
    /// [`DocError::InvalidTitle`] if the title violates the format
    /// contract.
    async fn create_document(&self, title: String) -> Result<DocumentMetadata>;

    /// Remove a document. Returns [`DocError::NotFound`] if the
    /// document was not present. Every open subscription for the
    /// deleted id sees [`DocError::NotFound`] on its next `next`
    /// call.
    async fn delete_document(&self, id: String) -> Result<()>;

    /// Fetch the current metadata for `id`.
    async fn get_metadata(&self, id: String) -> Result<DocumentMetadata>;

    /// Load the current serialized state for `id`.
    async fn load(&self, id: String) -> Result<Vec<u8>>;

    /// Apply a patch to `id`. See [`Document::apply_patch`] for the
    /// full contract on `expected_version` semantics.
    async fn apply_patch(
        &self,
        id: String,
        patch: Vec<u8>,
        expected_version: Option<u64>,
    ) -> Result<u64>;

    /// Subscribe to concurrent edits on `id`.
    async fn subscribe(&self, id: String) -> Result<Subscription>;
}

#[async_trait]
impl RichTextDoc for DatasetBackedStore {
    async fn list_documents(&self) -> Result<Vec<DocumentMetadata>> {
        DatasetBackedStore::list_documents(self).await
    }

    async fn create_document(&self, title: String) -> Result<DocumentMetadata> {
        DatasetBackedStore::create_document(self, title).await
    }

    async fn delete_document(&self, id: String) -> Result<()> {
        DatasetBackedStore::delete_document(self, id).await
    }

    async fn get_metadata(&self, id: String) -> Result<DocumentMetadata> {
        self.document(id).get_metadata().await
    }

    async fn load(&self, id: String) -> Result<Vec<u8>> {
        self.document(id).load().await
    }

    async fn apply_patch(
        &self,
        id: String,
        patch: Vec<u8>,
        expected_version: Option<u64>,
    ) -> Result<u64> {
        self.document(id).apply_patch(patch, expected_version).await
    }

    async fn subscribe(&self, id: String) -> Result<Subscription> {
        // The reference does not fail-fast on subscribe against a
        // missing document — a caller can subscribe first, then
        // create the document, and the subscription will start
        // seeing patches once the document is created. This mirrors
        // the WIT contract's "constructor does NOT verify existence"
        // shape. A wrapping provider that wants fail-fast
        // subscribe-against-missing can layer a `head`-shaped probe
        // on top.
        Ok(self.document(id).subscribe())
    }
}
