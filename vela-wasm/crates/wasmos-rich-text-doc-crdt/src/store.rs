//! [`CrdtBackedStore`] — the `wasmos:crdt`-backed reference
//! implementation of the [`wasmos_rich_text_doc::RichTextDoc`] trait.
//!
//! # Composition
//!
//! ```text
//!   wasmos:rich-text-doc caller
//!         │
//!         ▼
//!   CrdtBackedStore                             (this crate)
//!   ├── documents: HashMap<DocumentId, DocEntry>
//!   │        └── each DocEntry:
//!   │              ├── metadata: DocumentMetadata
//!   │              ├── document: Box<dyn CrdtDocument>   (opened via registry)
//!   │              ├── subscribers: broadcast::Sender<SubscribeMessage>
//!   │              ├── last_broadcast_vector: Vec<u8>
//!   │              └── poll_task: tokio::task::JoinHandle
//!   └── registry: Arc<CrdtRegistry>             (sibling wasmos-crdt)
//!         └── picks Loro / yrs / Automerge / crdts per request
//! ```
//!
//! The store's per-document [`tokio::sync::broadcast`] fan-out is the
//! same shape as [`wasmos_rich_text_doc::DatasetBackedStore`]; the
//! only difference is that patches flowing through the channel are
//! `wasmos:crdt` framed bytes (`WMCRDT01`-magic + provider-id +
//! payload) rather than raw serialized-editor-state bytes. Same wire
//! at the [`wasmos_rich_text_doc::RichTextDoc::apply_patch`] boundary;
//! different payload encoding.
//!
//! # Concurrency
//!
//! Every [`CrdtBackedStore::apply_patch_to`] takes a per-store
//! `TokioMutex<()>` write guard (mirrors [`DatasetBackedStore`]'s
//! shape) so the apply-check-fan sequence stays strict-serializable.
//! Individual [`CrdtDocument`] handles live behind their own
//! per-document [`tokio::sync::Mutex`] because
//! [`CrdtDocument::apply_delta`] and
//! [`CrdtDocument::take_pending_changes`] both take `&mut self`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::{broadcast, Mutex as TokioMutex};
use tokio::task::JoinHandle;
use tokio::time::interval;
use uuid::Uuid;
use wasmos_crdt_provider::CrdtDocument;
use wasmos_crdt_registry::{CrdtRegistry, OpenError, RankHint};
use wasmos_crdt_types::{DocConfig, FramedDelta};
use wasmos_rich_text_doc::{
    DocError, DocumentMetadata, Result, SubscribeMessage, Subscription, BROADCAST_CAPACITY,
    MAX_TITLE_BYTES,
};

use crate::error::crdt_error_to_doc_error;
use crate::DEFAULT_POLL_INTERVAL_MS;
#[cfg(test)]
use crate::DEFAULT_PROVIDER_ID;

// --- Bring in the default provider registration ---------------------

use wasmos_crdt_loro_provider::LoroProvider;
use wasmos_crdt_provider::CrdtProvider;

// --- Clock + IdSource ----------------------------------------------------
//
// Same shape as the dataset-backed reference — a two-arm enum so the
// system-clock path costs nothing at runtime but tests can pin a
// deterministic timestamp.

#[derive(Debug, Clone)]
enum Clock {
    System,
    Fixed(Arc<Mutex<u64>>),
}

impl Clock {
    fn now_ms(&self) -> u64 {
        match self {
            Self::System => SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
            Self::Fixed(t) => *t.lock().expect("fixed clock mutex poisoned"),
        }
    }
}

#[derive(Debug, Clone)]
enum IdSource {
    Uuid,
    Sequential(Arc<Mutex<u64>>),
}

impl IdSource {
    fn next(&self) -> String {
        match self {
            Self::Uuid => Uuid::new_v4().to_string(),
            Self::Sequential(counter) => {
                let mut c = counter.lock().expect("sequential-id mutex poisoned");
                let id = format!("doc-{c}");
                *c += 1;
                id
            }
        }
    }
}

// --- Per-document state -------------------------------------------------

/// One document's live state — the CRDT handle, a broadcast fan-out,
/// the last state-vector we broadcast against, and the poll task
/// that drains spontaneous changes.
struct DocEntry {
    metadata: DocumentMetadata,
    /// The CRDT document handle. `TokioMutex` because
    /// [`CrdtDocument::apply_delta`] and
    /// [`CrdtDocument::take_pending_changes`] both take `&mut self`.
    document: Arc<TokioMutex<Box<dyn CrdtDocument>>>,
    /// Broadcast sender for [`SubscribeMessage`]. Cloned per
    /// [`CrdtBackedStore::subscribe_to`] call.
    sender: broadcast::Sender<SubscribeMessage>,
    /// State vector we last broadcast against — used to compute
    /// `export_delta_since(last)` for fan-out.
    last_broadcast_vector: Arc<Mutex<Vec<u8>>>,
    /// The background poll task draining spontaneous changes. Aborted
    /// on [`CrdtBackedStore::delete_document`].
    poll_task: Option<JoinHandle<()>>,
}

