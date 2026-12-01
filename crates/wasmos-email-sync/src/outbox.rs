//! In-memory transactional outbox + publisher.
//!
//! The ADR-012 narrow-adapter stand-in for the eventual
//! `email_events` SQLite table. Semantics are identical: a
//! `publish()` returns only after the event is durably assigned a
//! sequence number, subscribers poll or stream the tail, and acks
//! advance per-subscriber cursors.
//!
//! The `InMemoryOutbox` is a drop-in replacement for the SQLite
//! variant that lands with E2-S1. Swapping is a `Box<dyn
//! OutboxPublisher>` change at the service wiring layer; callers
//! never pin the concrete type.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::{broadcast, Mutex, RwLock};

use wasmos_email_types::AccountId;

use crate::event::{Ack, Event, EventId, EventPayload, EventSeq, LeaseGeneration};

/// Why an outbox operation failed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum OutboxError {
    /// The publisher's lease generation is older than the account's
    /// current one; another writer took the lease.
    #[error("lease generation stale: writer {writer:?}, current {current:?}")]
    LeaseLost {
        /// The stale generation the caller tried to commit at.
        writer: LeaseGeneration,
        /// The generation the outbox currently requires.
        current: LeaseGeneration,
    },
    /// Account is not registered.
    #[error("unknown account")]
    UnknownAccount,
}

/// Why a subscriber operation failed.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum SubscriptionError {
    /// The subscriber id has already been registered.
    #[error("subscriber already registered")]
    AlreadyRegistered,
    /// The ack's event id is older than the subscriber's cursor.
    #[error("ack is before current cursor")]
    OutOfOrderAck,
    /// Account is not registered.
    #[error("unknown account")]
    UnknownAccount,
}

/// Publisher contract. Live implementations publish into SQLite;
/// [`InMemoryOutbox`] is the test-friendly variant.
#[async_trait]
pub trait OutboxPublisher: Send + Sync {
    /// Register `account` with an initial lease generation. Idempotent.
    async fn register_account(&self, account: &AccountId, initial: LeaseGeneration);

    /// Install a fresh lease generation for `account`. Returns the
    /// previous generation.
    async fn install_lease(
        &self,
        account: &AccountId,
        new_generation: LeaseGeneration,
    ) -> Result<LeaseGeneration, OutboxError>;

    /// Publish `payload` under `writer`'s generation. On a stale
    /// generation, returns [`OutboxError::LeaseLost`].
    async fn publish(
        &self,
        account: &AccountId,
        writer: LeaseGeneration,
        payload: EventPayload,
    ) -> Result<EventId, OutboxError>;

    /// Subscribe to all future events for `account`. The returned
    /// handle streams every event published after the subscription
    /// is created; the subscriber acks with [`Self::ack`].
    async fn subscribe(
        &self,
        account: &AccountId,
        subscriber: &str,
    ) -> Result<Subscription, SubscriptionError>;

    /// Record an ack. Advances the cursor; a later `resume_from`
    /// starts after this seq.
    async fn ack(&self, ack: &Ack) -> Result<(), SubscriptionError>;

    /// Snapshot of every event in `account`'s outbox, in sequence
    /// order. Used by tests + the E2 schema runner.
    async fn snapshot(&self, account: &AccountId) -> Vec<Event>;
}

/// A subscription handle. Dropping it does not remove the cursor —
/// a reconnect with the same subscriber id resumes from the acked
/// position.
pub struct Subscription {
    rx: broadcast::Receiver<Event>,
    /// Snapshot of events already in the outbox at subscribe time,
    /// in sequence order. Delivered before any live event.
    backlog: Vec<Event>,
}

impl Subscription {
    /// Return the next event, or `None` if the outbox closed.
    pub async fn next(&mut self) -> Option<Event> {
        if let Some(e) = (!self.backlog.is_empty()).then(|| self.backlog.remove(0)) {
            return Some(e);
        }
        loop {
            match self.rx.recv().await {
                Ok(e) => return Some(e),
                Err(broadcast::error::RecvError::Closed) => return None,
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
            }
        }
    }
}

/// Handle returned by [`InMemoryOutbox::handle`] for callers that
/// want to run the publisher behind an `Arc` without threading the
/// concrete type around.
pub type PublisherHandle = Arc<dyn OutboxPublisher>;

