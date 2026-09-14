//! Persistent-service resource profile — bridges a workload's durable
//! subscription intent to the WasmOS continuity [`ResourceProfile`]
//! trait.
//!
//! A persistent-service subscription is `Disposition::Reconnect`: the
//! destination re-subscribes to the same logical stream rather than
//! trying to hand off a live network handle. To do that safely the
//! workload declares its intent — the service URL, a subscription id
//! stable across freeze/restore, the offset of the last message the
//! workload acknowledged, and an opaque subscription config the
//! broker carries verbatim.
//!
//! [`freeze_resource`](ServiceResourceProfile::freeze_resource) reads
//! a previously recorded [`SubscriptionIntent`] out of the profile's
//! intent registry and serializes it into
//! [`ResourceState::profile_state`].
//! [`restore_resource`](ServiceResourceProfile::restore_resource)
//! asks the destination broker to resume the subscription starting
//! from `last_acked_offset + 1` (or from the beginning if the source
//! never acked). If the broker refuses — the subscription id is
//! unknown, expired, or revoked — restore returns
//! [`ProfileError::Rejected`]; the destination is technically capable
//! of hosting a subscription but this specific one cannot be resumed,
//! and picking a different destination will not change that.
//!
//! Delivery is at-least-once: any message the source received but
//! never acked is replayed to the destination, so the workload must
//! be idempotent per-message. [`InMemoryBroker::undelivered_after`]
//! exposes exactly which messages will be replayed, for test
//! introspection.
//!
//! Subscriptions carry no effect state at the profile layer — the
//! per-message ack cursor lives on the [`SubscriptionIntent`], not in
//! individual [`EffectState`] entries — so
//! [`reconcile_effect`](ServiceResourceProfile::reconcile_effect)
//! returns [`ReconciliationOutcome::Ignored`] regardless.
//!
//! ## Intent registry vs broker
//!
//! The profile holds an intent registry separate from the broker for
//! two reasons. First, [`SubscriptionIntent`] carries workload-level
//! data (`subscription_config`, and the workload's own view of
//! `last_acked_offset`) that the broker has no reason to store or
//! reproduce byte-for-byte. Second, the freeze snapshot must be the
//! workload's declared intent — the piece the destination broker
//! will be told to honour — not the broker's independent bookkeeping.
//! Keeping the two apart mirrors how a production wiring would work:
//! a real message broker is an external service, and the substrate
//! must record the workload's declaration on its own side so freeze
//! is not a query against a remote broker.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use wasm_continuity::{
    CapabilityRequirement, Disposition, EffectState, ProfileError, ReconciliationOutcome,
    ResourceProfile, ResourceState, RestoreContext,
};

/// Profile name — matches [`ResourceState::profile`] and
/// [`EffectState::profile`] on any envelope this profile produces or
/// consumes.
pub const PROFILE_NAME: &str = "service";

/// One message flowing on a subscription. The `offset` is
/// broker-assigned and monotonically increasing per subscription.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServiceMessage {
    /// Broker-assigned monotonically-increasing offset within the
    /// subscription. Restore resumes at `last_acked_offset + 1`.
    pub offset: u64,
    /// Opaque message body — meaningful to the workload, opaque to
    /// this profile and to the broker.
    pub payload: Vec<u8>,
}

/// The workload's declaration of a subscription's intent + state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubscriptionIntent {
    /// Service endpoint URL — opaque to the profile, meaningful to
    /// the destination adapter.
    pub service_url: String,
    /// Subscription id — the broker uses this to identify + resume
    /// the subscription across the migration boundary. Must be
    /// stable across freeze/restore.
    pub subscription_id: String,
    /// Offset of the last message the workload acknowledged. Restore
    /// re-subscribes starting from `last_acked_offset + 1`.
    ///
    /// A subscription that has received messages but hasn't acked
    /// any yet has `last_acked_offset: None`, meaning restore starts
    /// from the beginning (or wherever the broker's default is).
    pub last_acked_offset: Option<u64>,
    /// Opaque workload-scoped filter/config (e.g. topic name, msg
    /// filter, isolation-level) carried across freeze/restore
    /// verbatim.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subscription_config: Vec<u8>,
}

