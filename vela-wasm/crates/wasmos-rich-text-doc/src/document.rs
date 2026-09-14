//! [`Document`] handle — the Rust-side counterpart to the WIT
//! `document` resource.
//!
//! A `Document` is bound to a single `document-id` at construction
//! time and carries no other state — every verb ([`Document::get_metadata`],
//! [`Document::load`], [`Document::apply_patch`], [`Document::subscribe`])
//! delegates to the parent [`crate::DatasetBackedStore`] via the shared
//! store handle. Constructing a `Document` does NOT probe the backing
//! store; a subsequent verb surfaces [`crate::DocError::NotFound`] if
//! the document does not exist. This mirrors the `wasmos:blob-store`
//! "keys are opaque, verbs check on use" shape.

use crate::error::Result;
use crate::store::{DatasetBackedStore, DocumentMetadata};
use crate::subscription::Subscription;

/// A live-document handle. Mirrors
/// `wasmos:rich-text-doc/rich-text-doc#document`.
///
/// Constructed via [`DatasetBackedStore::document`]. Owner drops the
/// handle to release it; there is no explicit `close` — the store's
/// internal state persists independently of any live handle.
pub struct Document {
    id: String,
    store: DatasetBackedStore,
}

impl Document {
    /// Bind a handle to `id` under `store`. Does NOT probe the
    /// backing store for existence — subsequent verbs surface
    /// [`crate::DocError::NotFound`] if the document does not exist.
    pub(crate) fn new(id: String, store: DatasetBackedStore) -> Self {
        Self { id, store }
    }

    /// The document id this handle is bound to. Convenience accessor
    /// for callers that lost the caller-side id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Fetch the current metadata. Returns
    /// [`crate::DocError::NotFound`] if the document does not exist.
    pub async fn get_metadata(&self) -> Result<DocumentMetadata> {
        self.store.get_metadata_of(&self.id).await
    }

    /// Load the current serialized state (Lexical
    /// `SerializedEditorState` JSON as UTF-8 bytes in Phase A;
    /// providers that swap encoding satisfy the same wire).
    /// Returns [`crate::DocError::NotFound`] if the document does not
    /// exist.
    pub async fn load(&self) -> Result<Vec<u8>> {
        self.store.load_state_of(&self.id).await
    }

    /// Apply a patch. If `expected_version` is `Some(v)`, the patch
    /// applies only when the store's current version equals `v`;
    /// else the store returns [`crate::DocError::Conflict`] and the
    /// caller reconciles. `None` is a force update — apply
    /// unconditionally.
    ///
    /// Returns the NEW version on success (the pre-mutation version
    /// plus one). Fans the patch through every open [`Subscription`]
    /// for this document so peer editors see the change.
    ///
    /// The patch bytes are stored as the new `serialized_state` in
    /// full. The Phase A reference does not delta-compose (the patch
    /// bytes ARE the new state, modulo the version bump); a Phase B
    /// CRDT-backed provider carrying Yjs update bytes would merge
    /// the patch into the prior snapshot before storing.
    pub async fn apply_patch(&self, patch: Vec<u8>, expected_version: Option<u64>) -> Result<u64> {
        self.store
            .apply_patch_to(&self.id, patch, expected_version)
            .await
    }

    /// Subscribe to concurrent edits on this document. Returns a
    /// [`Subscription`] handle whose `next().await` yields each
    /// accepted patch (from any writer — this writer, a peer
    /// editor). The returned handle survives past this `Document`
    /// dropping; the store's internal broadcast channel is
    /// receiver-refcounted.
    ///
    /// Unlike the WIT verb, this returns the [`Subscription`]
    /// directly (no `Result`) — subscribing NEVER fails against the
    /// reference impl; a wrapping provider that enforces per-document
    /// authorization returns `Result<Subscription, DocError>` by
    /// wrapping [`crate::RichTextDoc::subscribe`] and this call
    /// underneath.
    #[must_use]
    pub fn subscribe(&self) -> Subscription {
        self.store.subscribe_to(&self.id)
    }
}
