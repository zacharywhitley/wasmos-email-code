//! `wasmos-notifications` — in-memory reference implementation of the
//! [`wasmos:notifications`] WIT ABI.
//!
//! Peer to `wasmos-blob-store` + `wasmos-rich-text-doc` at the
//! runtime tier — where those crates own the Rust-side counterpart to
//! their WIT interfaces plus a working reference provider, this crate
//! owns the Rust-side counterpart to `wasmos:notifications/notifications`
//! plus a working in-memory provider ([`InMemoryNotifications`]).
//!
//! # Central position
//!
//! Every recent Vela demo has spun a bespoke "toast" or "activity
//! feed" surface. This crate is the reference implementation of the
//! shared notifications surface — a small, honest
//! `Arc<Mutex<Inner>>` store that satisfies the [`Notifications`]
//! trait. Real consumers of the ABI plug in their own provider
//! (a dataset-backed sibling crate, a filesystem-shape reference, a
//! remote WasmOS instance federated over the wire). Each future
//! backend is its own crate; each satisfies the same trait.
//!
//! # What ships in v0.1.0
//!
//! - **[`Notification`]** — Rust mirror of the WIT record. Field-for-
//!   field 1:1 with the wire shape.
//! - **[`PostRequest`]** — Rust mirror of the WIT record.
//! - **[`ListOptions`]** — Rust mirror of the WIT record with builder
//!   helpers.
//! - **[`Severity`]** — Rust mirror of the WIT enum. `Error` (Rust)
//!   round-trips to `%error` (WIT).
//! - **[`NotificationError`]** — Rust mirror of the WIT variant.
//!   Every arm of the WIT enum has a variant here.
//! - **[`Notifications`]** — the async trait every provider
//!   satisfies. Six methods, mirroring the WIT verbs: `post`,
//!   `mark_read`, `mark_all_read`, `list_notifications`,
//!   `delete_notification`, `subscribe`.
//! - **[`InMemoryNotifications`]** — the reference provider.
//!   Constructor default uses the system clock + UUID v4 ids;
//!   builders pin a fixed clock and swap to a sequential id source
//!   for deterministic tests.
//! - **[`Subscription`]** — the WIT `subscription` resource peer.
//!   Async `next().await` returns the next notification; caller-side
//!   `close()` surfaces `Internal("subscription closed")` on any
//!   further `next` calls.
//!
//! # What does NOT ship in v0.1.0
//!
//! - **Persistence.** A dataset-backed sibling crate
//!   `wasmos-notifications-dataset` lands as a follow-up; each
//!   satisfies the same trait.
//! - **Authorization.** [`NotificationError::PermissionDenied`]
//!   exists in the error enum for a wrapping provider integrated
//!   with D-016 / D-017 policy to propagate a denial; the reference
//!   impl trusts its caller — authorization sits at the route
//!   boundary above, same split the dataset write side +
//!   blob-store + rich-text-doc committed to.
//! - **Push transport.** Per-principal fan-out is via
//!   `tokio::sync::broadcast`. Cross-node peer transport is a
//!   follow-up landing.
//! - **TTL / expiration / grouping / snoozing.** All out of v0.1
//!   scope. See the WIT module doc for the follow-up shape.
//!
//! # Read-state semantics
//!
//! `Notification::read: bool` is per-record, NOT per-recipient. A
//! `target_principal: None` (broadcast) notification marked read by
//! one recipient is also read by every other. This is a v0.1
//! simplification documented in the WIT — a v0.2 revision could
//! carry a per-recipient read state. Every recorded demo use case
//! posts principal-scoped notifications, so this limitation does
//! not bite the initial callers.
//!
//! [`wasmos:notifications`]: ../../../wit/deps/wasmos-notifications/notifications.wit

#![deny(rust_2018_idioms)]

pub mod error;
pub mod types;

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use tokio::sync::broadcast;

pub use error::{NotificationError, Result};
pub use types::{ListOptions, Notification, PostRequest, Severity};

/// The maximum UTF-8 byte length of a valid `title`. Anything longer
/// is rejected with [`NotificationError::InvalidPost`]. Matches the
/// "≤256 bytes" clause in the WIT docstring on `post-request.title`.
pub const MAX_TITLE_BYTES: usize = 256;

