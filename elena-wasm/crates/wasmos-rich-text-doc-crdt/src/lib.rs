//! `wasmos-rich-text-doc-crdt` — `wasmos:crdt`-backed provider of
//! the [`wasmos:rich-text-doc`] WIT ABI. Rust-side alternative to
//! [`wasmos_rich_text_doc::DatasetBackedStore`] — implements the
//! same [`wasmos_rich_text_doc::RichTextDoc`] trait, but delegates
//! per-document persistence to a
//! [`wasmos_crdt_provider::CrdtDocument`] handle opened through a
//! [`wasmos_crdt_registry::CrdtRegistry`].
//!
//! Row B1 of the block-based rich-text editor plan
//! ([`docs/vela-rich-text-editor.md`]). The plan doc's §Phase B
//! design call picked shape (1) — the editor keeps binding to
//! `wasmos:rich-text-doc` in both single-user and collab modes; in
//! collab mode the provider is CRDT-backed instead of
//! dataset-backed. Patches on the WIT wire are opaque `list<u8>`
//! (per A1's design commitment), and here they carry
//! `wasmos:crdt`'s framed delta bytes (`WMCRDT01`-magic +
//! provider-id + provider-native payload) — the same wire the
//! CRDT capability's `apply-delta` and `export-delta-since` speak.
//!
//! # Sibling checkout requirement
//!
//! This crate has a hard path-dep on the sibling
//! [`wasmos-crdt`](https://github.com/tegmentum/wasmos-crdt) repo.
//! From `crates/wasmos-rich-text-doc-crdt/`, three `..` traversals
//! resolve to `$HOME/git/` in the main tree or `.claude/worktrees/`
//! in a fleet worktree — mirroring the pattern
//! `wasmos-vela-substrate` uses for `wasm-continuity` and
//! `identity-passkeys` uses for `passkey-server`. Worktrees need a
//! symlink at `.claude/worktrees/wasmos-crdt` so the same path
//! resolves in both layouts. See `README.md` for the layout and
//! troubleshooting notes.
//!
//! # What ships in B1
//!
//! - **[`CrdtBackedStore`]** — the provider. Holds a
//!   [`wasmos_crdt_registry::CrdtRegistry`], a per-document
//!   [`tokio::sync::Mutex`]-wrapped
//!   [`wasmos_crdt_provider::CrdtDocument`] registry, and a
//!   per-document [`tokio::sync::broadcast`] fan-out (same shape as
//!   [`wasmos_rich_text_doc::DatasetBackedStore`]). Default
//!   provider is Loro (registered with
//!   [`wasmos_crdt_registry::RankHint::Prefer`]); constructor
//!   variants let callers register their own registry or pin a
//!   different provider via
//!   [`wasmos_crdt_types::DocConfig::provider_id`].
//!
//! - **Error mapping** — [`CrdtBackedStore`] mirrors the WIT
//!   `doc-error` variants exactly (via
//!   [`wasmos_rich_text_doc::DocError`]). The
//!   [`wasmos_crdt_types::CrdtError`] surface is projected as:
//!
//!   | `CrdtError`             | `DocError`                       |
//!   |-------------------------|----------------------------------|
//!   | `ProviderMismatch`      | `Internal("provider mismatch: {detail}")` |
//!   | `AlreadyOpen`           | `Internal(...)`                  |
//!   | `PathOutOfScope`        | `PermissionDenied(document_id)`  |
//!   | `ReadOnlyViolation`     | `Internal(...)`                  |
//!   | `MissingGrant`          | `Internal(...)`                  |
//!   | `InvalidPath`           | `Internal(...)`                  |
//!   | `InvalidDelta`          | `InvalidPatch(...)`              |
//!   | `Io`                    | `Internal(...)`                  |
//!
//!   `ProviderMismatch` and `AlreadyOpen` are the two typed errors
//!   the wasmos-crdt design (§7, §12.5) singles out — both lift to
//!   `DocError::Internal` because the WIT `doc-error` variant does
//!   not have a distinct provider-drift arm. Callers watching for
//!   provider drift specifically should inspect the string prefix
//!   `"provider mismatch: "` on the `Internal` payload.
//!
//! - **Subscription fan-out** — every accepted `apply_patch`
//!   applies the delta into the CRDT document, then computes
//!   `export_delta_since(previous_state_vector)` and broadcasts
//!   the resulting framed bytes through the per-document
//!   [`wasmos_rich_text_doc::SubscribeMessage`]-shaped channel.
//!   Subscribers receive framed bytes they can feed straight back
//!   into another peer's [`CrdtDocument::apply_delta`]. In
//!   addition, a background poll task drains
//!   [`CrdtDocument::take_pending_changes`] every 250 ms (matching
//!   the `wasmos-dataset-duckdb` cadence) so any spontaneous
//!   changes — e.g. a caller mutating the underlying document
//!   through a container handle rather than through `apply_patch`
//!   — still reach subscribers.
//!
//! - **`delete_document`** — closes the CRDT handle, aborts the
//!   poll task, and sends a
//!   [`wasmos_rich_text_doc::SubscribeMessage::Deleted`] signal to
//!   every open subscription so `next().await` lifts to
//!   [`DocError::NotFound`] and unwinds cleanly.
//!
//! # What does NOT ship in B1
//!
//! - **Cross-node peer transport.** The framed bytes callers feed
//!   into `apply_patch` come from somewhere — a sibling peer, a
//!   persistent replica, whatever the surrounding system uses for
//!   sync. This crate does not care how the bytes arrive; the
//!   transport is a separate concern (see D-013 for the
//!   grant/revocation channel and the plan doc's Phase-C
//!   discussion for the eventual per-doc peer overlay).
//! - **Cross-node `list_documents` discovery.** Enumerates only
//!   documents this store has locally opened. Discovering
//!   documents on peer nodes is a Phase-C landing.
//! - **JS-side companion.** A browser-hosted `wasmos:crdt`-backed
//!   provider requires a browser transport for the CRDT capability
//!   (probably WebRTC or WebTransport per D-010's substrate story).
//!   Deferred to a follow-up landing — the design constraint being
//!   that the JS-side shape should mirror real CRDT behaviour, not
//!   a mock that would mislead callers. `@wasmos/rich-text-doc`'s
//!   `createInMemoryDocumentStore` continues to fill the JS-side
//!   demo + test story for A2 in the meantime.
//! - **Persistence.** The CRDT document lives in memory for the
//!   store's lifetime. Snapshotting via
//!   [`CrdtDocument::export_state`] composes trivially with the
//!   `wasm-continuity` substrate ([D-010]) but is a separate
//!   landing.
//!
//! [`wasmos:rich-text-doc`]: ../../../wit/deps/wasmos-rich-text-doc/rich-text-doc.wit
//! [`docs/vela-rich-text-editor.md`]: ../../../docs/vela-rich-text-editor.md
//! [D-010]: ../../../docs/decisions.md#d-010
//! [`CrdtDocument::apply_delta`]: wasmos_crdt_provider::CrdtDocument::apply_delta