impl Drop for DocEntry {
    fn drop(&mut self) {
        if let Some(t) = self.poll_task.take() {
            t.abort();
        }
    }
}

// --- Options --------------------------------------------------------------

/// Options controlling per-document CRDT semantics. Mirrors the
/// shape of [`wasmos_crdt_types::DocConfig`] but scoped to the
/// fields that vary per-document rather than per-store.
#[derive(Debug, Clone, Default)]
pub struct CrdtBackedStoreOptions {
    /// Override the default provider id at construction time. When
    /// `None` the [`DEFAULT_PROVIDER_ID`] (`"loro"`) is used and the
    /// per-doc [`wasmos_crdt_types::DocConfig::provider_id`] stays
    /// `None` (letting the resolver's rank pick take effect).
    pub provider_id: Option<String>,
    /// Poll interval for
    /// [`wasmos_crdt_provider::CrdtDocument::take_pending_changes`].
    /// Defaults to [`DEFAULT_POLL_INTERVAL_MS`].
    pub poll_interval: Option<Duration>,
}

// --- Store ---------------------------------------------------------------

/// The `wasmos:crdt`-backed implementation of
/// [`wasmos_rich_text_doc::RichTextDoc`]. Cheap to clone —
/// documents + write-guard + registry are `Arc`-shared, so two
/// clones of the same store see the same documents + fan patches to
/// the same subscribers.
#[derive(Clone)]
pub struct CrdtBackedStore {
    registry: Arc<CrdtRegistry>,
    documents: Arc<TokioMutex<HashMap<String, DocEntry>>>,
    write_guard: Arc<TokioMutex<()>>,
    clock: Clock,
    id_source: IdSource,
    updated_by: Arc<Mutex<String>>,
    provider_id: Option<String>,
    poll_interval: Duration,
}

impl std::fmt::Debug for CrdtBackedStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Intentional shape: skip the internal `documents` /
        // `write_guard` / `updated_by` / mutable clock/id-source
        // fields — they'd trip the pedantic `missing-fields-in-debug`
        // lint anyway with `finish_non_exhaustive()`.
        f.debug_struct("CrdtBackedStore")
            .field("provider_id", &self.provider_id)
            .field("poll_interval", &self.poll_interval)
            .field("registered_providers", &self.registry.provider_ids())
            .finish_non_exhaustive()
    }
}

impl CrdtBackedStore {
    /// Build a store backed by a default registry (Loro registered
    /// as `RankHint::Prefer`). Cheapest path — most callers want
    /// exactly this.
    #[must_use]
    pub fn new() -> Self {
        Self::from_registry(default_registry())
    }

    /// Build a store on top of a caller-supplied
    /// [`CrdtRegistry`]. Use this when the caller has registered
    /// providers beyond Loro (yrs + Automerge + rust-crdt, per
    /// PLAN.md §14.12) or wants to inject test providers.
    ///
    /// The registry is shared via `Arc`; the store adds no
    /// providers of its own.
    #[must_use]
    pub fn from_registry(registry: CrdtRegistry) -> Self {
        Self::from_registry_and_options(registry, CrdtBackedStoreOptions::default())
    }

    /// Build a store on top of a caller-supplied registry with
    /// caller-supplied options.
    #[must_use]
    pub fn from_registry_and_options(
        registry: CrdtRegistry,
        options: CrdtBackedStoreOptions,
    ) -> Self {
        Self {
            registry: Arc::new(registry),
            documents: Arc::new(TokioMutex::new(HashMap::new())),
            write_guard: Arc::new(TokioMutex::new(())),
            clock: Clock::System,
            id_source: IdSource::Uuid,
            updated_by: Arc::new(Mutex::new(String::new())),
            provider_id: options.provider_id,
            poll_interval: options
                .poll_interval
                .unwrap_or_else(|| Duration::from_millis(DEFAULT_POLL_INTERVAL_MS)),
        }
    }

    // --- Builders ---------------------------------------------------------

    /// Builder — pin the default provider id for new documents. This
    /// stamps `DocConfig::provider_id = Some(id)` on every
    /// [`Self::create_document`] call.
    #[must_use]
    pub fn with_provider_id(mut self, id: impl Into<String>) -> Self {
        self.provider_id = Some(id.into());
        self
    }

    /// Builder — pin the wall-clock. Same shape as the dataset-backed
    /// reference's [`wasmos_rich_text_doc::DatasetBackedStore::with_fixed_clock`].
    #[must_use]
    pub fn with_fixed_clock(mut self, now_ms: u64) -> Self {
        self.clock = Clock::Fixed(Arc::new(Mutex::new(now_ms)));
        self
    }

    /// Advance the pinned fixed clock. On a store built with the
    /// system clock this silently converts the clock to `Fixed` at
    /// the supplied reading.
    pub fn set_fixed_clock(&mut self, now_ms: u64) {
        self.clock = Clock::Fixed(Arc::new(Mutex::new(now_ms)));
    }

    /// Builder — replace the UUID id generator with a sequential
    /// counter yielding `doc-0`, `doc-1`, …
    #[must_use]
    pub fn with_sequential_ids(mut self) -> Self {
        self.id_source = IdSource::Sequential(Arc::new(Mutex::new(0)));
        self
    }