/// The maximum UTF-8 byte length of a valid `body`. Anything longer
/// is rejected with [`NotificationError::InvalidPost`]. Matches the
/// "≤4096 bytes" clause in the WIT docstring on `post-request.body`.
pub const MAX_BODY_BYTES: usize = 4096;

/// The server-side default cap on `list_notifications` when the
/// caller passes `ListOptions::limit = None`. See the WIT module doc.
pub const DEFAULT_LIST_LIMIT: u32 = 100;

/// The server-side hard cap on `list_notifications` — even if the
/// caller passes a larger `ListOptions::limit`, the response is
/// truncated at this value. Bounds memory on a pathological caller.
pub const MAX_LIST_LIMIT: u32 = 1000;

/// Broadcast channel capacity per principal subscription. Chosen
/// large enough that a burst of interactive notifications (a
/// dashboard alert storm during an incident) does not overwhelm a
/// subscriber that yields every few frames; small enough that a
/// genuinely stalled subscriber gets a `Lagged` signal instead of an
/// unbounded memory drain. Production providers should tune per
/// workload.
pub const BROADCAST_CAPACITY: usize = 128;

/// The special key used in the per-principal broadcast registry for
/// broadcast (`target_principal: None`) subscribers. `""` (empty
/// string) can't be a valid principal — the reference does not
/// validate the emptiness of `principal_id` in `subscribe`, but
/// callers who pass empty strings for their principal will collide
/// with the broadcast key. Documented so a wrapping provider that
/// wants to allow empty principals reserves a different key.
pub const BROADCAST_KEY: &str = "";

/// Rust-side counterpart to `wasmos:notifications/notifications`. Six
/// verbs, all async. Every backend (in-memory reference here,
/// dataset-backed as a follow-up crate) implements this trait.
///
/// Trait is `Send + Sync` so a caller can share one implementation
/// across threads (the in-memory reference uses `Arc<Mutex<...>>`
/// internally to make this cheap).
#[async_trait]
pub trait Notifications: Send + Sync {
    /// Post a new notification. Returns the assigned id + the full
    /// record (with provider-minted `id` + `created_at_ms` +
    /// `read: false`). Fans through every open subscription whose
    /// principal matches `request.target_principal` OR every
    /// subscription when `request.target_principal` is `None`
    /// (broadcast).
    async fn post(&self, request: PostRequest) -> Result<Notification>;

    /// Mark a specific notification as read. Idempotent — marking an
    /// already-read notification is a success no-op. Surfaces
    /// [`NotificationError::NotFound`] if no notification with that
    /// id exists.
    async fn mark_read(&self, id: String) -> Result<()>;

    /// Mark every notification targeted at `principal` (or broadcast)
    /// as read. Returns the count of newly-marked notifications
    /// (0 is a legitimate success — the caller had nothing unread).
    /// Never surfaces `NotFound`.
    async fn mark_all_read(&self, principal: String) -> Result<u32>;

    /// List notifications for `principal` — the union of (a)
    /// notifications with `target_principal == Some(principal)` and
    /// (b) broadcasts (`target_principal == None`) — subject to
    /// `options`. Sorted by `created_at_ms` ascending.
    async fn list_notifications(
        &self,
        principal: String,
        options: ListOptions,
    ) -> Result<Vec<Notification>>;

    /// Delete a notification. Idempotent — deleting a non-existent
    /// id is a success no-op (see the WIT module doc's "delete is
    /// idempotent" note).
    async fn delete_notification(&self, id: String) -> Result<()>;

    /// Subscribe to notifications targeted at `principal` (or
    /// broadcasts). Returns a [`Subscription`] handle scoped to this
    /// principal.
    async fn subscribe(&self, principal: String) -> Subscription;
}

/// One entry in the store's in-memory index-by-principal. Pairs the
/// notification's `created_at_ms` with its id so a `BTreeSet` orders
/// by post time (id break-tie for the pathological equal-timestamp
/// case).
type PrincipalIndexEntry = (u64, String);

