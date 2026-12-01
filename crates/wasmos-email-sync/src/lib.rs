//! # Email synchronization primitives
//!
//! Scope for directive **E0.5c** (per audit `00-e0-synthesis.md`):
//! the narrow set of primitives that gap resolutions G4 (durable
//! transactional-outbox event delivery) and G6 (long-lived
//! connection supervisor) required.
//!
//! These primitives live in this crate deliberately — per
//! EMAIL-ADR-012, they are **not** published as a generic
//! `wasmos-sync` substrate at this stage. Once a second WasmOS
//! capability proves the shared shape, a separate campaign extracts
//! the stable primitives.
//!
//! ## Phase status
//!
//! - `event` + `outbox`: in-memory implementation live; SQLite
//!   backing (`email_events` table) lands with E2-S1. The in-memory
//!   variant is a drop-in for tests and single-process single-app
//!   deployments.
//! - `supervisor`: `BasicSupervisor` live with exponential backoff
//!   and auth-refresh hook; IMAP IDLE wake integration lands with
//!   E4-S2.
//! - `lease`: generation stamping live; SQLite-side enforcement at
//!   commit lands with E2-S1.

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

pub mod event;
pub mod outbox;
pub mod supervisor;

pub use event::{Ack, Event, EventId, EventPayload, EventSeq, LeaseGeneration};
pub use outbox::{
    InMemoryOutbox, OutboxError, OutboxPublisher, PublisherHandle, Subscription,
    SubscriptionError,
};
pub use supervisor::{
    BasicSupervisor, Backoff, ConnectionSupervisor, SupervisorConfig, SupervisorError,
};

// Legacy exports kept for the scaffold era — call sites hand-written
// before S2 still reference these names. All four are being folded
// into the live modules in follow-on slices.
use wasmos_email_types::{AccountId, MessageId};

/// Opaque per-provider sync checkpoint. The provider adapter owns
/// the content; the sync engine only persists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    /// Which account this checkpoint belongs to.
    pub account: AccountId,
    /// Provider-opaque bytes.
    pub token: Vec<u8>,
}

/// A normalized unit of work produced by a provider adapter and
/// applied in one SQLite transaction (directive §10.3).
#[derive(Debug, Clone)]
pub struct ChangeBatch {
    /// Which account.
    pub account: AccountId,
    /// Writer's lease generation; rejected at commit if stale.
    pub lease_generation: LeaseGeneration,
    /// Checkpoint the writer began from.
    pub base_checkpoint: Option<Checkpoint>,
    /// Checkpoint to install after a successful commit.
    pub next_checkpoint: Checkpoint,
    /// Normalized change entries.
    pub changes: Vec<ChangeEvent>,
}

/// One normalized change. Richer variants land in follow-on slices.
#[derive(Debug, Clone)]
pub enum ChangeEvent {
    /// A message was discovered during sync.
    MessageDiscovered {
        /// Discovered message id.
        id: MessageId,
    },
    /// A message was deleted upstream.
    MessageDeleted {
        /// Deleted message id.
        id: MessageId,
    },
    /// Flags on a message changed upstream.
    FlagsChanged {
        /// Target message id.
        id: MessageId,
    },
    /// A message's membership (mailbox assignment) changed.
    MembershipChanged {
        /// Target message id.
        id: MessageId,
    },
}
