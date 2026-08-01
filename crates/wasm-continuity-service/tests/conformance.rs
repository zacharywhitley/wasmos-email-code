//! [`wasm_continuity_conformance`] fixture and runner for
//! [`ServiceResourceProfile`].
//!
//! Seeds a subscription against a shared [`InMemoryBroker`] and records
//! a matching [`SubscriptionIntent`] so freeze reads valid state and
//! restore's [`InMemoryBroker::resume`] call succeeds. The fresh
//! destination profile is deliberately constructed against the *same*
//! broker `Arc` as the source: a subscription can only resume on a
//! destination broker that already knows the id, which mirrors how a
//! real durable subscription round-trips — the message log is external
//! to both endpoints.

use std::sync::Arc;

use wasm_continuity::{EffectState, EffectStatus, ReplayPolicy, ResourceProfile};
use wasm_continuity_conformance::{assert_conformant, ProfileFixture};
use wasm_continuity_service::{
    InMemoryBroker, ServiceResourceProfile, SubscriptionIntent, PROFILE_NAME,
};

const SEEDED_SUB_ID: &str = "conf-sub-1";
const SEEDED_SERVICE_URL: &str = "svc://conformance/orders";

struct ServiceFixture {
    broker: Arc<InMemoryBroker>,
    profile: ServiceResourceProfile,
}

impl ServiceFixture {
    fn new() -> Self {
        let broker = Arc::new(InMemoryBroker::new());
        broker.subscribe(SEEDED_SUB_ID, SEEDED_SERVICE_URL);
        let profile = ServiceResourceProfile::new(Arc::clone(&broker));
        Self { broker, profile }
    }
}

impl ProfileFixture for ServiceFixture {
    fn profile(&self) -> &dyn ResourceProfile {
        &self.profile
    }

    fn seed_valid_resource(&self) -> String {
        // `record` overwrites any prior intent under the same id;
        // repeated seeding leaves the fixture in the same shape.
        self.profile.record(
            SEEDED_SUB_ID,
            SubscriptionIntent {
                service_url: SEEDED_SERVICE_URL.to_owned(),
                subscription_id: SEEDED_SUB_ID.to_owned(),
                last_acked_offset: None,
                subscription_config: b"topic=orders".to_vec(),
            },
        );
        SEEDED_SUB_ID.to_owned()
    }

    fn seed_valid_effect(&self, logical_id: &str) -> Option<EffectState> {
        // Any effect with a matching profile name reconciles to
        // `Ignored` — good enough to satisfy the framework's
        // "reconcile-valid-effect" scenario.
        Some(EffectState {
            operation_id: "conf-svc-op-1".to_owned(),
            profile: PROFILE_NAME.to_owned(),
            resource: logical_id.to_owned(),
            status: EffectStatus::Indeterminate,
            idempotency_key: None,
            replay_policy: ReplayPolicy::Never,
            payload: Vec::new(),
        })
    }

    fn fresh_destination_profile(&self) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
        // Share the broker: `restore_resource` calls `broker.resume`,
        // which returns `Refused` unless the subscription id is known
        // to this broker. Sharing the `Arc` models a real durable
        // subscription's shared log.
        Some(Box::new(ServiceResourceProfile::new(Arc::clone(
            &self.broker,
        ))))
    }
}

#[test]
fn profile_is_conformant() {
    assert_conformant(&ServiceFixture::new());
}
