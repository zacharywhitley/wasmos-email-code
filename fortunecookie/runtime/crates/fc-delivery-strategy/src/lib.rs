//! FC-0030 delivery strategies.
//!
//! Normative references:
//!
//! * FC-0030 §6.2 — the three strategies MVP defines (Primary-only,
//!   Broadcast-all, Quorum). Primary-only is the default; Quorum is
//!   MVP-stubbed and returns [`StrategyError::Unimplemented`] until
//!   Phase 3.
//! * FC-0030 §2.1 — a strategy's `satisfied` flag reports whether
//!   enough endpoints accepted the delivery per the strategy's rule;
//!   it deliberately does NOT report whether a human has responded.
//! * FC-0030 §6.3 — role/quorum expansion happens BEFORE strategy
//!   dispatch (via [`fc_contact_registry::ContactRegistry::resolve_eligible`]).
//!   By the time the strategy runs, the endpoint slice is already
//!   flattened across the eligible principal set.
//!
//! # Why not `async_trait` here either
//!
//! Same rationale as `fc-human-contact` — keep the object-safety
//! story simple. The dispatcher is a plain `async fn` (not a
//! trait method) so the shape is what a caller expects for a
//! top-level utility.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use fc_human_contact::{Challenge, ContactEndpoint, DeliveryError, DeliveryReceipt};

/// FC-0030 §6.2 — how a delivery caller picks among a principal's
/// ranked endpoint list. Strategy selection is per-request or
/// per-challenge-class; the manager plumbs the choice through to the
/// resolver.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DeliveryStrategy {
    /// Deliver to the first endpoint that accepts. Escalates on
    /// [`DeliveryError::Unreachable`] to the next endpoint in rank
    /// order; stops on `Rejected` or `Malformed` (retrying would
    /// spam a blocked endpoint or hit the same caller bug).
    PrimaryOnly,
    /// Deliver to every endpoint concurrently (well — sequentially
    /// in MVP; the shape stays `Box<dyn ContactEndpoint>` so
    /// concurrency is a later refactor without a trait change).
    /// Success if at least one accepts.
    BroadcastAll,
    /// Deliver to every endpoint, requiring at least `threshold`
    /// acceptances. Reserved for high-severity challenges; Phase 3
    /// wiring.
    Quorum {
        /// Minimum acceptance count for `satisfied = true`. A
        /// zero threshold is invalid and surfaces
        /// [`StrategyError::InvalidQuorumThreshold`].
        threshold: usize,
    },
}

/// Per-endpoint delivery outcome collected by the dispatcher. Kept
/// as a plain struct-of-vec so a caller can iterate + inspect
/// without pattern-matching a wrapper enum.
#[derive(Debug)]
pub struct DeliveryOutcome {
    /// One entry per endpoint the dispatcher tried, in the order the
    /// endpoints were passed. Callers can zip this against their
    /// endpoint slice to reconstruct `(endpoint, result)` pairs.
    pub receipts: Vec<Result<DeliveryReceipt, DeliveryError>>,
    /// Whether the strategy's acceptance rule was met. False when
    /// every attempt failed (any strategy) or when a Quorum
    /// strategy did not reach its threshold.
    pub satisfied: bool,
}

/// Errors the strategy dispatcher itself can produce (as opposed to
/// per-endpoint [`DeliveryError`]s, which end up in
/// [`DeliveryOutcome::receipts`]).
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StrategyError {
    /// A [`DeliveryStrategy::Quorum`] was constructed with `threshold = 0`.
    #[error("quorum threshold must be > 0")]
    InvalidQuorumThreshold,
    /// The [`DeliveryStrategy::Quorum`] MVP stub was invoked. Phase 3
    /// lands a real implementation.
    #[error("quorum delivery strategy is not implemented in this MVP")]
    Unimplemented,
    /// Caller passed zero endpoints. Every strategy needs at least
    /// one, so surface this rather than returning
    /// `satisfied = false` (which a caller might interpret as "the
    /// endpoints refused" rather than "no endpoints existed").
    #[error("cannot deliver: endpoint list is empty")]
    NoEndpoints,
}

/// Dispatch `challenge` across `endpoints` per `strategy`.
///
/// Returns a [`DeliveryOutcome`] on success (which may still report
/// `satisfied = false` if every endpoint refused), or a
/// [`StrategyError`] when the strategy itself cannot execute
/// (empty endpoint list, unimplemented quorum, ...).
///
/// MVP is sequential — even `BroadcastAll` awaits each endpoint in
/// turn. The trait signature is unchanged from what a
/// `join_all`-based concurrent impl would need, so upgrading is a
/// local refactor.
pub async fn deliver_via_strategy(
    strategy: &DeliveryStrategy,
    endpoints: &[Box<dyn ContactEndpoint>],
    challenge: &Challenge,
) -> Result<DeliveryOutcome, StrategyError> {
    if endpoints.is_empty() {
        return Err(StrategyError::NoEndpoints);
    }
    match strategy {
        DeliveryStrategy::PrimaryOnly => primary_only(endpoints, challenge).await,
        DeliveryStrategy::BroadcastAll => broadcast_all(endpoints, challenge).await,
        DeliveryStrategy::Quorum { threshold } => {
            if *threshold == 0 {
                Err(StrategyError::InvalidQuorumThreshold)
            } else {
                Err(StrategyError::Unimplemented)
            }
        }
    }
}

