//! [`wasm_continuity_conformance`] fixture and runner for
//! [`DbResourceProfile`].
//!
//! Seeds an idle session so freeze produces a
//! [`Disposition::Reconnect`] state. `fresh_destination_profile`
//! constructs a wholly independent registry — the DB profile installs
//! the deserialized [`SessionIntent`] into its own registry on restore.

use std::sync::Arc;

use wasm_continuity::ResourceProfile;
use wasm_continuity_conformance::{assert_conformant, ProfileFixture};
use wasm_continuity_db::{
    DbResourceProfile, InFlightTxnPolicy, InProcessSessionRegistry, SessionIntent,
};

const SEEDED_SESSION_ID: &str = "conf-session-1";
const SEEDED_CONNECTION_STRING: &str = "postgres://conformance.local/app";

struct DbFixture {
    registry: Arc<InProcessSessionRegistry>,
    profile: DbResourceProfile,
}

impl DbFixture {
    fn new() -> Self {
        let registry = Arc::new(InProcessSessionRegistry::new());
        let profile = DbResourceProfile::new(Arc::clone(&registry));
        Self { registry, profile }
    }
}

impl ProfileFixture for DbFixture {
    fn profile(&self) -> &dyn ResourceProfile {
        &self.profile
    }

    fn seed_valid_resource(&self) -> String {
        // Idempotent: `record` overwrites any prior entry under the
        // same id, so repeated seeding leaves the fixture unchanged.
        self.registry.record(
            SEEDED_SESSION_ID,
            SessionIntent {
                connection_string: SEEDED_CONNECTION_STRING.to_owned(),
                in_transaction: false,
                in_flight_txn_policy: InFlightTxnPolicy::RollbackAndReconnect,
                session_state: Vec::new(),
            },
        );
        SEEDED_SESSION_ID.to_owned()
    }

    // seed_valid_effect stays at the default `None` — DB sessions do
    // not have an effect journal at this profile layer.

    fn fresh_destination_profile(&self) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
        // A wholly fresh registry: destination is independent of
        // source's session bookkeeping.
        Some(Box::new(DbResourceProfile::new(Arc::new(
            InProcessSessionRegistry::new(),
        ))))
    }
}

#[test]
fn profile_is_conformant() {
    assert_conformant(&DbFixture::new());
}
