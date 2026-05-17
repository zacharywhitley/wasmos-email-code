//! Two-lane bounded mailbox (DESIGN.md §6.1, §6.5).
//!
//! M0: a bounded request lane with **non-blocking** send (full → `MailboxFull`,
//! never blocks → no cyclic-backpressure deadlock by construction). The reply
//! lane is realized per-`call` as a `oneshot` (reserved; never blocked by
//! request-lane pressure). The full inter-actor reply-lane channel lands in M1
//! when actors message each other.

use girder_core::{CallError, Message, SendError};
use tokio::sync::{mpsc, oneshot};

/// A mailbox item: the message plus, for request/reply `call`, a oneshot to
/// return the reply on (S0 D2: the host owns correlation).
pub struct Envelope {
    pub message: Message,
    pub reply: Option<oneshot::Sender<Result<Vec<u8>, CallError>>>,
}

/// Sender side, held by the registry.
pub struct Mailbox {
    req_tx: mpsc::Sender<Envelope>,
}

/// Receiver side, owned by the actor loop.
pub struct MailboxReceiver {
    req_rx: mpsc::Receiver<Envelope>,
}

impl Mailbox {
    pub fn new(capacity: usize) -> (Mailbox, MailboxReceiver) {
        let (req_tx, req_rx) = mpsc::channel(capacity.max(1));
        (Mailbox { req_tx }, MailboxReceiver { req_rx })
    }

    /// Non-blocking (§6.5). A full request lane returns `MailboxFull`; a
    /// dropped receiver (dead actor) returns `NoSuchActor`.
    pub fn try_send(&self, env: Envelope) -> Result<(), SendError> {
        use mpsc::error::TrySendError;
        self.req_tx.try_send(env).map_err(|e| match e {
            TrySendError::Full(_) => SendError::MailboxFull,
            TrySendError::Closed(_) => SendError::NoSuchActor,
        })
    }
}

impl MailboxReceiver {
    pub async fn recv(&mut self) -> Option<Envelope> {
        self.req_rx.recv().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use girder_core::{ActorName, ActorRef, IncarnationId, Lane};

    fn msg() -> Message {
        Message {
            source: ActorRef {
                name: ActorName::new("<t>"),
                incarnation: IncarnationId(0),
            },
            destination: ActorName::new("x"),
            correlation: None,
            message_type: "t".into(),
            payload: vec![],
            metadata: vec![],
            timestamp_nanos: 0,
            lane: Lane::Request,
        }
    }

    /// §6.5: a full request lane returns `MailboxFull` and **never blocks**
    /// (the call is synchronous; the cyclic-backpressure deadlock is
    /// structurally impossible).
    #[test]
    fn full_request_lane_returns_mailbox_full_without_blocking() {
        let (mb, _rx) = Mailbox::new(2); // receiver held, never drained
        let mut hit_full = false;
        for _ in 0..32 {
            match mb.try_send(Envelope {
                message: msg(),
                reply: None,
            }) {
                Ok(()) => {}
                Err(SendError::MailboxFull) => {
                    hit_full = true;
                    break;
                }
                Err(e) => panic!("unexpected error: {e}"),
            }
        }
        assert!(hit_full, "bounded lane must reject with MailboxFull");
    }
}