/// The state each `Arc<Mutex<Inner>>` guards. Split from
/// [`InMemoryNotifications`] so the lock scope stays visible in each
/// verb's body (`let mut inner = self.inner.lock()...`).
#[derive(Debug, Default)]
struct Inner {
    /// Every notification keyed by id.
    by_id: HashMap<String, Notification>,
    /// Per-principal index into `by_id`. The special
    /// [`BROADCAST_KEY`] entry holds broadcasts
    /// (`target_principal: None`).
    by_principal: HashMap<String, BTreeSet<PrincipalIndexEntry>>,
}

/// Wall-clock source. `System` uses `SystemTime::now()`; `Fixed`
/// returns the same millis on every call — used by the test suite to
/// make timestamp assertions deterministic. Kept internal: callers
/// construct via the builder, not directly.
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
            Self::Fixed(cell) => *cell.lock().expect("fixed-clock mutex poisoned"),
        }
    }
}

/// Id source. `Uuid` mints a fresh UUID v4 per call; `Sequential`
/// increments a counter — the test suite uses this so ids are
/// predictable. Kept internal.
#[derive(Debug, Clone)]
enum IdGen {
    Uuid,
    Sequential(Arc<Mutex<u64>>, String),
}

impl IdGen {
    fn next(&self) -> String {
        match self {
            Self::Uuid => uuid::Uuid::new_v4().to_string(),
            Self::Sequential(counter, prefix) => {
                let mut c = counter.lock().expect("sequential-id mutex poisoned");
                *c += 1;
                format!("{prefix}{}", *c)
            }
        }
    }
}

/// Broadcast-subscriber registry. One `broadcast::Sender` per
/// principal (plus one for the [`BROADCAST_KEY`] slot). Cheap to
/// clone (`Arc`-shared).
#[derive(Debug, Clone, Default)]
struct SubscriberRegistry {
    inner: Arc<Mutex<HashMap<String, broadcast::Sender<Notification>>>>,
}

impl SubscriberRegistry {
    /// Return the sender for `principal`, creating it on absence.
    /// Every call caches its result across further `subscribe` calls
    /// so a principal with N subscribers has ONE sender and N
    /// receivers.
    fn sender_for(&self, principal: &str) -> broadcast::Sender<Notification> {
        let mut inner = self
            .inner
            .lock()
            .expect("subscriber registry mutex poisoned");
        inner
            .entry(principal.to_string())
            .or_insert_with(|| broadcast::channel(BROADCAST_CAPACITY).0)
            .clone()
    }

    /// Fan a notification to every open subscriber for the given
    /// principal + the broadcast slot. `Ok(())` even when nobody is
    /// subscribed — `send` on a zero-receiver channel surfaces
    /// `SendError` which we intentionally drop (dropping the message
    /// is the correct behavior when nobody is listening).
    fn fan(&self, notification: &Notification) {
        let inner = self
            .inner
            .lock()
            .expect("subscriber registry mutex poisoned");
        // Broadcasts fan to (a) the broadcast slot AND (b) every
        // per-principal slot — every subscriber for a specific
        // principal should also see broadcasts. Directed posts fan
        // ONLY to the target's slot.
        match &notification.target_principal {
            Some(principal) => {
                if let Some(sender) = inner.get(principal) {
                    let _ = sender.send(notification.clone());
                }
            }
            None => {
                for sender in inner.values() {
                    let _ = sender.send(notification.clone());
                }
            }
        }
    }
}

/// In-memory reference implementation of [`Notifications`]. Stores
/// every notification in an `Arc<Mutex<Inner>>` — cheap to clone,
/// safe to share across threads, and correct without additional
/// runtime dependencies beyond `tokio::sync::broadcast` for
/// subscribe delivery.
///
/// # Construction
///
/// - [`InMemoryNotifications::new`] — default: system clock + UUID v4
///   ids.
/// - [`InMemoryNotifications::with_fixed_clock`] — pin the clock to a
///   caller-supplied epoch-millis (advanceable via
///   [`InMemoryNotifications::advance_clock`]) so timestamp
///   assertions are deterministic.
/// - [`InMemoryNotifications::with_sequential_ids`] — swap in a
///   monotonic id counter so tests can assert on the id shape.
///
/// The store's [`Clone`] impl SHARES the underlying data — two clones
/// see the same notifications. To make an independent store, call
/// [`InMemoryNotifications::new`] a second time. (Same shape as the
/// Rust `wasmos-blob-store` reference.)
#[derive(Debug, Clone)]
pub struct InMemoryNotifications {
    inner: Arc<Mutex<Inner>>,
    subs: SubscriberRegistry,
    clock: Clock,
    ids: IdGen,
}

