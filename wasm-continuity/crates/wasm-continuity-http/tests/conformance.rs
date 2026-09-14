//! [`wasm_continuity_conformance`] fixture and runner for
//! [`HttpResourceProfile`].
//!
//! Seeds a stubbed endpoint, dispatches one op through the profile so
//! the journal has a real entry, then runs the scenario matrix.
//! `fresh_destination_profile` returns a wholly independent client —
//! the HTTP profile ships its journal in `freeze_resource`, and
//! `restore_resource` installs it into a fresh client on the
//! destination.

use wasm_continuity::{EffectState, EffectStatus, ReplayPolicy, ResourceProfile};
use wasm_continuity_conformance::{assert_conformant, ProfileFixture};
use wasm_continuity_http::{
    HttpMethod, HttpOp, HttpRequest, HttpResourceProfile, HttpResponse, PROFILE_NAME,
};

const SEEDED_ENDPOINT: &str = "https://conformance.example.com/probe";
const SEEDED_OP_ID: &str = "conf-http-op-1";
const SEEDED_IDEMPOTENCY_KEY: &str = "conf-http-idem-1";

struct HttpFixture {
    profile: HttpResourceProfile,
}

impl HttpFixture {
    fn new() -> Self {
        let profile = HttpResourceProfile::new();
        profile.stub(
            |req| req.url == SEEDED_ENDPOINT,
            HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"ok".to_vec(),
            },
        );
        Self { profile }
    }
}

impl ProfileFixture for HttpFixture {
    fn profile(&self) -> &dyn ResourceProfile {
        &self.profile
    }

    fn seed_valid_resource(&self) -> String {
        // Idempotent by op-id: the client dedupes on `HttpOp::id`, so
        // repeated dispatch returns the recorded journal entry.
        let op = HttpOp {
            id: SEEDED_OP_ID.to_owned(),
            idempotency_key: Some(SEEDED_IDEMPOTENCY_KEY.to_owned()),
            request: HttpRequest {
                method: HttpMethod::Get,
                url: SEEDED_ENDPOINT.to_owned(),
                headers: Vec::new(),
                body: Vec::new(),
            },
        };
        let _ = self.profile.dispatch(op);
        SEEDED_ENDPOINT.to_owned()
    }

    fn seed_valid_effect(&self, _logical_id: &str) -> Option<EffectState> {
        Some(EffectState {
            operation_id: SEEDED_OP_ID.to_owned(),
            profile: PROFILE_NAME.to_owned(),
            resource: SEEDED_ENDPOINT.to_owned(),
            status: EffectStatus::Indeterminate,
            idempotency_key: Some(SEEDED_IDEMPOTENCY_KEY.to_owned()),
            replay_policy: ReplayPolicy::Query,
            payload: Vec::new(),
        })
    }

    fn fresh_destination_profile(&self) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
        Some(Box::new(HttpResourceProfile::new()))
    }
}

#[test]
fn profile_is_conformant() {
    assert_conformant(&HttpFixture::new());
}