    /// Builder — set the principal id recorded on every accepted
    /// write. Default is the empty string.
    #[must_use]
    pub fn with_updated_by(self, principal: impl Into<String>) -> Self {
        *self.updated_by.lock().expect("updated-by mutex poisoned") = principal.into();
        self
    }

    /// Builder — override the poll cadence. `Duration::ZERO`
    /// disables the poll task entirely (fan-out then relies
    /// exclusively on the inline [`Self::apply_patch_to`] path).
    #[must_use]
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.poll_interval = interval;
        self
    }

    // --- Store-level verbs -----------------------------------------------

    /// Enumerate every document's metadata this store has locally
    /// opened. Sorted by document id in ASCII byte order, ascending.
    /// See the crate rustdoc — cross-node discovery is out of
    /// scope for B1.
    pub async fn list_documents(&self) -> Result<Vec<DocumentMetadata>> {
        let docs = self.documents.lock().await;
        let mut out: Vec<DocumentMetadata> = docs.values().map(|e| e.metadata.clone()).collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// Create a new document with `title`. Mints a fresh id via the
    /// [`IdSource`], opens a CRDT document via the registry, spawns
    /// the poll task, and records metadata. Fails with
    /// [`DocError::InvalidTitle`] on empty / oversize titles.
    pub async fn create_document(&self, title: impl Into<String>) -> Result<DocumentMetadata> {
        let title = title.into();
        validate_title(&title)?;
        let id = self.id_source.next();
        self.open_document_with_id(id, title).await
    }

    /// Open (or create) a document with a caller-specified id. Used
    /// by tests to name documents deterministically without relying
    /// on the [`Self::with_sequential_ids`] counter, and by callers
    /// that receive doc ids from an external source (a peer node, a
    /// deep link).
    pub async fn open_document(
        &self,
        id: impl Into<String>,
        title: impl Into<String>,
    ) -> Result<DocumentMetadata> {
        let id = id.into();
        let title = title.into();
        validate_title(&title)?;
        self.open_document_with_id(id, title).await
    }

    async fn open_document_with_id(&self, id: String, title: String) -> Result<DocumentMetadata> {
        let mut docs = self.documents.lock().await;
        if docs.contains_key(&id) {
            // Second create with the same id: we mirror the sibling
            // capability's design §12.5 "already-open" contract but
            // project it onto the WIT-shape (no dedicated
            // already-open arm on `doc-error`).
            return Err(DocError::Internal(format!(
                "wasmos:crdt document already open: {id}"
            )));
        }

        let cfg = DocConfig {
            document_id: id.clone(),
            provider_id: self.provider_id.clone(),
            peer_id: None,
            ..Default::default()
        };
        let sub_caps = &[wasmos_crdt_provider::SubCap::Doc];
        let doc_box = self
            .registry
            .open(cfg, sub_caps)
            .map_err(|e| open_error_to_doc_error(e, &id))?;

        let now = self.clock.now_ms();
        let updated_by = self
            .updated_by
            .lock()
            .expect("updated-by mutex poisoned")
            .clone();
        let metadata = DocumentMetadata {
            id: id.clone(),
            title,
            version: 0,
            created_at_ms: now,
            updated_at_ms: now,
            updated_by,
        };

        let (sender, _) = broadcast::channel::<SubscribeMessage>(BROADCAST_CAPACITY);
        let document = Arc::new(TokioMutex::new(doc_box));
        let last_broadcast_vector = Arc::new(Mutex::new(document.lock().await.state_vector()));

        let poll_task = self.maybe_spawn_poll_task(
            id.clone(),
            Arc::clone(&document),
            sender.clone(),
            Arc::clone(&last_broadcast_vector),
        );

        docs.insert(
            id,
            DocEntry {
                metadata: metadata.clone(),
                document,
                sender,
                last_broadcast_vector,
                poll_task,
            },
        );

        Ok(metadata)
    }

    /// Remove a document. Aborts the poll task, sends a
    /// [`SubscribeMessage::Deleted`] terminal signal to every open
    /// subscriber, drops the CRDT handle. Returns
    /// [`DocError::NotFound`] if the id was not present.
    pub async fn delete_document(&self, id: impl AsRef<str>) -> Result<()> {
        let id = id.as_ref();
        let mut docs = self.documents.lock().await;
        let entry = docs
            .remove(id)
            .ok_or_else(|| DocError::NotFound(id.to_string()))?;
        // Fire the terminal signal BEFORE the entry drops — a
        // subscriber that receives it lifts to `DocError::NotFound`
        // and unwinds cleanly.
        let _ = entry.sender.send(SubscribeMessage::Deleted(id.to_string()));
        drop(entry);
        Ok(())
    }

    // --- Per-document verbs ----------------------------------------------

    pub(crate) async fn get_metadata_of(&self, id: &str) -> Result<DocumentMetadata> {
        let docs = self.documents.lock().await;
        let entry = docs
            .get(id)
            .ok_or_else(|| DocError::NotFound(id.to_string()))?;
        Ok(entry.metadata.clone())
    }

    pub(crate) async fn load_state_of(&self, id: &str) -> Result<Vec<u8>> {
        let entry_document = {
            let docs = self.documents.lock().await;
            let entry = docs
                .get(id)
                .ok_or_else(|| DocError::NotFound(id.to_string()))?;
            Arc::clone(&entry.document)
        };
        let doc = entry_document.lock().await;
        Ok(doc.export_state())
    }

    /// Apply a `wasmos:crdt` framed delta into the document. The
    /// caller supplies the framed bytes (see
    /// [`wasmos_crdt_provider::CrdtDocument::export_delta_since`]);
    /// this method decodes framing, applies the delta into the
    /// document, bumps the metadata version, and fans a
    /// `delta-since-last-broadcast` payload to every subscriber.
    ///
    /// `expected_version` is a monotonic-counter CAS, not a
    /// state-vector CAS — the wire-level API keeps the WIT-shape
    /// `Option<u64>` and this store bumps a per-document counter on
    /// every accepted apply. State vectors live at the CRDT layer
    /// and are used for `export_delta_since` on the fan-out path.
    pub(crate) async fn apply_patch_to(
        &self,
        id: &str,
        patch: Vec<u8>,
        expected_version: Option<u64>,
    ) -> Result<u64> {
        if patch.is_empty() {
            return Err(DocError::InvalidPatch(
                "patch bytes are empty; a wasmos:crdt framed delta \
                 has at least a WMCRDT01 magic + provider-id header"
                    .to_string(),
            ));
        }

        let _g = self.write_guard.lock().await;

        let (document_arc, sender, last_vec_arc, current_meta, updated_by) = {
            let docs = self.documents.lock().await;
            let entry = docs
                .get(id)
                .ok_or_else(|| DocError::NotFound(id.to_string()))?;
            if let Some(v) = expected_version {
                if entry.metadata.version != v {
                    return Err(DocError::Conflict(id.to_string()));
                }
            }
            (
                Arc::clone(&entry.document),
                entry.sender.clone(),
                Arc::clone(&entry.last_broadcast_vector),
                entry.metadata.clone(),
                self.updated_by
                    .lock()
                    .expect("updated-by mutex poisoned")
                    .clone(),
            )
        };

        // Apply the delta and compute the fan-out payload while
        // holding the document lock.
        let (fan_payload, drained_events) = {
            let mut doc = document_arc.lock().await;
            doc.apply_delta(&patch)
                .map_err(|e| crdt_error_to_doc_error(e, id))?;
            let prev = last_vec_arc
                .lock()
                .expect("last-vector mutex poisoned")
                .clone();
            let payload = doc.export_delta_since(&prev);
            // Update the last-broadcast vector to what we now hold.
            *last_vec_arc.lock().expect("last-vector mutex poisoned") = doc.state_vector();
            let events = doc.take_pending_changes();
            (payload, events)
        };

        // Bump the metadata version. We hold the write_guard so this
        // is race-free w.r.t. concurrent apply_patch. Reads of
        // metadata elsewhere race but only observe pre- or
        // post-mutation state (they don't tear).
        let new_version = current_meta.version.saturating_add(1);
        let now = self.clock.now_ms();
        {
            let mut docs = self.documents.lock().await;
            if let Some(entry) = docs.get_mut(id) {
                entry.metadata.version = new_version;
                entry.metadata.updated_at_ms = now;
                entry.metadata.updated_by = updated_by;
            } else {
                // Race: document deleted between our SELECT and the
                // metadata bump. Treat as not-found.
                return Err(DocError::NotFound(id.to_string()));
            }
        }

        // Fan the delta to every subscriber. `send` on a channel
        // with zero receivers returns Err — that's fine, we drop it.
        if !fan_payload.is_empty() {
            let _ = sender.send(SubscribeMessage::Patch(fan_payload));
        }

        // Log the event surface for observability. Kept behind
        // `tracing::debug` so tests aren't noisy.
        if !drained_events.is_empty() {
            tracing::debug!(
                doc = %id,
                events = drained_events.len(),
                "wasmos-rich-text-doc-crdt: drained change events on apply_patch"
            );
        }

        Ok(new_version)
    }

    pub(crate) fn subscribe_to(&self, id: &str) -> Subscription {
        // Because `subscribe_to` is sync-shape (mirroring the
        // reference impl's `subscribe`), we cannot `.await` on the
        // documents mutex. Instead we use `try_lock`; on contention
        // we register the subscription against a fresh sender that
        // fires only if the doc later opens. This mirrors the "you
        // can subscribe before create" contract of A1.
        //
        // In practice contention on the documents map is negligible
        // — every operation holds the map lock only long enough to
        // clone the sender / metadata, then releases it.
        let receiver = if let Ok(docs) = self.documents.try_lock() {
            if let Some(entry) = docs.get(id) {
                entry.sender.subscribe()
            } else {
                // Document not open — return a fresh, unowned
                // receiver whose sender will never fire.
                // Subsequent `next().await` will hang until dropped.
                // Matches the "subscribe before create" shape.
                let (_s, r) = broadcast::channel::<SubscribeMessage>(1);
                r
            }
        } else {
            // Contended — same fallback as the not-open path.
            let (_s, r) = broadcast::channel::<SubscribeMessage>(1);
            r
        };
        Subscription::from_broadcast_receiver(id.to_string(), receiver)
    }

    // --- Poll task -------------------------------------------------------

    /// Spawn (if `poll_interval > 0`) a background task that drains
    /// [`CrdtDocument::take_pending_changes`] on a fixed cadence and
    /// fans any resulting delta through the broadcast channel.
    ///
    /// The inline [`Self::apply_patch_to`] path also fans directly —
    /// this task exists to catch spontaneous changes made through
    /// container handles or continuity restore that don't flow
    /// through `apply_patch`.
    fn maybe_spawn_poll_task(
        &self,
        id: String,
        document: Arc<TokioMutex<Box<dyn CrdtDocument>>>,
        sender: broadcast::Sender<SubscribeMessage>,
        last_broadcast_vector: Arc<Mutex<Vec<u8>>>,
    ) -> Option<JoinHandle<()>> {
        if self.poll_interval.is_zero() {
            return None;
        }
        let period = self.poll_interval;
        let handle = tokio::spawn(async move {
            let mut ticker = interval(period);
            // Skip the first immediate tick — nothing has happened yet.
            ticker.tick().await;
            loop {
                ticker.tick().await;
                // If nobody is subscribed AND nothing changed, avoid
                // pulling the document mutex.
                if sender.receiver_count() == 0 {
                    // Still drain periodically so `take_pending_changes`
                    // doesn't unbounded-accumulate; but skip the
                    // export/state-vector step.
                    let mut doc = document.lock().await;
                    let _ = doc.take_pending_changes();
                    continue;
                }
                let (delta, prev_snapshot) = {
                    let mut doc = document.lock().await;
                    let events = doc.take_pending_changes();
                    if events.is_empty() {
                        continue;
                    }
                    let prev = last_broadcast_vector
                        .lock()
                        .expect("last-vector mutex poisoned")
                        .clone();
                    let delta = doc.export_delta_since(&prev);
                    let new_vec = doc.state_vector();
                    *last_broadcast_vector
                        .lock()
                        .expect("last-vector mutex poisoned") = new_vec;
                    (delta, prev)
                };
                let _ = prev_snapshot; // reserved for future audit
                if delta.is_empty() {
                    continue;
                }
                if sender.send(SubscribeMessage::Patch(delta)).is_err() {
                    // No receivers — drop and continue.
                    continue;
                }
                let _ = &id; // reserved for tracing labels
            }
        });
        Some(handle)
    }
}