impl Default for InMemoryNotifications {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryNotifications {
    /// Construct an empty in-memory store using the system wall clock
    /// and UUID v4 ids. Suitable for production use as-is (subject to
    /// the "in-memory only" caveats in the module doc — no persistence,
    /// no cross-process sharing).
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            subs: SubscriberRegistry::default(),
            clock: Clock::System,
            ids: IdGen::Uuid,
        }
    }

    /// Builder — pin the clock to a fixed epoch-millis value. Used
    /// by the test suite so timestamp assertions are deterministic
    /// (a real deployment always uses [`InMemoryNotifications::new`]).
    /// The reading can be advanced later via
    /// [`InMemoryNotifications::advance_clock`].
    #[must_use]
    pub fn with_fixed_clock(mut self, now_ms: u64) -> Self {
        self.clock = Clock::Fixed(Arc::new(Mutex::new(now_ms)));
        self
    }

    /// Builder — swap in a sequential id generator that yields
    /// `{prefix}{counter}` with `counter` starting at 1 on first
    /// call. Used by the test suite so id assertions are readable
    /// (`"n1"`, `"n2"`, ...). Callers who want a raw counter pass an
    /// empty prefix.
    #[must_use]
    pub fn with_sequential_ids(mut self, prefix: impl Into<String>) -> Self {
        self.ids = IdGen::Sequential(Arc::new(Mutex::new(0)), prefix.into());
        self
    }

    /// Advance the fixed clock to `now_ms`. Callers who built the
    /// store via [`InMemoryNotifications::new`] (system clock) get a
    /// panic — the fixed clock must be set first via
    /// [`InMemoryNotifications::with_fixed_clock`].
    ///
    /// # Panics
    /// Panics if the store was not built with a fixed clock.
    pub fn advance_clock(&self, now_ms: u64) {
        match &self.clock {
            Clock::Fixed(cell) => {
                *cell.lock().expect("fixed-clock mutex poisoned") = now_ms;
            }
            Clock::System => panic!("advance_clock called on a store built with the system clock"),
        }
    }

    /// Total notification count. Convenience for test assertions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.lock().expect("inner mutex poisoned").by_id.len()
    }

    /// True when the store contains no notifications.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner
            .lock()
            .expect("inner mutex poisoned")
            .by_id
            .is_empty()
    }

    /// Validate `request` against the shape contract:
    /// - `title` non-empty and ≤[`MAX_TITLE_BYTES`] UTF-8 bytes.
    /// - `body` (if present) ≤[`MAX_BODY_BYTES`] UTF-8 bytes.
    /// - `source` non-empty.
    ///
    /// Returns [`NotificationError::InvalidPost`] on any violation
    /// with a diagnostic string identifying which rule fired.
    fn validate_post(request: &PostRequest) -> Result<()> {
        if request.title.is_empty() {
            return Err(NotificationError::InvalidPost("empty title".into()));
        }
        if request.title.len() > MAX_TITLE_BYTES {
            return Err(NotificationError::InvalidPost(format!(
                "title exceeds {MAX_TITLE_BYTES}-byte limit: {} bytes",
                request.title.len()
            )));
        }
        if let Some(body) = &request.body {
            if body.len() > MAX_BODY_BYTES {
                return Err(NotificationError::InvalidPost(format!(
                    "body exceeds {MAX_BODY_BYTES}-byte limit: {} bytes",
                    body.len()
                )));
            }
        }
        if request.source.is_empty() {
            return Err(NotificationError::InvalidPost("empty source".into()));
        }
        Ok(())
    }

    /// Resolve `ListOptions::limit` against [`DEFAULT_LIST_LIMIT`] +
    /// [`MAX_LIST_LIMIT`]. Callers who pass `None` see the default;
    /// callers who pass `Some(n)` see `min(n, MAX_LIST_LIMIT)`.
    fn resolve_limit(limit: Option<u32>) -> usize {
        let resolved = limit.unwrap_or(DEFAULT_LIST_LIMIT).min(MAX_LIST_LIMIT);
        usize::try_from(resolved).unwrap_or(usize::MAX)
    }
}