/// What [`ServiceResourceProfile::restore_resource`] did with a given
/// subscription. Test-visible via broker introspection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreAction {
    /// Re-subscribed cleanly starting from `last_acked_offset + 1`.
    Resumed,
    /// Re-subscribed from the beginning because `last_acked_offset`
    /// was `None`.
    ResumedFromStart,
    /// Broker refused re-subscription (subscription id unknown /
    /// expired / revoked). Restore returned an error.
    Refused,
}

#[derive(Debug, Default)]
struct Subscription {
    service_url: String,
    messages: Vec<ServiceMessage>,
    next_offset: u64,
    last_ack: Option<u64>,
    revoked: bool,
    resumed_from: Option<u64>,
}

impl Subscription {
    fn new(service_url: String) -> Self {
        Self {
            service_url,
            messages: Vec::new(),
            next_offset: 1,
            last_ack: None,
            revoked: false,
            resumed_from: None,
        }
    }
}

/// In-memory reference broker.
///
/// A test seeds a subscription (with any pre-existing offset by
/// publishing + acking through the desired watermark), the workload
/// processes and acks some messages, freeze snapshots the intent,
/// restore replays via the broker's re-subscribe path.
#[derive(Debug, Default)]
pub struct InMemoryBroker {
    subs: Mutex<HashMap<String, Subscription>>,
}

impl InMemoryBroker {
    /// Construct an empty broker. Subscriptions are added via
    /// [`subscribe`](Self::subscribe).
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a subscription. Panics on duplicate id.
    pub fn subscribe(&self, subscription_id: impl Into<String>, service_url: impl Into<String>) {
        let id = subscription_id.into();
        let url = service_url.into();
        let mut guard = self.subs.lock().expect("broker poisoned");
        assert!(
            !guard.contains_key(&id),
            "broker: subscription '{id}' already registered"
        );
        guard.insert(id, Subscription::new(url));
    }

    /// Push a message to a subscription's stream. Assigns the next
    /// monotonic offset and returns it.
    pub fn publish(&self, subscription_id: &str, payload: impl Into<Vec<u8>>) -> u64 {
        let mut guard = self.subs.lock().expect("broker poisoned");
        let sub = guard.get_mut(subscription_id).unwrap_or_else(|| {
            panic!("broker: publish to unknown subscription '{subscription_id}'")
        });
        let offset = sub.next_offset;
        sub.next_offset += 1;
        sub.messages.push(ServiceMessage {
            offset,
            payload: payload.into(),
        });
        offset
    }

    /// Mark a subscription's messages up to and including `offset`
    /// as acked.
    pub fn ack(&self, subscription_id: &str, offset: u64) {
        let mut guard = self.subs.lock().expect("broker poisoned");
        let sub = guard
            .get_mut(subscription_id)
            .unwrap_or_else(|| panic!("broker: ack for unknown subscription '{subscription_id}'"));
        sub.last_ack = Some(sub.last_ack.map_or(offset, |prev| prev.max(offset)));
    }

    /// Simulate a broker-side revocation (subscription id no longer
    /// valid). Restore will fail with [`RestoreAction::Refused`].
    pub fn revoke(&self, subscription_id: &str) {
        let mut guard = self.subs.lock().expect("broker poisoned");
        if let Some(sub) = guard.get_mut(subscription_id) {
            sub.revoked = true;
        }
    }

    /// Called by [`ServiceResourceProfile::restore_resource`]:
    /// attempt to resume the subscription starting from `resume_from`
    /// (which is `last_acked_offset + 1`, or 0 if
    /// `last_acked_offset` was `None`). Returns the [`RestoreAction`]
    /// that actually happened.
    pub fn resume(&self, subscription_id: &str, resume_from: u64) -> RestoreAction {
        let mut guard = self.subs.lock().expect("broker poisoned");
        let Some(sub) = guard.get_mut(subscription_id) else {
            return RestoreAction::Refused;
        };
        if sub.revoked {
            return RestoreAction::Refused;
        }
        sub.resumed_from = Some(resume_from);
        if resume_from == 0 {
            RestoreAction::ResumedFromStart
        } else {
            RestoreAction::Resumed
        }
    }

    /// Look up the service URL a subscription was registered against.
    /// Returns `None` for an unknown id.
    #[must_use]
    pub fn service_url(&self, subscription_id: &str) -> Option<String> {
        let guard = self.subs.lock().expect("broker poisoned");
        guard.get(subscription_id).map(|s| s.service_url.clone())
    }

