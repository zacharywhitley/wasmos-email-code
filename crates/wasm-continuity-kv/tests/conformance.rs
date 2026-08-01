//! [`wasm_continuity_conformance`] fixture and runner for
//! [`KvResourceProfile`].
//!
//! Seeds a namespace and one committed op so freeze / restore /
//! reconcile-effect all have real state to work against, then runs the
//! full scenario matrix.

use wasm_continuity::{
    EffectState, EffectStatus, ReplayPolicy, ResourceProfile,
};
use wasm_continuity_conformance::{assert_conformant, ProfileFixture};
use wasm_continuity_kv::{KvResourceProfile, PROFILE_NAME};
use wasm_continuity_kv_backend::{KvOp, KvOpKind};

const NAMESPACE: &str = "conformance";
const SEEDED_OP_ID: &str = "conf-op-1";
const SEEDED_IDEMPOTENCY_KEY: &str = "conf-idem-1";

struct KvFixture {
    profile: KvResourceProfile,
}

impl KvFixture {
    fn new() -> Self {
        Self {
            profile: KvResourceProfile::new(),
        }
    }
}

impl ProfileFixture for KvFixture {
    fn profile(&self) -> &dyn ResourceProfile {
        &self.profile
    }

    fn seed_valid_resource(&self) -> String {
        self.profile.create_namespace(NAMESPACE);
        // Idempotent by op-id: the framework may seed more than once per
        // scenario; the KV backend dedupes on `KvOp::id`.
        let op = KvOp {
            id: SEEDED_OP_ID.to_owned(),
            idempotency_key: Some(SEEDED_IDEMPOTENCY_KEY.to_owned()),
            kind: KvOpKind::Put {
                namespace: NAMESPACE.to_owned(),
                key: "k".to_owned(),
                value: b"v".to_vec(),
            },
        };
        let _ = self.profile.apply(op);
        NAMESPACE.to_owned()
    }

    fn seed_valid_effect(&self, logical_id: &str) -> Option<EffectState> {
        Some(EffectState {
            operation_id: SEEDED_OP_ID.to_owned(),
            profile: PROFILE_NAME.to_owned(),
            resource: logical_id.to_owned(),
            status: EffectStatus::Indeterminate,
            idempotency_key: Some(SEEDED_IDEMPOTENCY_KEY.to_owned()),
            replay_policy: ReplayPolicy::Query,
            payload: Vec::new(),
        })
    }

    fn fresh_destination_profile(&self) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
        // A fresh KV starts empty; `restore_resource` will install the
        // snapshotted store contents wholesale.
        Some(Box::new(KvResourceProfile::new()))
    }
}

#[test]
fn profile_is_conformant() {
    assert_conformant(&KvFixture::new());
}