#[async_trait]
impl Notifications for InMemoryNotifications {
    async fn post(&self, request: PostRequest) -> Result<Notification> {
        Self::validate_post(&request)?;
        let now = self.clock.now_ms();
        let id = self.ids.next();
        let notification = Notification {
            id: id.clone(),
            severity: request.severity,
            title: request.title,
            body: request.body,
            source: request.source,
            target_principal: request.target_principal.clone(),
            action_url: request.action_url,
            created_at_ms: now,
            read: false,
        };
        {
            let mut inner = self.inner.lock().expect("inner mutex poisoned");
            let index_key = request
                .target_principal
                .as_deref()
                .unwrap_or(BROADCAST_KEY)
                .to_string();
            inner
                .by_principal
                .entry(index_key)
                .or_default()
                .insert((now, id.clone()));
            inner.by_id.insert(id, notification.clone());
        }
        // Fan AFTER releasing the lock so a slow subscriber can't
        // stall the writer path. `broadcast::Sender::send` is
        // synchronous but delivers into per-receiver channels; a
        // subscriber that has hit its capacity gets a Lagged error on
        // its next `recv`, not a stall.
        self.subs.fan(&notification);
        Ok(notification)
    }

    async fn mark_read(&self, id: String) -> Result<()> {
        let mut inner = self.inner.lock().expect("inner mutex poisoned");
        match inner.by_id.get_mut(&id) {
            Some(n) => {
                n.read = true;
                Ok(())
            }
            None => Err(NotificationError::NotFound(id)),
        }
    }

    async fn mark_all_read(&self, principal: String) -> Result<u32> {
        let mut inner = self.inner.lock().expect("inner mutex poisoned");
        // Union: (a) directed at `principal` + (b) broadcasts.
        let mut ids_to_mark: Vec<String> = Vec::new();
        if let Some(set) = inner.by_principal.get(&principal) {
            ids_to_mark.extend(set.iter().map(|(_, id)| id.clone()));
        }
        if let Some(set) = inner.by_principal.get(BROADCAST_KEY) {
            ids_to_mark.extend(set.iter().map(|(_, id)| id.clone()));
        }
        let mut marked = 0u32;
        for id in ids_to_mark {
            if let Some(n) = inner.by_id.get_mut(&id) {
                if !n.read {
                    n.read = true;
                    marked = marked.saturating_add(1);
                }
            }
        }
        Ok(marked)
    }

    async fn list_notifications(
        &self,
        principal: String,
        options: ListOptions,
    ) -> Result<Vec<Notification>> {
        let inner = self.inner.lock().expect("inner mutex poisoned");
        let limit = Self::resolve_limit(options.limit);
        let mut candidates: Vec<Notification> = Vec::new();
        for key in [principal.as_str(), BROADCAST_KEY] {
            if let Some(set) = inner.by_principal.get(key) {
                for (ts, id) in set {
                    if let Some(n) = inner.by_id.get(id) {
                        if options.only_unread && n.read {
                            continue;
                        }
                        if let Some(since) = options.since_ms {
                            if *ts < since {
                                continue;
                            }
                        }
                        candidates.push(n.clone());
                    }
                }
            }
        }
        // BTreeSet gave us within-index ascending order; union across
        // two indices needs a re-sort. Break ties by id so results
        // are deterministic even if two notifications share a
        // timestamp (a fixed-clock test posting rapidly, for example).
        candidates.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.id.cmp(&b.id))
        });
        candidates.truncate(limit);
        Ok(candidates)
    }

    async fn delete_notification(&self, id: String) -> Result<()> {
        let mut inner = self.inner.lock().expect("inner mutex poisoned");
        // Idempotent — deleting a non-existent id is a success no-op.
        if let Some(n) = inner.by_id.remove(&id) {
            let index_key = n
                .target_principal
                .as_deref()
                .unwrap_or(BROADCAST_KEY)
                .to_string();
            if let Some(set) = inner.by_principal.get_mut(&index_key) {
                set.remove(&(n.created_at_ms, id));
                if set.is_empty() {
                    inner.by_principal.remove(&index_key);
                }
            }
        }
        Ok(())
    }

    async fn subscribe(&self, principal: String) -> Subscription {
        // The per-principal broadcast channel gets a fresh receiver
        // per subscribe call; a caller with N subscribers to the
        // same principal has ONE sender and N receivers. Broadcasts
        // (`target_principal: None`) fan to every principal's
        // sender per `SubscriberRegistry::fan`, so a directed +
        // broadcast subscriber sees both.
        let receiver = self.subs.sender_for(&principal).subscribe();
        Subscription::new(principal, receiver)
    }
}