#![deny(rust_2018_idioms)]

pub mod error;
pub mod store;

pub use error::crdt_error_to_doc_error;
pub use store::{CrdtBackedStore, CrdtBackedStoreOptions};

use async_trait::async_trait;
use wasmos_rich_text_doc::{DocumentMetadata, Result, RichTextDoc, Subscription};

/// The stable provider id the plan doc's §Phase B design call
/// stamped as the collab default. Overridable per-document via
/// [`wasmos_crdt_types::DocConfig::provider_id`]; the widest
/// sub-cap coverage for a Lexical-shaped tree editor is Loro's.
pub const DEFAULT_PROVIDER_ID: &str = "loro";

/// Default poll cadence for
/// [`wasmos_crdt_provider::CrdtDocument::take_pending_changes`].
/// Matches the `wasmos-dataset-duckdb` subscribe cadence.
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 250;

#[async_trait]
impl RichTextDoc for CrdtBackedStore {
    async fn list_documents(&self) -> Result<Vec<DocumentMetadata>> {
        CrdtBackedStore::list_documents(self).await
    }

    async fn create_document(&self, title: String) -> Result<DocumentMetadata> {
        CrdtBackedStore::create_document(self, title).await
    }

    async fn delete_document(&self, id: String) -> Result<()> {
        CrdtBackedStore::delete_document(self, id).await
    }

    async fn get_metadata(&self, id: String) -> Result<DocumentMetadata> {
        CrdtBackedStore::get_metadata_of(self, &id).await
    }

    async fn load(&self, id: String) -> Result<Vec<u8>> {
        CrdtBackedStore::load_state_of(self, &id).await
    }

    async fn apply_patch(
        &self,
        id: String,
        patch: Vec<u8>,
        expected_version: Option<u64>,
    ) -> Result<u64> {
        CrdtBackedStore::apply_patch_to(self, &id, patch, expected_version).await
    }

    async fn subscribe(&self, id: String) -> Result<Subscription> {
        // Mirrors the reference impl's contract: subscribing does NOT
        // fail-fast against a missing document. A caller can
        // subscribe first, then create the document, and the
        // subscription will start seeing patches once the document
        // is created. A wrapping provider that wants fail-fast
        // subscribe-against-missing can layer a `head`-shaped probe
        // on top.
        Ok(CrdtBackedStore::subscribe_to(self, &id))
    }
}