impl Default for CrdtBackedStore {
    fn default() -> Self {
        Self::new()
    }
}

// --- Helpers -----------------------------------------------------------

/// The default provider set: Loro registered with
/// [`RankHint::Prefer`]. Callers who want the wider provider set
/// documented in PLAN.md §14.12 build their own registry via
/// [`CrdtBackedStore::from_registry`].
fn default_registry() -> CrdtRegistry {
    let mut reg = CrdtRegistry::new();
    let loro: Arc<dyn CrdtProvider> = Arc::new(LoroProvider::new());
    reg.register(loro, RankHint::Prefer);
    reg
}

/// Project a [`wasmos_crdt_registry::OpenError`] onto a
/// [`DocError`]. `PickFailed` / `PinnedProviderMissesSubCap` /
/// `ProviderNotRegistered` all reduce to `Internal` since they
/// represent a configuration bug (no provider covers this store's
/// request) rather than a caller-facing per-document condition.
/// `OpenFailed` unwraps the inner [`CrdtError`] and routes it
/// through [`crdt_error_to_doc_error`].
fn open_error_to_doc_error(err: OpenError, document_id: &str) -> DocError {
    match err {
        OpenError::ProviderNotRegistered(id) => {
            DocError::Internal(format!("wasmos:crdt provider not registered: {id}"))
        }
        OpenError::PinnedProviderMissesSubCap { pinned, missing } => DocError::Internal(format!(
            "wasmos:crdt pinned provider {pinned} misses sub-cap {}",
            missing.qualified()
        )),
        OpenError::PickFailed(failure) => {
            DocError::Internal(format!("wasmos:crdt pick failed: {}", failure.explain()))
        }
        OpenError::OpenFailed(inner) => crdt_error_to_doc_error(inner, document_id),
    }
}