/// Deliver to endpoints in order, stopping at the first Ok or at a
/// non-Unreachable error. See [`DeliveryStrategy::PrimaryOnly`] for
/// the semantics.
async fn primary_only(
    endpoints: &[Box<dyn ContactEndpoint>],
    challenge: &Challenge,
) -> Result<DeliveryOutcome, StrategyError> {
    let mut receipts: Vec<Result<DeliveryReceipt, DeliveryError>> = Vec::new();
    for ep in endpoints {
        let result = ep.deliver(challenge).await;
        let is_terminal = matches!(
            &result,
            Ok(_) | Err(DeliveryError::Rejected(_)) | Err(DeliveryError::Malformed(_))
        );
        let is_ok = result.is_ok();
        receipts.push(result);
        if is_terminal {
            return Ok(DeliveryOutcome {
                receipts,
                satisfied: is_ok,
            });
        }
        // Unreachable → try the next endpoint per §6.2 escalation.
    }
    Ok(DeliveryOutcome {
        receipts,
        satisfied: false,
    })
}

/// Deliver to every endpoint. `satisfied = true` when at least one
/// Ok is returned. See [`DeliveryStrategy::BroadcastAll`] for the
/// semantics.
async fn broadcast_all(
    endpoints: &[Box<dyn ContactEndpoint>],
    challenge: &Challenge,
) -> Result<DeliveryOutcome, StrategyError> {
    let mut receipts: Vec<Result<DeliveryReceipt, DeliveryError>> = Vec::new();
    for ep in endpoints {
        receipts.push(ep.deliver(challenge).await);
    }
    let satisfied = receipts.iter().any(|r| r.is_ok());
    Ok(DeliveryOutcome {
        receipts,
        satisfied,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    use fc_authz_request::RequestId;
    use fc_human_contact::{ChallengeId, DeliveryFuture};

    /// Endpoint that records the calls and returns a caller-picked
    /// script of outcomes.
    struct ScriptedEndpoint {
        transport: String,
        script: Vec<Result<DeliveryReceipt, DeliveryError>>,
        cursor: AtomicUsize,
    }

    impl ScriptedEndpoint {
        fn new(
            transport: &str,
            script: Vec<Result<DeliveryReceipt, DeliveryError>>,
        ) -> Arc<Self> {
            Arc::new(Self {
                transport: transport.into(),
                script,
                cursor: AtomicUsize::new(0),
            })
        }
    }

    impl ContactEndpoint for ScriptedEndpoint {
        fn transport_id(&self) -> &str {
            &self.transport
        }
        fn deliver<'a>(&'a self, _challenge: &'a Challenge) -> DeliveryFuture<'a> {
            let idx = self.cursor.fetch_add(1, Ordering::SeqCst);
            let result = self.script[idx].clone();
            Box::pin(async move { result })
        }
    }

    fn sample_challenge() -> Challenge {
        Challenge {
            id: ChallengeId::new("HC-1"),
            request_id: RequestId::new("FC-1"),
            action_class: "test".into(),
            prompt: None,
            expires_at: 100,
        }
    }

    fn ok(id: &str) -> Result<DeliveryReceipt, DeliveryError> {
        Ok(DeliveryReceipt {
            delivery_id: id.into(),
            delivered_at: 50,
        })
    }

    fn as_dyn(ep: Arc<ScriptedEndpoint>) -> Box<dyn ContactEndpoint> {
        // Adapter: convert Arc<impl ContactEndpoint> into
        // Box<dyn ContactEndpoint>. Arc is used inside the test so
        // the caller can still read `cursor` post-dispatch.
        struct Deref(Arc<ScriptedEndpoint>);
        impl ContactEndpoint for Deref {
            fn transport_id(&self) -> &str {
                self.0.transport_id()
            }
            fn deliver<'a>(&'a self, c: &'a Challenge) -> DeliveryFuture<'a> {
                self.0.deliver(c)
            }
        }
        Box::new(Deref(ep))
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        use std::sync::Arc;
        use std::task::{Context, Poll, Wake, Waker};
        struct Noop;
        impl Wake for Noop {
            fn wake(self: Arc<Self>) {}
        }
        let waker = Waker::from(Arc::new(Noop));
        let mut cx = Context::from_waker(&waker);
        let mut f = Pin::from(Box::new(f));
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    #[test]
    fn empty_endpoint_list_errors() {
        let err = block_on(deliver_via_strategy(
            &DeliveryStrategy::PrimaryOnly,
            &[],
            &sample_challenge(),
        ))
        .unwrap_err();
        assert_eq!(err, StrategyError::NoEndpoints);
    }

    #[test]
    fn primary_only_stops_at_first_ok() {
        let a = ScriptedEndpoint::new("a", vec![ok("a-1")]);
        let b = ScriptedEndpoint::new("b", vec![ok("b-1")]);
        let endpoints = vec![as_dyn(Arc::clone(&a)), as_dyn(Arc::clone(&b))];
        let out = block_on(deliver_via_strategy(
            &DeliveryStrategy::PrimaryOnly,
            &endpoints,
            &sample_challenge(),
        ))
        .unwrap();
        assert!(out.satisfied);
        assert_eq!(out.receipts.len(), 1);
        assert_eq!(a.cursor.load(Ordering::SeqCst), 1);
        assert_eq!(b.cursor.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn primary_only_escalates_on_unreachable() {
        let a = ScriptedEndpoint::new(
            "a",
            vec![Err(DeliveryError::Unreachable("offline".into()))],
        );
        let b = ScriptedEndpoint::new("b", vec![ok("b-1")]);
        let endpoints = vec![as_dyn(Arc::clone(&a)), as_dyn(Arc::clone(&b))];
        let out = block_on(deliver_via_strategy(
            &DeliveryStrategy::PrimaryOnly,
            &endpoints,
            &sample_challenge(),
        ))
        .unwrap();
        assert!(out.satisfied);
        assert_eq!(out.receipts.len(), 2);
    }

    #[test]
    fn primary_only_stops_at_rejected() {
        // Rejected is not retryable — the dispatcher must stop.
        let a = ScriptedEndpoint::new(
            "a",
            vec![Err(DeliveryError::Rejected("quiet hours".into()))],
        );
        let b = ScriptedEndpoint::new("b", vec![ok("b-1")]);
        let endpoints = vec![as_dyn(Arc::clone(&a)), as_dyn(Arc::clone(&b))];
        let out = block_on(deliver_via_strategy(
            &DeliveryStrategy::PrimaryOnly,
            &endpoints,
            &sample_challenge(),
        ))
        .unwrap();
        assert!(!out.satisfied);
        assert_eq!(out.receipts.len(), 1);
        assert_eq!(b.cursor.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn broadcast_all_calls_every_endpoint() {
        let a = ScriptedEndpoint::new("a", vec![ok("a-1")]);
        let b = ScriptedEndpoint::new(
            "b",
            vec![Err(DeliveryError::Unreachable("offline".into()))],
        );
        let c = ScriptedEndpoint::new("c", vec![ok("c-1")]);
        let endpoints = vec![
            as_dyn(Arc::clone(&a)),
            as_dyn(Arc::clone(&b)),
            as_dyn(Arc::clone(&c)),
        ];
        let out = block_on(deliver_via_strategy(
            &DeliveryStrategy::BroadcastAll,
            &endpoints,
            &sample_challenge(),
        ))
        .unwrap();
        assert!(out.satisfied);
        assert_eq!(out.receipts.len(), 3);
        assert_eq!(a.cursor.load(Ordering::SeqCst), 1);
        assert_eq!(b.cursor.load(Ordering::SeqCst), 1);
        assert_eq!(c.cursor.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn broadcast_all_reports_not_satisfied_when_every_endpoint_fails() {
        let a = ScriptedEndpoint::new(
            "a",
            vec![Err(DeliveryError::Unreachable("offline".into()))],
        );
        let b = ScriptedEndpoint::new(
            "b",
            vec![Err(DeliveryError::Rejected("quiet".into()))],
        );
        let endpoints = vec![as_dyn(Arc::clone(&a)), as_dyn(Arc::clone(&b))];
        let out = block_on(deliver_via_strategy(
            &DeliveryStrategy::BroadcastAll,
            &endpoints,
            &sample_challenge(),
        ))
        .unwrap();
        assert!(!out.satisfied);
    }

    #[test]
    fn quorum_stub_is_unimplemented() {
        let a = ScriptedEndpoint::new("a", vec![ok("a-1")]);
        let endpoints = vec![as_dyn(a)];
        let err = block_on(deliver_via_strategy(
            &DeliveryStrategy::Quorum { threshold: 2 },
            &endpoints,
            &sample_challenge(),
        ))
        .unwrap_err();
        assert_eq!(err, StrategyError::Unimplemented);
    }

    #[test]
    fn quorum_zero_threshold_rejected() {
        let a = ScriptedEndpoint::new("a", vec![ok("a-1")]);
        let endpoints = vec![as_dyn(a)];
        let err = block_on(deliver_via_strategy(
            &DeliveryStrategy::Quorum { threshold: 0 },
            &endpoints,
            &sample_challenge(),
        ))
        .unwrap_err();
        assert_eq!(err, StrategyError::InvalidQuorumThreshold);
    }
}
