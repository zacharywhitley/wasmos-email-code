//! Durable event replay (E5-S2).
//!
//! Each subscriber persists an opaque cursor; replay from any
//! cursor is supported bounded by the outbox's retention window.

use std::collections::HashMap;
use std::sync::Mutex;

use wasmos_email_sync::{Event, EventId, EventSeq};
use wasmos_email_types::AccountId;

use crate::grant::{Authority, Grant, GrantError};

/// Opaque subscriber cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventCursor {
    /// Owning account.
    pub account: AccountId,
    /// Highest seq this subscriber has acked.
    pub last_acked_seq: Option<EventSeq>,
}

impl EventCursor {
    /// Fresh cursor for the given account — starts at the genesis.
    pub fn genesis(account: AccountId) -> Self {
        Self {
            account,
            last_acked_seq: None,
        }
    }
}

/// A named event subscriber. The service tracks cursors by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventSubscriber {
    /// Human-readable id. Cursor keying is by this name.
    pub id: String,
    /// Required authority (always `Read`, but kept explicit in the
    /// shape so the WIT binding is self-describing).
    pub needs: Authority,
}

/// Event stream: tracks per-subscriber cursors and resolves a
/// replay range from the outbox.
#[derive(Default)]
pub struct EventStream {
    cursors: Mutex<HashMap<(AccountId, String), EventCursor>>,
}

impl EventStream {
    /// Empty stream.
    pub fn new() -> Self {
        Self::default()
    }

    /// Begin a subscription. Idempotent: an existing cursor is
    /// returned verbatim.
    pub fn subscribe(
        &self,
        grant: &Grant,
        subscriber: &EventSubscriber,
        account: &AccountId,
    ) -> Result<EventCursor, GrantError> {
        grant.check(subscriber.needs, account)?;
        let mut g = self.cursors.lock().unwrap();
        let key = (account.clone(), subscriber.id.clone());
        let c = g
            .entry(key)
            .or_insert_with(|| EventCursor::genesis(account.clone()));
        Ok(c.clone())
    }

    /// Record an ack. Advances the cursor; later replays start
    /// strictly after.
    pub fn ack(
        &self,
        subscriber: &EventSubscriber,
        event: &EventId,
    ) -> Result<(), GrantError> {
        let mut g = self.cursors.lock().unwrap();
        let key = (event.account.clone(), subscriber.id.clone());
        let c = g.entry(key).or_insert_with(|| EventCursor::genesis(event.account.clone()));
        c.last_acked_seq = Some(event.seq);
        Ok(())
    }

    /// Replay every event in `all` strictly after the subscriber's
    /// cursor. `all` is the outbox snapshot for one account.
    pub fn replay<'a>(
        &self,
        subscriber: &EventSubscriber,
        account: &AccountId,
        all: &'a [Event],
    ) -> Vec<&'a Event> {
        let cur = self
            .cursors
            .lock()
            .unwrap()
            .get(&(account.clone(), subscriber.id.clone()))
            .cloned()
            .unwrap_or_else(|| EventCursor::genesis(account.clone()));
        let min_seq = cur
            .last_acked_seq
            .map(|s| s.0 + 1)
            .unwrap_or(0);
        all.iter().filter(|e| e.id.seq.0 >= min_seq).collect()
    }
}