/// A live-notification subscription handle. Mirrors
/// `wasmos:notifications/notifications#subscription`.
///
/// `next().await` resolves to the next accepted notification
/// delivered to the subscribed principal (or a broadcast to every
/// principal). `close()` is idempotent — calling it twice is a no-op;
/// dropping the handle without calling `close` has the same effect
/// on the underlying receiver.
pub struct Subscription {
    principal: String,
    receiver: Option<broadcast::Receiver<Notification>>,
}

impl std::fmt::Debug for Subscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Subscription")
            .field("principal", &self.principal)
            .field("closed", &self.receiver.is_none())
            .finish()
    }
}

impl Subscription {
    /// Internal — [`InMemoryNotifications::subscribe`] uses this.
    /// Kept `pub(crate)` today; a sibling provider crate that wants
    /// to hand back a Subscription from its own broadcast fan-out
    /// would need a public constructor — a follow-up landing when
    /// that need arises (mirrors the
    /// [`wasmos_rich_text_doc::Subscription::from_broadcast_receiver`]
    /// pattern).
    ///
    /// [`wasmos_rich_text_doc::Subscription::from_broadcast_receiver`]: https://crates.io/crates/wasmos-rich-text-doc
    pub(crate) fn new(principal: String, receiver: broadcast::Receiver<Notification>) -> Self {
        Self {
            principal,
            receiver: Some(receiver),
        }
    }

    /// The principal this subscription is scoped to. Convenience for
    /// diagnostic logging + test assertions.
    #[must_use]
    pub fn principal(&self) -> &str {
        &self.principal
    }

    /// Await the next notification. Returns
    /// [`NotificationError::Internal`] with a "subscription closed"
    /// message on a closed subscription, and
    /// [`NotificationError::Internal`] with a "subscription lagged"
    /// message when the subscriber has fallen behind the broadcast
    /// buffer's capacity. Both errors leave the subscription in a
    /// terminal state — the caller should stop polling after either.
    pub async fn next(&mut self) -> Result<Notification> {
        let receiver = self
            .receiver
            .as_mut()
            .ok_or_else(|| NotificationError::Internal("subscription closed".into()))?;
        match receiver.recv().await {
            Ok(notification) => Ok(notification),
            Err(broadcast::error::RecvError::Closed) => {
                self.receiver = None;
                Err(NotificationError::Internal("subscription closed".into()))
            }
            Err(broadcast::error::RecvError::Lagged(n)) => {
                // Do NOT drop the receiver on lag — the caller may
                // want to keep draining fresh notifications after the
                // lag report (matching `wasmos-rich-text-doc`'s
                // subscription semantics).
                Err(NotificationError::Internal(format!(
                    "subscription lagged; missed {n} notifications"
                )))
            }
        }
    }

    /// Close the subscription. Idempotent — a second call is a no-op.
    /// Dropping the handle without calling `close` has the same
    /// effect (Rust's `Drop` on the broadcast receiver decrements
    /// the channel's subscriber count).
    pub fn close(&mut self) {
        self.receiver = None;
    }
}