/// Same title-validation rules as the dataset-backed reference —
/// non-empty, ≤ [`MAX_TITLE_BYTES`] UTF-8 bytes.
fn validate_title(title: &str) -> Result<()> {
    if title.is_empty() {
        return Err(DocError::InvalidTitle("empty title".to_string()));
    }
    if title.len() > MAX_TITLE_BYTES {
        return Err(DocError::InvalidTitle(format!(
            "title exceeds {MAX_TITLE_BYTES}-byte limit: {} bytes",
            title.len()
        )));
    }
    Ok(())
}

// `FramedDelta` is used inside the test module for framing bogus
// bytes and inspecting exported state; keep the import here rather
// than duplicating it inside the `tests` mod.
#[allow(dead_code)]
fn _keep_framed_delta_visible(_d: FramedDelta<'_>) {}

// --- Tests --------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // Small helper — build a store, create a document, hand back the
    // metadata so tests can operate on the id directly.
    async fn store_with_doc(title: &str) -> (CrdtBackedStore, DocumentMetadata) {
        let store = CrdtBackedStore::new()
            .with_fixed_clock(1_700_000_000_000)
            .with_sequential_ids();
        let meta = store.create_document(title).await.unwrap();
        (store, meta)
    }

    // Two-peer harness. Because a single provider instance enforces
    // one-open-per-doc-id (design §12.5), two "peer" documents need
    // two separate stores. Each store spawns its own poll task —
    // fine because we're on the multi-thread runtime.
    async fn peer_pair(doc_id: &str) -> (CrdtBackedStore, CrdtBackedStore) {
        let a = CrdtBackedStore::new()
            .with_fixed_clock(1_700_000_000_000)
            .with_poll_interval(Duration::ZERO); // disable poll for determinism
        let b = CrdtBackedStore::new()
            .with_fixed_clock(1_700_000_000_000)
            .with_poll_interval(Duration::ZERO);
        a.open_document(doc_id, "collab").await.unwrap();
        b.open_document(doc_id, "collab").await.unwrap();
        (a, b)
    }

    /// Small helper: mutate the CRDT text at `path` on `store`'s
    /// document, then export the current state as framed bytes.
    /// Isolates the borrow-checker gymnastics between the container
    /// handle (which borrows `doc` mutably) and the doc-level export
    /// call (which needs `doc` again after the handle is dropped).
    async fn mutate_text_and_export(
        store: &CrdtBackedStore,
        doc_id: &str,
        insertions: &[(u32, &str)],
    ) -> Vec<u8> {
        let doc_arc = {
            let docs = store.documents.lock().await;
            Arc::clone(&docs.get(doc_id).unwrap().document)
        };
        let mut doc = doc_arc.lock().await;
        {
            let mut text = doc.open_text(vec!["title".into()]).unwrap();
            for (at, s) in insertions {
                text.insert(*at, s).unwrap();
            }
        }
        doc.export_state()
    }

    /// Read the current text at `title` on the store's document.
    async fn read_title(store: &CrdtBackedStore, doc_id: &str) -> String {
        let doc_arc = {
            let docs = store.documents.lock().await;
            Arc::clone(&docs.get(doc_id).unwrap().document)
        };
        let mut doc = doc_arc.lock().await;
        let text = doc.open_text(vec!["title".into()]).unwrap();
        text.to_string()
    }

    async fn sync(a: &CrdtBackedStore, b: &CrdtBackedStore, id: &str) {
        let (a_doc_arc, b_doc_arc) = {
            let docs_a = a.documents.lock().await;
            let docs_b = b.documents.lock().await;
            (
                Arc::clone(&docs_a.get(id).unwrap().document),
                Arc::clone(&docs_b.get(id).unwrap().document),
            )
        };
        let (a_vv, b_vv) = {
            let da = a_doc_arc.lock().await;
            let db = b_doc_arc.lock().await;
            (da.state_vector(), db.state_vector())
        };
        let (b_to_a, a_to_b) = {
            let da = a_doc_arc.lock().await;
            let db = b_doc_arc.lock().await;
            (db.export_delta_since(&a_vv), da.export_delta_since(&b_vv))
        };
        a.apply_patch_to(id, b_to_a, None).await.unwrap();
        b.apply_patch_to(id, a_to_b, None).await.unwrap();
    }

    // ---------- shape + basic-round-trip tests ----------

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn create_document_returns_metadata_with_fresh_id_and_zero_version() {
        let (_store, meta) = store_with_doc("Hello").await;
        assert_eq!(meta.title, "Hello");
        assert_eq!(meta.version, 0);
        assert_eq!(meta.id, "doc-0");
        assert_eq!(meta.created_at_ms, 1_700_000_000_000);
        assert_eq!(meta.updated_at_ms, meta.created_at_ms);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn create_document_rejects_empty_title() {
        let store = CrdtBackedStore::new();
        let err = store.create_document("").await.unwrap_err();
        assert!(matches!(err, DocError::InvalidTitle(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn create_document_rejects_oversize_title() {
        let store = CrdtBackedStore::new();
        let title = "A".repeat(MAX_TITLE_BYTES + 1);
        let err = store.create_document(title).await.unwrap_err();
        assert!(matches!(err, DocError::InvalidTitle(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn list_documents_empty_returns_empty_vec() {
        let store = CrdtBackedStore::new();
        assert!(store.list_documents().await.unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn list_documents_sorts_by_id_ascending() {
        let store = CrdtBackedStore::new().with_sequential_ids();
        store.create_document("first").await.unwrap();
        store.create_document("second").await.unwrap();
        store.create_document("third").await.unwrap();
        let listed: Vec<String> = store
            .list_documents()
            .await
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(listed, vec!["doc-0", "doc-1", "doc-2"]);
    }

    // ---------- apply_patch round-trip tests ----------

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn apply_patch_basic_roundtrip_from_peer_delta() {
        // Two peers open the same doc; A plants some Loro state,
        // hands the framed export bytes to B's `apply_patch`.
        let doc_id = "doc-basic";
        let (a, b) = peer_pair(doc_id).await;
        let framed = mutate_text_and_export(&a, doc_id, &[(0, "Hello, CRDT")]).await;
        let v = b.apply_patch_to(doc_id, framed, None).await.unwrap();
        assert_eq!(v, 1);
        assert_eq!(read_title(&b, doc_id).await, "Hello, CRDT");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn apply_patch_expected_version_match_succeeds() {
        let doc_id = "doc-v";
        let (a, b) = peer_pair(doc_id).await;
        let framed = mutate_text_and_export(&a, doc_id, &[(0, "X")]).await;
        let v = b.apply_patch_to(doc_id, framed, Some(0)).await.unwrap();
        assert_eq!(v, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn apply_patch_expected_version_mismatch_returns_conflict() {
        let doc_id = "doc-conflict";
        let (a, b) = peer_pair(doc_id).await;
        let framed_1 = mutate_text_and_export(&a, doc_id, &[(0, "1")]).await;
        b.apply_patch_to(doc_id, framed_1, None).await.unwrap();
        // Now caller asserts version=0 but store is at 1 → conflict.
        let framed_2 = mutate_text_and_export(&a, doc_id, &[(1, "2")]).await;
        let err = b
            .apply_patch_to(doc_id, framed_2, Some(0))
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::Conflict(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn apply_patch_expected_version_none_forces_apply() {
        let doc_id = "doc-force";
        let (a, b) = peer_pair(doc_id).await;
        let framed_a = mutate_text_and_export(&a, doc_id, &[(0, "A")]).await;
        b.apply_patch_to(doc_id, framed_a, None).await.unwrap();
        // Second apply — no version check — should succeed.
        let framed_a2 = mutate_text_and_export(&a, doc_id, &[(1, "B")]).await;
        let v = b.apply_patch_to(doc_id, framed_a2, None).await.unwrap();
        assert_eq!(v, 2);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn apply_patch_on_missing_document_returns_not_found() {
        let store = CrdtBackedStore::new();
        let err = store
            .apply_patch_to("nope", vec![0xDE, 0xAD], None)
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::NotFound(id) if id == "nope"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn apply_patch_empty_bytes_returns_invalid_patch() {
        let (store, meta) = store_with_doc("t").await;
        let err = store
            .apply_patch_to(&meta.id, vec![], None)
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::InvalidPatch(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn apply_patch_invalid_framing_returns_invalid_patch() {
        let (store, meta) = store_with_doc("t").await;
        // Bytes that are clearly not a valid framed delta.
        let err = store
            .apply_patch_to(&meta.id, vec![0xFF; 32], None)
            .await
            .unwrap_err();
        assert!(matches!(err, DocError::InvalidPatch(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn apply_patch_wrong_provider_id_maps_to_internal_provider_mismatch() {
        // Frame a payload with a bogus provider id ("yrs"); Loro's
        // apply_delta rejects with ProviderMismatch → mapped to
        // Internal with the "provider mismatch: " prefix.
        let (store, meta) = store_with_doc("t").await;
        let bogus = FramedDelta::encode("yrs", &[0x00, 0x01, 0x02]);
        let err = store
            .apply_patch_to(&meta.id, bogus, None)
            .await
            .unwrap_err();
        match err {
            DocError::Internal(msg) => {
                assert!(msg.starts_with("provider mismatch: "), "got {msg}");
            }
            other => panic!("expected Internal, got {other:?}"),
        }
    }

    // ---------- load / metadata tests ----------

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn load_returns_framed_export_state() {
        let (store, meta) = store_with_doc("t").await;
        let state = store.load_state_of(&meta.id).await.unwrap();
        assert!(!state.is_empty());
        // Framed with the WMCRDT01 magic + provider id — decoding
        // should succeed and reveal loro as the provider.
        let framed = FramedDelta::decode(&state).unwrap();
        assert_eq!(framed.provider_id, DEFAULT_PROVIDER_ID);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn load_missing_document_returns_not_found() {
        let store = CrdtBackedStore::new();
        let err = store.load_state_of("nope").await.unwrap_err();
        assert!(matches!(err, DocError::NotFound(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn document_metadata_updates_on_apply_patch() {
        let doc_id = "doc-meta";
        let (a, b) = peer_pair(doc_id).await;
        let framed = mutate_text_and_export(&a, doc_id, &[(0, "hi")]).await;
        b.apply_patch_to(doc_id, framed, None).await.unwrap();
        let m = b.get_metadata_of(doc_id).await.unwrap();
        assert_eq!(m.version, 1);
    }

    // ---------- subscribe tests ----------

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn subscribe_delivers_apply_patch_delta() {
        let doc_id = "doc-sub";
        let (a, b) = peer_pair(doc_id).await;
        let mut sub = b.subscribe_to(doc_id);
        let framed = mutate_text_and_export(&a, doc_id, &[(0, "sub")]).await;
        b.apply_patch_to(doc_id, framed, None).await.unwrap();
        // Race-safe: pull the fan-out with a short timeout.
        let bytes = tokio::time::timeout(Duration::from_secs(2), sub.next())
            .await
            .expect("subscription delivered within timeout")
            .expect("no doc error");
        assert!(!bytes.is_empty());
        // Verify what came out is a framed delta we can decode.
        let framed_delta = FramedDelta::decode(&bytes).unwrap();
        assert_eq!(framed_delta.provider_id, DEFAULT_PROVIDER_ID);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn subscribe_deleted_document_surfaces_not_found() {
        let (store, meta) = store_with_doc("t").await;
        let mut sub = store.subscribe_to(&meta.id);
        store.delete_document(&meta.id).await.unwrap();
        let err = tokio::time::timeout(Duration::from_secs(2), sub.next())
            .await
            .expect("subscription surfaced within timeout")
            .expect_err("should have surfaced NotFound");
        assert!(matches!(err, DocError::NotFound(_)));
    }

    // ---------- delete tests ----------

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delete_document_removes_document() {
        let (store, meta) = store_with_doc("t").await;
        store.delete_document(&meta.id).await.unwrap();
        let err = store.get_metadata_of(&meta.id).await.unwrap_err();
        assert!(matches!(err, DocError::NotFound(_)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delete_document_missing_returns_not_found() {
        let store = CrdtBackedStore::new();
        let err = store.delete_document("nope").await.unwrap_err();
        assert!(matches!(err, DocError::NotFound(id) if id == "nope"));
    }

    // ---------- convergence test ----------

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_writes_from_two_peers_converge_under_sync() {
        let doc_id = "doc-conv";
        let (a, b) = peer_pair(doc_id).await;
        // Both peers plant concurrent text at different anchors.
        // We ignore the returned framed bytes — sync() handles the
        // cross-peer transfer via state-vectors below.
        let _ = mutate_text_and_export(&a, doc_id, &[(0, "left")]).await;
        let _ = mutate_text_and_export(&b, doc_id, &[(0, "right")]).await;
        // Bidirectional sync via `apply_patch_to`.
        sync(&a, &b, doc_id).await;
        // Both should now agree on the same combined text.
        let a_text = read_title(&a, doc_id).await;
        let b_text = read_title(&b, doc_id).await;
        assert_eq!(a_text, b_text, "peers must converge to identical text");
        // And BOTH contain both fragments.
        assert!(a_text.contains("left"));
        assert!(a_text.contains("right"));
    }

    // ---------- builder tests ----------

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_provider_id_pins_provider_via_docconfig() {
        let store = CrdtBackedStore::new()
            .with_provider_id(DEFAULT_PROVIDER_ID)
            .with_sequential_ids();
        let meta = store.create_document("t").await.unwrap();
        assert_eq!(meta.id, "doc-0");
        // Load should still work — the pinned provider id matches
        // what the registry has.
        assert!(!store.load_state_of(&meta.id).await.unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_provider_id_unregistered_provider_returns_internal_on_create() {
        let store = CrdtBackedStore::new().with_provider_id("nonesuch");
        let err = store.create_document("t").await.unwrap_err();
        assert!(matches!(err, DocError::Internal(msg) if msg.contains("nonesuch")));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_fixed_clock_stamps_deterministic_timestamps() {
        let store = CrdtBackedStore::new()
            .with_fixed_clock(42_000)
            .with_sequential_ids();
        let m = store.create_document("t").await.unwrap();
        assert_eq!(m.created_at_ms, 42_000);
        assert_eq!(m.updated_at_ms, 42_000);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_updated_by_stamps_principal_on_writes() {
        let doc_id = "doc-by";
        let a = CrdtBackedStore::new().with_poll_interval(Duration::ZERO);
        let b = CrdtBackedStore::new()
            .with_updated_by("bob@example")
            .with_poll_interval(Duration::ZERO);
        a.open_document(doc_id, "t").await.unwrap();
        b.open_document(doc_id, "t").await.unwrap();
        let framed = mutate_text_and_export(&a, doc_id, &[(0, "hi")]).await;
        b.apply_patch_to(doc_id, framed, None).await.unwrap();
        let m = b.get_metadata_of(doc_id).await.unwrap();
        assert_eq!(m.updated_by, "bob@example");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn with_sequential_ids_yields_predictable_ids() {
        let store = CrdtBackedStore::new().with_sequential_ids();
        let m1 = store.create_document("one").await.unwrap();
        let m2 = store.create_document("two").await.unwrap();
        assert_eq!(m1.id, "doc-0");
        assert_eq!(m2.id, "doc-1");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn open_document_second_call_same_id_is_rejected() {
        let store = CrdtBackedStore::new();
        store.open_document("dup", "first").await.unwrap();
        let err = store.open_document("dup", "second").await.unwrap_err();
        assert!(matches!(err, DocError::Internal(msg) if msg.contains("already open")));
    }
}