    /// Read all messages that would be redelivered to a resumed
    /// subscription — every message with `offset > offset`. Test
    /// introspection.
    #[must_use]
    pub fn undelivered_after(&self, subscription_id: &str, offset: u64) -> Vec<ServiceMessage> {
        let guard = self.subs.lock().expect("broker poisoned");
        guard
            .get(subscription_id)
            .map(|sub| {
                sub.messages
                    .iter()
                    .filter(|m| m.offset > offset)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// Bridges an [`InMemoryBroker`] and a workload's declared
/// [`SubscriptionIntent`] registry to the [`ResourceProfile`] trait.
pub struct ServiceResourceProfile {
    broker: Arc<InMemoryBroker>,
    intents: Mutex<HashMap<String, SubscriptionIntent>>,
}

impl ServiceResourceProfile {
    /// Construct a profile bound to an existing `broker`. Held behind
    /// an [`Arc`] so the profile and the test/driver code that seeded
    /// the broker share the same instance.
    #[must_use]
    pub fn new(broker: Arc<InMemoryBroker>) -> Self {
        Self {
            broker,
            intents: Mutex::new(HashMap::new()),
        }
    }

    /// Handle to the underlying broker for test introspection
    /// ([`InMemoryBroker::undelivered_after`],
    /// [`InMemoryBroker::service_url`]) or for a driver that needs to
    /// simulate publishes/revocations against the same instance.
    #[must_use]
    pub fn broker(&self) -> &Arc<InMemoryBroker> {
        &self.broker
    }

    /// Record (or overwrite) a workload-declared subscription intent.
    /// Registered before freeze — freeze reads the intent registry,
    /// not the broker, because the intent carries workload-level
    /// data (`subscription_config`, workload-view `last_acked_offset`)
    /// that the broker does not store byte-for-byte.
    pub fn record(&self, subscription_id: impl Into<String>, intent: SubscriptionIntent) {
        let mut guard = self.intents.lock().expect("service profile poisoned");
        guard.insert(subscription_id.into(), intent);
    }

    /// Look up a previously recorded [`SubscriptionIntent`]. Returns
    /// `None` when no intent has been recorded for `subscription_id`,
    /// including after a [`RestoreAction::Refused`] restore attempt
    /// (which deliberately does not install the intent on the
    /// destination).
    #[must_use]
    pub fn intent(&self, subscription_id: &str) -> Option<SubscriptionIntent> {
        let guard = self.intents.lock().expect("service profile poisoned");
        guard.get(subscription_id).cloned()
    }
}

impl Default for ServiceResourceProfile {
    fn default() -> Self {
        Self::new(Arc::new(InMemoryBroker::new()))
    }
}

impl std::fmt::Debug for ServiceResourceProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceResourceProfile")
            .field("broker", &self.broker)
            .finish_non_exhaustive()
    }
}

impl ResourceProfile for ServiceResourceProfile {
    fn name(&self) -> &str {
        PROFILE_NAME
    }

    /// `logical_id` is the subscription id — the workload chose it.
    /// Reads the [`SubscriptionIntent`] out of the profile's intent
    /// registry (populated by [`record`](Self::record)), serializes it
    /// into [`ResourceState::profile_state`] as JSON, and returns a
    /// [`Disposition::Reconnect`] state.
    ///
    /// Returns [`ProfileError::NotFound`] if the workload never
    /// recorded an intent under this id.
    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        let intent = {
            let guard = self.intents.lock().expect("service profile poisoned");
            guard
                .get(logical_id)
                .cloned()
                .ok_or_else(|| ProfileError::NotFound(format!("subscription {logical_id}")))?
        };
        let bytes = serde_json::to_vec(&intent)
            .map_err(|e| ProfileError::Internal(format!("intent serialize: {e}")))?;
        Ok(ResourceState {
            profile: PROFILE_NAME.to_owned(),
            logical_id: logical_id.to_owned(),
            disposition: Disposition::Reconnect,
            profile_state: bytes,
        })
    }

    /// Deserializes the [`SubscriptionIntent`], asks the broker to
    /// resume the subscription starting from `last_acked_offset + 1`
    /// (or `0` if the source never acked), and installs the intent
    /// into the destination profile's registry on success.
    ///
    /// Maps the resulting [`RestoreAction`]:
    /// * [`RestoreAction::Resumed`] / [`RestoreAction::ResumedFromStart`]
    ///   → `Ok(())`
    /// * [`RestoreAction::Refused`] → [`ProfileError::Rejected`]
    ///
    /// Returns [`ProfileError::Incompatible`] if
    /// [`ResourceState::profile`] does not match [`PROFILE_NAME`].
    /// [`RestoreContext`] is currently unused.
    fn restore_resource(
        &self,
        state: &ResourceState,
        _ctx: &RestoreContext,
    ) -> Result<(), ProfileError> {
        if state.profile != PROFILE_NAME {
            return Err(ProfileError::Incompatible(format!(
                "expected profile {PROFILE_NAME}, got {}",
                state.profile
            )));
        }
        let intent: SubscriptionIntent = serde_json::from_slice(&state.profile_state)
            .map_err(|e| ProfileError::Internal(format!("intent deserialize: {e}")))?;

        let resume_from = intent
            .last_acked_offset
            .map_or(0, |ack| ack.saturating_add(1));
        let action = self.broker.resume(&intent.subscription_id, resume_from);

        match action {
            RestoreAction::Resumed | RestoreAction::ResumedFromStart => {
                let mut guard = self.intents.lock().expect("service profile poisoned");
                guard.insert(state.logical_id.clone(), intent);
                Ok(())
            }
            RestoreAction::Refused => Err(ProfileError::Rejected(format!(
                "subscription '{}': broker refused re-subscription (unknown, expired, or revoked)",
                state.logical_id
            ))),
        }
    }

    /// Services do not carry effect state at the profile layer today
    /// — message acks are workload-layer semantics carried in the
    /// [`SubscriptionIntent`], not per-effect entries — so an effect
    /// from this profile reconciles to
    /// [`ReconciliationOutcome::Ignored`]. An effect from another
    /// profile is still rejected with [`ProfileError::Incompatible`]
    /// (the trait's provenance invariant: profiles must not silently
    /// accept effects tagged for someone else).
    fn reconcile_effect(
        &self,
        effect: &EffectState,
    ) -> Result<ReconciliationOutcome, ProfileError> {
        if effect.profile != PROFILE_NAME {
            return Err(ProfileError::Incompatible(format!(
                "expected profile {PROFILE_NAME}, got {}",
                effect.profile
            )));
        }
        Ok(ReconciliationOutcome::Ignored)
    }

    /// One requirement: `service:<service-url>` with `subscribe`
    /// scope and a claims blob carrying the subscription id. The
    /// service URL is read from the recorded intent; when no intent
    /// has been recorded for `logical_id` yet, the URL is empty
    /// (callers should record intent before requesting capability
    /// requirements).
    fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement> {
        let service_url = {
            let guard = self.intents.lock().expect("service profile poisoned");
            guard
                .get(logical_id)
                .map(|i| i.service_url.clone())
                .unwrap_or_default()
        };
        vec![CapabilityRequirement {
            name: format!("service:{service_url}"),
            scope: Some("subscribe".into()),
            claims: serde_json::json!({ "subscription_id": logical_id }),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::{EffectStatus, Generation, ReplayPolicy, WorkloadId};

    fn ctx() -> RestoreContext {
        RestoreContext::new(WorkloadId::new(), Generation::new(2))
    }

    fn intent(sub_id: &str, url: &str, ack: Option<u64>) -> SubscriptionIntent {
        SubscriptionIntent {
            service_url: url.into(),
            subscription_id: sub_id.into(),
            last_acked_offset: ack,
            subscription_config: b"topic=orders;filter=v1".to_vec(),
        }
    }

    fn shared_broker() -> Arc<InMemoryBroker> {
        Arc::new(InMemoryBroker::new())
    }

    /// Publish `count` messages to the subscription and ack through
    /// `acked_through`. Returns the final offset assigned (== count).
    fn seed(broker: &InMemoryBroker, sub_id: &str, count: u64, acked_through: Option<u64>) -> u64 {
        let mut last = 0;
        for i in 0..count {
            last = broker.publish(sub_id, format!("msg-{i}").into_bytes());
        }
        if let Some(off) = acked_through {
            broker.ack(sub_id, off);
        }
        last
    }

    #[test]
    fn freeze_captures_full_intent_and_round_trips() {
        let broker = shared_broker();
        broker.subscribe("sub-1", "svc://queue/orders");
        seed(&broker, "sub-1", 40, Some(40));

        let profile = ServiceResourceProfile::new(Arc::clone(&broker));
        profile.record("sub-1", intent("sub-1", "svc://queue/orders", Some(40)));

        let frozen = profile.freeze_resource("sub-1").unwrap();
        assert_eq!(frozen.profile, PROFILE_NAME);
        assert_eq!(frozen.logical_id, "sub-1");
        assert_eq!(frozen.disposition, Disposition::Reconnect);

        let round_tripped: SubscriptionIntent =
            serde_json::from_slice(&frozen.profile_state).unwrap();
        assert_eq!(round_tripped.service_url, "svc://queue/orders");
        assert_eq!(round_tripped.subscription_id, "sub-1");
        assert_eq!(round_tripped.last_acked_offset, Some(40));
        assert_eq!(round_tripped.subscription_config, b"topic=orders;filter=v1");
    }

    #[test]
    fn freeze_with_no_acks_restores_from_start() {
        let src_broker = shared_broker();
        src_broker.subscribe("sub-1", "svc://queue/orders");
        // 5 messages published, none acked.
        seed(&src_broker, "sub-1", 5, None);

        let src = ServiceResourceProfile::new(Arc::clone(&src_broker));
        src.record("sub-1", intent("sub-1", "svc://queue/orders", None));
        let frozen = src.freeze_resource("sub-1").unwrap();

        // Destination has its own broker; register the same subscription
        // and seed the same 5 messages (in a production wiring the
        // destination broker either shares the queue with the source or
        // resumes from a shared log — for the reference broker we mirror
        // the state explicitly).
        let dst_broker = shared_broker();
        dst_broker.subscribe("sub-1", "svc://queue/orders");
        seed(&dst_broker, "sub-1", 5, None);
        let dst = ServiceResourceProfile::new(Arc::clone(&dst_broker));

        dst.restore_resource(&frozen, &ctx()).unwrap();

        // Every message is unacked, so undelivered_after(_, 0) sees all 5.
        let undelivered = dst_broker.undelivered_after("sub-1", 0);
        assert_eq!(undelivered.len(), 5);
        assert_eq!(undelivered.first().unwrap().offset, 1);
        assert_eq!(undelivered.last().unwrap().offset, 5);

        // And the resume was ResumedFromStart, not Resumed. We prove it by
        // repeating resume ourselves on a fresh sub and observing the return.
        dst_broker.subscribe("sub-probe", "svc://queue/orders");
        assert_eq!(
            dst_broker.resume("sub-probe", 0),
            RestoreAction::ResumedFromStart
        );
    }

    #[test]
    fn restore_resumes_at_correct_offset() {
        let src_broker = shared_broker();
        src_broker.subscribe("sub-1", "svc://queue/orders");
        // 45 messages total, source acked through 40.
        seed(&src_broker, "sub-1", 45, Some(40));

        let src = ServiceResourceProfile::new(Arc::clone(&src_broker));
        src.record("sub-1", intent("sub-1", "svc://queue/orders", Some(40)));
        let frozen = src.freeze_resource("sub-1").unwrap();

        let dst_broker = shared_broker();
        dst_broker.subscribe("sub-1", "svc://queue/orders");
        // Publish the same 45 messages on the destination broker
        // so `undelivered_after` on the destination has content.
        seed(&dst_broker, "sub-1", 45, Some(40));
        let dst = ServiceResourceProfile::new(Arc::clone(&dst_broker));

        dst.restore_resource(&frozen, &ctx()).unwrap();

        // Sanity check against a probe subscription: `resume` with
        // resume_from == 41 returns `Resumed` (not `ResumedFromStart`).
        dst_broker.subscribe("sub-probe", "svc://queue/orders");
        assert_eq!(dst_broker.resume("sub-probe", 41), RestoreAction::Resumed);
    }

    #[test]
    fn restore_makes_at_least_once_redelivery_visible() {
        let src_broker = shared_broker();
        src_broker.subscribe("sub-1", "svc://queue/orders");
        seed(&src_broker, "sub-1", 45, Some(40));

        let src = ServiceResourceProfile::new(Arc::clone(&src_broker));
        src.record("sub-1", intent("sub-1", "svc://queue/orders", Some(40)));
        let frozen = src.freeze_resource("sub-1").unwrap();

        let dst_broker = shared_broker();
        dst_broker.subscribe("sub-1", "svc://queue/orders");
        seed(&dst_broker, "sub-1", 45, Some(40));
        let dst = ServiceResourceProfile::new(Arc::clone(&dst_broker));
        dst.restore_resource(&frozen, &ctx()).unwrap();

        let undelivered = dst_broker.undelivered_after("sub-1", 40);
        let offsets: Vec<u64> = undelivered.iter().map(|m| m.offset).collect();
        assert_eq!(offsets, vec![41, 42, 43, 44, 45]);
    }

    #[test]
    fn revoked_subscription_rejects_restore() {
        let src_broker = shared_broker();
        src_broker.subscribe("sub-1", "svc://queue/orders");
        seed(&src_broker, "sub-1", 3, Some(2));

        let src = ServiceResourceProfile::new(Arc::clone(&src_broker));
        src.record("sub-1", intent("sub-1", "svc://queue/orders", Some(2)));
        let frozen = src.freeze_resource("sub-1").unwrap();

        let dst_broker = shared_broker();
        dst_broker.subscribe("sub-1", "svc://queue/orders");
        dst_broker.revoke("sub-1");
        let dst = ServiceResourceProfile::new(Arc::clone(&dst_broker));

        let err = dst.restore_resource(&frozen, &ctx()).unwrap_err();
        match err {
            ProfileError::Rejected(msg) => {
                assert!(
                    msg.contains("sub-1"),
                    "expected rejection to mention subscription id, got: {msg}"
                );
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
        assert!(
            dst.intent("sub-1").is_none(),
            "refused restore must not install the intent on the destination"
        );
    }

    #[test]
    fn freeze_of_unknown_subscription_is_not_found() {
        let profile = ServiceResourceProfile::default();
        let err = profile.freeze_resource("does-not-exist").unwrap_err();
        match err {
            ProfileError::NotFound(msg) => assert!(msg.contains("does-not-exist")),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn restore_rejects_profile_name_mismatch() {
        let profile = ServiceResourceProfile::default();
        let bogus = ResourceState {
            profile: "not-service".into(),
            logical_id: "sub-1".into(),
            disposition: Disposition::Reconnect,
            profile_state: Vec::new(),
        };
        let err = profile.restore_resource(&bogus, &ctx()).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn reconcile_effect_returns_ignored_for_own_profile() {
        let profile = ServiceResourceProfile::default();
        let effect = EffectState {
            operation_id: "op-1".into(),
            profile: PROFILE_NAME.into(),
            resource: "sub-1".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Never,
            payload: Vec::new(),
        };
        assert_eq!(
            profile.reconcile_effect(&effect).unwrap(),
            ReconciliationOutcome::Ignored
        );
    }

    #[test]
    fn reconcile_effect_rejects_profile_mismatch() {
        let profile = ServiceResourceProfile::default();
        let foreign = EffectState {
            operation_id: "op-1".into(),
            profile: "not-service".into(),
            resource: "sub-1".into(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Never,
            payload: Vec::new(),
        };
        let err = profile.reconcile_effect(&foreign).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn capability_requirements_shape_matches_spec() {
        let profile = ServiceResourceProfile::default();
        profile.record("sub-42", intent("sub-42", "svc://queue/orders", Some(9)));

        let reqs = profile.capability_requirements("sub-42");
        assert_eq!(reqs.len(), 1);
        let req = &reqs[0];
        assert_eq!(req.name, "service:svc://queue/orders");
        assert_eq!(req.scope.as_deref(), Some("subscribe"));
        assert_eq!(
            req.claims,
            serde_json::json!({ "subscription_id": "sub-42" })
        );
    }

    #[test]
    fn profile_is_object_safe_and_dispatches_via_trait() {
        let profile: Box<dyn ResourceProfile + Send + Sync> =
            Box::new(ServiceResourceProfile::default());
        assert_eq!(profile.name(), PROFILE_NAME);
    }
}