struct AccountOutbox {
    next_seq: u64,
    current_generation: LeaseGeneration,
    events: Vec<Event>,
    tx: broadcast::Sender<Event>,
    /// Per-subscriber cursor: next seq to deliver.
    cursors: HashMap<String, u64>,
}

impl AccountOutbox {
    fn new(initial: LeaseGeneration) -> Self {
        let (tx, _rx) = broadcast::channel(1024);
        Self {
            next_seq: 0,
            current_generation: initial,
            events: Vec::new(),
            tx,
            cursors: HashMap::new(),
        }
    }
}

/// In-memory outbox. Thread-safe, backed by `tokio::sync::RwLock`.
#[derive(Default)]
pub struct InMemoryOutbox {
    inner: RwLock<HashMap<AccountId, Mutex<AccountOutbox>>>,
}

impl InMemoryOutbox {
    /// Construct an empty outbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Wrap this outbox in an `Arc` for sharing between tasks.
    pub fn into_handle(self) -> PublisherHandle {
        Arc::new(self)
    }
}

#[async_trait]
impl OutboxPublisher for InMemoryOutbox {
    async fn register_account(&self, account: &AccountId, initial: LeaseGeneration) {
        let mut g = self.inner.write().await;
        g.entry(account.clone())
            .or_insert_with(|| Mutex::new(AccountOutbox::new(initial)));
    }

    async fn install_lease(
        &self,
        account: &AccountId,
        new_generation: LeaseGeneration,
    ) -> Result<LeaseGeneration, OutboxError> {
        let g = self.inner.read().await;
        let acc = g.get(account).ok_or(OutboxError::UnknownAccount)?;
        let mut acc = acc.lock().await;
        let prev = acc.current_generation;
        acc.current_generation = new_generation;
        Ok(prev)
    }

    async fn publish(
        &self,
        account: &AccountId,
        writer: LeaseGeneration,
        payload: EventPayload,
    ) -> Result<EventId, OutboxError> {
        let g = self.inner.read().await;
        let acc = g.get(account).ok_or(OutboxError::UnknownAccount)?;
        let mut acc = acc.lock().await;
        if writer < acc.current_generation {
            return Err(OutboxError::LeaseLost {
                writer,
                current: acc.current_generation,
            });
        }
        let seq = acc.next_seq;
        acc.next_seq += 1;
        let id = EventId {
            account: account.clone(),
            seq: EventSeq(seq),
        };
        let event = Event {
            id: id.clone(),
            lease_generation: writer,
            payload,
        };
        acc.events.push(event.clone());
        let _ = acc.tx.send(event);
        Ok(id)
    }

    async fn subscribe(
        &self,
        account: &AccountId,
        subscriber: &str,
    ) -> Result<Subscription, SubscriptionError> {
        let g = self.inner.read().await;
        let acc = g.get(account).ok_or(SubscriptionError::UnknownAccount)?;
        let mut acc = acc.lock().await;
        let cursor = *acc.cursors.entry(subscriber.to_owned()).or_insert(0);
        let backlog: Vec<Event> = acc
            .events
            .iter()
            .filter(|e| e.id.seq.0 >= cursor)
            .cloned()
            .collect();
        let rx = acc.tx.subscribe();
        Ok(Subscription { rx, backlog })
    }

    async fn ack(&self, ack: &Ack) -> Result<(), SubscriptionError> {
        let g = self.inner.read().await;
        let acc = g.get(&ack.event.account).ok_or(SubscriptionError::UnknownAccount)?;
        let mut acc = acc.lock().await;
        let entry = acc.cursors.entry(ack.subscriber.clone()).or_insert(0);
        let new_cursor = ack.event.seq.0 + 1;
        if new_cursor < *entry {
            return Err(SubscriptionError::OutOfOrderAck);
        }
        *entry = new_cursor;
        Ok(())
    }

    async fn snapshot(&self, account: &AccountId) -> Vec<Event> {
        let g = self.inner.read().await;
        match g.get(account) {
            Some(a) => a.lock().await.events.clone(),
            None => Vec::new(),
        }
    }
}
