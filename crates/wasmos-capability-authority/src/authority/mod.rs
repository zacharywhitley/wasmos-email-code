//! [`CapabilityAuthority`] — the crate's public handle.
//!
//! Owns:
//!
//! - An `Arc<dyn GrantStore>` for durable grant persistence.
//! - An `Arc<dyn Clock>` — the reference clock `check(...)` uses for
//!   expiry filtering. Defaults to [`SystemClock`] via
//!   [`CapabilityAuthority::open`]; tests inject a controllable clock
//!   via [`CapabilityAuthority::open_with_clock`].
//! - A `Mutex<GrantIndex>` — an in-memory mirror of live grants
//!   populated on `open()` (via genesis replay + a `list()` sweep of
//!   any pre-existing store rows) and kept in step by `grant` /
//!   `revoke` calls. The index carries a primary `by_id` map plus a
//!   secondary `by_pk` map keyed by `(principal, capability)` so
//!   `check(...)` is O(1) in the principal+capability lookup and
//!   O(matches) in constraint / expiry / revocation filtering.
//! - A precomputed `Vec<ProcedureDefinition>` — the four §17 CALLs
//!   under the `wasmos.capabilities` schema.
//!
//! # `check(...)` semantics — Slice S3
//!
//! Slice S3 promotes `check(...)` from the S1 always-`Permit` stub to
//! real grant matching. For a request `(principal, capability,
//! constraints)`:
//!
//! 1. The secondary index `by_pk[(principal, capability)]` supplies
//!    every grant id that could satisfy the request.
//! 2. Grants whose `revoked_at` is set are skipped.
//! 3. Grants whose `expires_at` is `<= clock.now_unix()` are skipped.
//! 4. Grants whose stored `constraints` do NOT satisfy every request
//!    constraint (exact `key + value` equality — see
//!    [`constraints_satisfy`]) are skipped.
//!
//! First surviving grant returns [`Decision::Permit`]; an empty
//! survivor set returns [`Decision::Deny`] with a reason string. Reason
//! strings are for operator debugging (INFO-logged at the CALL
//! surface), not for grammar parsing — the S7 central check is
//! contractually bool-only.
//!
//! Typed constraint matching + partial matching (subset / wildcard /
//! typed comparators) are Slice-12+ per ADR-0011 §Non-goals; S3 ships
//! exact `serde_json::Value` equality as the v1 shape.

mod decision;
mod definitions;
mod handle;
mod helpers;
mod index;

pub use decision::{Clock, Decision, GenesisPolicy, SystemClock};
pub use handle::CapabilityAuthority;
pub use helpers::{constraints_satisfy, identity_pattern_matches, network_grant_matches};
pub use index::{AuthorityError, SweepReport};
pub(crate) use definitions::build_definitions;
pub(crate) use index::GrantIndex;

/// Schema every procedure this provider publishes lives under.
///
/// Fixed by ADR-0011 §The four procedures. Exposed as a constant so
/// tests can reference the canonical string without a typo risk.
pub const SCHEMA: &str = "wasmos.capabilities";

/// Central capability the mutating + list procedures gate on. Per
/// ADR-0012 grammar `<ns>:<subsystem>/<action>`; per ADR-0012
/// §Migration, the pre-grammar `wasmos.capability-authority` string
/// rewrites to this form.
pub const CAP_ADMIN: &str = "wasmos:capability-authority/admin";
/// Central capability the `check` procedure gates on (read-only
/// sibling — see ADR-0011 §The four procedures).
pub const CAP_READ: &str = "wasmos:capability-authority/read";

/// ADR-0012 namespace prefix for every `wasmos:capability-authority/*`
/// capability the bootstrap-paradox seed (see
/// [`CapabilityAuthority::check`]) blanket-permits for the
/// well-known genesis principals. Kept as a separate constant so a
/// future `wasmos:capability-authority/subscribe` or similar sub-cap
/// picks up the seed without editing the check path.
pub const CAP_AUTHORITY_PREFIX: &str = "wasmos:capability-authority/";

/// ADR-0025 §Consequences (Capability authority) — capability id
/// grants gate on when a component calls
/// `wasmos:host/network.connect(peer, protocol)`. Matches the
/// ADR-0012 `<namespace>:<subsystem>/<action>` grammar; the
/// constraint set on each grant carries the
/// [`NETWORK_CONNECT_IDENTITY_KEY`] pattern +
/// [`NETWORK_CONNECT_PROTOCOL_KEY`] that scope the grant. Consumers
/// call [`CapabilityAuthority::check_network_connect`] rather than
/// the generic [`CapabilityAuthority::check`] — the specialised path
/// handles the pattern glob and protocol wildcard the generic
/// exact-equality matcher deliberately does not.
pub const CAP_NETWORK_CONNECT: &str = "wasmos:host-network/connect";

/// ADR-0025 §Consequences (S3 extension) — capability id gating per-
/// op `wasmos:host/network.connection.send` calls. Same constraint
/// shape as [`CAP_NETWORK_CONNECT`] (identity-pattern + protocol) so
/// grant authors write a familiar scope; the distinct capability id
/// lets operators grant "may open" without "may write". Consumers
/// call [`CapabilityAuthority::check_network_send`] rather than
/// [`CapabilityAuthority::check`] for the same pattern-matching
/// reasons documented on `check_network_connect`.
pub const CAP_NETWORK_SEND: &str = "wasmos:host-network/send";

/// ADR-0025 §Consequences (S3 extension) — capability id gating per-
/// op `wasmos:host/network.connection.recv` calls. See
/// [`CAP_NETWORK_SEND`] for the shape rationale; separating send
/// from recv lets operators grant read-only or write-only halves of
/// a byte stream, matching the way the WIT surface splits the two.
pub const CAP_NETWORK_RECV: &str = "wasmos:host-network/recv";

/// Constraint key on a `network.connect` grant naming the ADR-0012
/// cap-string pattern the requested `peer` must match. Supports
/// segment-wise glob (`*` matches one `/`-delimited segment) and a
/// bare `*` wildcard that matches any identity — per ADR-0025
/// §Consequences (Capability authority) `wasmos:actor/*/cart`
/// example.
///
/// Reused verbatim by [`CAP_NETWORK_SEND`] / [`CAP_NETWORK_RECV`]
/// grants (ADR-0025 §Consequences S3 extension). A well-formed
/// grant on any of the three capabilities carries this key.
pub const NETWORK_CONNECT_IDENTITY_KEY: &str = "identity-pattern";

/// Constraint key on a `network.connect` grant naming the
/// protocol label the request must match. Literal string OR the
/// bare wildcard `"*"` (matches any protocol) per ADR-0025 §Decision.
///
/// Reused verbatim by [`CAP_NETWORK_SEND`] / [`CAP_NETWORK_RECV`]
/// grants (ADR-0025 §Consequences S3 extension).
pub const NETWORK_CONNECT_PROTOCOL_KEY: &str = "protocol";

/// Well-known service name for the wasmos-runtime process. The
/// bootstrap-paradox seed treats
/// [`PrincipalKind::Service`]`("wasmos-runtime")` as an admin over
/// the authority's own capabilities so genesis replay + enforce=true
/// can bootstrap (see [`CapabilityAuthority::check`]).
pub const BOOTSTRAP_SERVICE_ID: &str = "wasmos-runtime";

#[cfg(test)]
mod tests {
    use super::*;
    use crate::grant::{Constraint, Grant};
    use crate::principal::Principal;
    use crate::store::{GrantStore, SqliteGrantStore};
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use uuid::Uuid;
    use wasmos_capability::CapabilityId;
    use wasmos_sql_types::procedures::{ExecutionClass, ProcedureDefinition};

    /// Deterministic [`Clock`] for the expiry / index tests. Reads
    /// the atomic on each `now_unix` so a single instance can be
    /// advanced from the test body between operations.
    #[derive(Debug, Default)]
    struct TestClock(AtomicU64);
    impl TestClock {
        fn at(t: u64) -> Arc<Self> {
            Arc::new(Self(AtomicU64::new(t)))
        }
        fn set(&self, t: u64) {
            self.0.store(t, Ordering::SeqCst);
        }
    }
    impl Clock for TestClock {
        fn now_unix(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn open_empty() -> Arc<CapabilityAuthority> {
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        Arc::new(CapabilityAuthority::open(store, GenesisPolicy::None).unwrap())
    }

    /// Manufacture a grant with the given knobs and put it through
    /// the store + index of `auth`. Used by the check-semantics
    /// tests so a specific `expires_at` / `revoked_at` / constraint
    /// set can be observed by the index without going through the
    /// CALL surface.
    fn seed_grant(
        auth: &CapabilityAuthority,
        principal: Principal,
        capability: &str,
        constraints: Vec<Constraint>,
        expires_at: Option<u64>,
    ) -> Grant {
        let g = Grant {
            grant_id: Uuid::now_v7(),
            principal,
            capability: CapabilityId::new(capability).unwrap(),
            constraints,
            expires_at,
            granted_by: Principal::service("wasmos-runtime"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        auth.store().put(&g).expect("put seed");
        auth.index.lock().unwrap().insert(g.clone());
        g
    }

    /// S7 audit Recommendation 3 — extends the intrinsics-only
    /// grammar test in `wasmos-runtime` (commit ddd408c) so drift on
    /// a `wasmos.capabilities.*` `required_capability` string is
    /// caught at authorship in this crate's own test suite, before
    /// it ever reaches the SqlService central `CapabilityId::new`
    /// sink.
    ///
    /// Asserts two independent invariants on every
    /// [`ProcedureDefinition`] this authority publishes as its
    /// `ProcedureProvider` surface:
    ///
    /// 1. `wasmos_capability::CapabilityId::new(&s)` accepts the
    ///    string (the parser is intentionally loose — rejects only
    ///    empty / whitespace — so this is the weakest half).
    /// 2. The string matches the ADR-0012 grammar regex
    ///    `^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$`
    ///    — the strong half that would have caught H-1
    ///    (`wasmos.system.admin`) the moment it was authored.
    #[test]
    fn every_required_capability_matches_adr_0012_grammar() {
        use regex::Regex;
        use wasmos_sql_types::procedures::ProcedureProvider;

        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let clock: Arc<dyn Clock> = TestClock::at(0);
        let auth = CapabilityAuthority::open_with_clock(
            store,
            GenesisPolicy::Config(vec![]),
            clock,
        )
        .expect("authority opens with empty genesis");

        let re = Regex::new(
            r"^wasmos:[a-z][a-z0-9-]*/[a-z][a-z0-9-]*(@\d+\.\d+\.\d+)?$",
        )
        .expect("grammar regex compiles");

        for def in auth.procedures() {
            assert!(
                CapabilityId::new(&def.required_capability).is_ok(),
                "{}.{}: required_capability {:?} failed CapabilityId::new parse",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
            assert!(
                re.is_match(&def.required_capability),
                "{}.{}: required_capability {:?} does not match ADR-0012 \
                 grammar `<namespace>:<subsystem>/<action>[@<version>]`",
                def.schema_name,
                def.procedure_name,
                def.required_capability,
            );
        }
    }

    #[test]
    fn open_with_empty_policy_bootstraps_clean() {
        let auth = open_empty();
        assert_eq!(auth.grant_count(), 0);
        // S1 shipped 4 procedures; S8 added `sweep-expired`;
        // ADR-0014 §S4 added `bulk-grant`.
        assert_eq!(auth.definitions.len(), 6);
    }

    #[test]
    fn open_with_config_replays_grants() {
        let seed = Grant {
            grant_id: Uuid::now_v7(),
            principal: Principal::service("wasmos-runtime"),
            capability: CapabilityId::new(CAP_ADMIN).unwrap(),
            constraints: vec![],
            expires_at: None,
            granted_by: Principal::boot("configuration://sha256:test"),
            granted_at: 1,
            revoked_at: None,
            provenance: Some("configuration://sha256:test".into()),
        };
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let auth = CapabilityAuthority::open(
            store,
            GenesisPolicy::Config(vec![seed.clone()]),
        )
        .unwrap();
        assert_eq!(auth.grant_count(), 1);
    }

    #[test]
    fn open_is_idempotent_across_reopen() {
        let seed = Grant {
            grant_id: Uuid::now_v7(),
            principal: Principal::service("wasmos-runtime"),
            capability: CapabilityId::new(CAP_ADMIN).unwrap(),
            constraints: vec![],
            expires_at: None,
            granted_by: Principal::boot("configuration://sha256:test"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        // First open seeds the row.
        let _first = CapabilityAuthority::open(
            store.clone(),
            GenesisPolicy::Config(vec![seed.clone()]),
        )
        .unwrap();
        // Second open with the same seed must not error; the
        // pre-existing row wins on id conflict.
        let second = CapabilityAuthority::open(
            store,
            GenesisPolicy::Config(vec![seed.clone()]),
        )
        .unwrap();
        assert_eq!(second.grant_count(), 1);
    }

    #[test]
    fn open_rehydrates_secondary_index_from_store() {
        // Grants exist in the store from a prior boot. `open` must
        // rebuild `by_pk` on the sweep so `check(...)` reaches them
        // on the very first call.
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let seed = Grant {
            grant_id: Uuid::now_v7(),
            principal: Principal::user("alice"),
            capability: CapabilityId::new("wasmos:component-manager/load").unwrap(),
            constraints: vec![],
            expires_at: None,
            granted_by: Principal::service("wasmos-runtime"),
            granted_at: 1,
            revoked_at: None,
            provenance: None,
        };
        store.put(&seed).unwrap();
        let auth = CapabilityAuthority::open(store, GenesisPolicy::None).unwrap();
        // by_pk must be populated even though no grant() call ran
        // against this authority instance.
        let idx = auth.index.lock().unwrap();
        let ids = idx.ids_for(
            &Principal::user("alice"),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
        );
        assert_eq!(ids, &[seed.grant_id]);
    }

    // ---- Slice-S3 real check semantics ---------------------------------

    #[test]
    fn check_permits_when_matching_live_grant_exists() {
        let auth = open_empty();
        seed_grant(
            &auth,
            Principal::user("alice"),
            "wasmos:component-manager/load",
            vec![],
            None,
        );
        let d = auth.check(
            &Principal::user("alice"),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn check_permit_carries_matched_grant_id() {
        // ADR-0018 threading — the permit arm must carry the id of
        // the grant that satisfied the check so downstream consumers
        // can stamp `capability-id` on audit records.
        let auth = open_empty();
        let g = seed_grant(
            &auth,
            Principal::user("adr18"),
            "wasmos:component-manager/load",
            vec![],
            None,
        );
        let d = auth.check(
            &Principal::user("adr18"),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
            &[],
        );
        assert_eq!(
            d.grant_id(),
            Some(g.grant_id),
            "Permit.grant_id must name the grant that satisfied the check",
        );
    }

    #[test]
    fn bootstrap_paradox_permit_carries_none_grant_id() {
        // The bootstrap-paradox seed is not backed by a store row —
        // Permit.grant_id must be None so consumers do not fabricate
        // a placeholder id that names nothing.
        let auth = open_empty();
        let d = auth.check(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { grant_id: None }));
        assert_eq!(d.grant_id(), None);
    }

    #[test]
    fn deny_grant_id_is_always_none() {
        // Symmetry: Deny.grant_id() returns None so consumers can
        // call the helper unconditionally without a match arm.
        let auth = open_empty();
        let d = auth.check(
            &Principal::user("nobody-at-all"),
            &CapabilityId::new("wasmos:capability-authority/read").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)));
        assert_eq!(d.grant_id(), None);
    }

    #[test]
    fn check_denies_when_no_grant_for_pair() {
        let auth = open_empty();
        let d = auth.check(
            &Principal::user("nobody"),
            &CapabilityId::new("wasmos:capability-authority/read").unwrap(),
            &[],
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny");
        };
        assert!(
            reason.contains("no grants for principal"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_denies_after_revoke() {
        let auth = open_empty();
        let g = seed_grant(
            &auth,
            Principal::user("bob"),
            "wasmos:capability-authority/read",
            vec![],
            None,
        );
        // Soft-revoke via the index (mirrors what handle_revoke does).
        auth.index.lock().unwrap().revoke(g.grant_id, 100);
        let d = auth.check(
            &Principal::user("bob"),
            &CapabilityId::new("wasmos:capability-authority/read").unwrap(),
            &[],
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny");
        };
        assert!(
            reason.contains("all grants revoked"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_denies_when_expired_via_injected_clock() {
        let clock = TestClock::at(50);
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let auth = Arc::new(
            CapabilityAuthority::open_with_clock(store, GenesisPolicy::None, clock.clone())
                .unwrap(),
        );
        // Grant expires at t=100. Clock at 50 → permit.
        let _g = seed_grant(
            &auth,
            Principal::user("carol"),
            "wasmos:scheduler/read",
            vec![],
            Some(100),
        );
        let cap = CapabilityId::new("wasmos:scheduler/read").unwrap();
        let d = auth.check(&Principal::user("carol"), &cap, &[]);
        assert!(matches!(d, Decision::Permit { .. }), "at t=50 grant is still live, got {d:?}");

        // Advance the clock past expiry.
        clock.set(200);
        let d = auth.check(&Principal::user("carol"), &cap, &[]);
        let Decision::Deny(reason) = d else {
            panic!("expected Deny after expiry, got {d:?}");
        };
        assert!(
            reason.contains("all grants expired"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_matches_constraints_by_exact_equality() {
        let auth = open_empty();
        seed_grant(
            &auth,
            Principal::user("dave"),
            "wasmos:component-manager/instantiate",
            vec![Constraint::new("env", serde_json::json!("prod"))],
            None,
        );
        let cap = CapabilityId::new("wasmos:component-manager/instantiate").unwrap();

        // Empty request constraints → any grant with matching
        // principal+capability satisfies (v1 semantics per module doc).
        let d = auth.check(&Principal::user("dave"), &cap, &[]);
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");

        // Matching request constraint → permit.
        let d = auth.check(
            &Principal::user("dave"),
            &cap,
            &[Constraint::new("env", serde_json::json!("prod"))],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");

        // Non-matching request constraint (different value) → deny.
        let d = auth.check(
            &Principal::user("dave"),
            &cap,
            &[Constraint::new("env", serde_json::json!("staging"))],
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny");
        };
        assert!(
            reason.contains("no grants satisfy constraints"),
            "unexpected reason: {reason}"
        );

        // Non-matching request constraint (different key) → deny.
        let d = auth.check(
            &Principal::user("dave"),
            &cap,
            &[Constraint::new("region", serde_json::json!("prod"))],
        );
        assert!(matches!(d, Decision::Deny(_)));
    }

    #[test]
    fn constraints_satisfy_v1_semantics() {
        let grant = vec![
            Constraint::new("env", serde_json::json!("prod")),
            Constraint::new("region", serde_json::json!("us-east")),
        ];
        // Empty request always satisfies.
        assert!(constraints_satisfy(&[], &grant));
        // Single matching request constraint.
        assert!(constraints_satisfy(
            &[Constraint::new("env", serde_json::json!("prod"))],
            &grant
        ));
        // Multiple matching request constraints — all must match.
        assert!(constraints_satisfy(
            &[
                Constraint::new("env", serde_json::json!("prod")),
                Constraint::new("region", serde_json::json!("us-east"))
            ],
            &grant
        ));
        // One matching + one missing → fail.
        assert!(!constraints_satisfy(
            &[
                Constraint::new("env", serde_json::json!("prod")),
                Constraint::new("scope", serde_json::json!("workspace-1"))
            ],
            &grant
        ));
        // JSON-value inequality → fail (exact `serde_json::Value`
        // comparison; strings vs numbers do not coerce).
        assert!(!constraints_satisfy(
            &[Constraint::new("env", serde_json::json!(1))],
            &grant
        ));
    }

    #[test]
    fn check_falls_through_multiple_grants_and_permits_first_match() {
        let auth = open_empty();
        let principal = Principal::user("eve");
        let cap_str = "wasmos:component-manager/load";
        // First grant is revoked; second is expired; third matches
        // constraints → permit.
        let g1 = seed_grant(&auth, principal.clone(), cap_str, vec![], None);
        auth.index.lock().unwrap().revoke(g1.grant_id, 1);
        let _g2 = seed_grant(&auth, principal.clone(), cap_str, vec![], Some(1));
        let _g3 = seed_grant(
            &auth,
            principal.clone(),
            cap_str,
            vec![Constraint::new("env", serde_json::json!("prod"))],
            None,
        );
        // clock defaults to SystemClock, which is far past 1 → g2 expired.
        let d = auth.check(
            &principal,
            &CapabilityId::new(cap_str).unwrap(),
            &[Constraint::new("env", serde_json::json!("prod"))],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    // ---- Bootstrap-paradox seed (Slice-S7 follow-on) -----------------

    #[test]
    fn bootstrap_paradox_service_wasmos_runtime_permits_admin() {
        // The genesis case: an authority with ZERO grants must still
        // permit Service("wasmos-runtime") to invoke the authority's
        // own admin capability, otherwise grant() itself is
        // un-bootstrappable under enforce=true.
        let auth = open_empty();
        assert_eq!(auth.grant_count(), 0, "sanity: no grants pre-seed");
        let d = auth.check(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn bootstrap_paradox_boot_principal_permits_read() {
        // Boot is the OTHER genesis root — GenesisPolicy::Config
        // uses it as the granted_by principal. Same paradox applies:
        // Boot must be able to check() the authority's read cap even
        // with no grants in the store.
        let auth = open_empty();
        let d = auth.check(
            &Principal::boot("configuration://sha256:test"),
            &CapabilityId::new(CAP_READ).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn bootstrap_paradox_does_not_apply_to_user_principal() {
        // Seed is narrow — an arbitrary User principal has NO
        // implicit admin over the authority. This is the safety
        // property: mis-typing "wasmos-runtime" as a user does not
        // silently escalate.
        let auth = open_empty();
        let d = auth.check(
            &Principal::user("wasmos-runtime"),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)), "user principal must be denied, got {d:?}");
    }

    #[test]
    fn bootstrap_paradox_does_not_apply_to_unrelated_capability() {
        // Seed is scoped to `wasmos:capability-authority/*`. The
        // component-manager capability is outside that namespace so
        // even wasmos-runtime does not get an implicit grant on it —
        // it must be granted explicitly like every other capability.
        let auth = open_empty();
        let d = auth.check(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)), "unrelated cap must be denied, got {d:?}");
    }

    #[test]
    fn bootstrap_paradox_other_service_principal_is_not_seeded() {
        // Only the literal `wasmos-runtime` service id is seeded;
        // other services (scheduler etc.) go through normal grants.
        let auth = open_empty();
        let d = auth.check(
            &Principal::service("wasmos-scheduler"),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)), "sibling service must be denied, got {d:?}");
    }

    #[test]
    fn definitions_use_adr_0012_grammar() {
        let defs = build_definitions();
        let by_name: HashMap<&str, &ProcedureDefinition> =
            defs.iter().map(|d| (d.procedure_name.as_str(), d)).collect();
        assert_eq!(by_name["grant"].required_capability, CAP_ADMIN);
        assert_eq!(by_name["revoke"].required_capability, CAP_ADMIN);
        assert_eq!(by_name["list"].required_capability, CAP_ADMIN);
        assert_eq!(by_name["check"].required_capability, CAP_READ);
        // S8: sweep-expired is admin-gated (same as revoke — it is
        // a store mutation that erases live-check permission for a
        // grant).
        assert_eq!(by_name["sweep-expired"].required_capability, CAP_ADMIN);
        for d in &defs {
            assert_eq!(d.schema_name, SCHEMA);
        }
    }

    #[test]
    fn execution_classes_match_adr_0011() {
        let defs = build_definitions();
        let by_name: HashMap<&str, ExecutionClass> = defs
            .iter()
            .map(|d| (d.procedure_name.as_str(), d.execution_class))
            .collect();
        assert_eq!(by_name["grant"], ExecutionClass::Atomic);
        assert_eq!(by_name["revoke"], ExecutionClass::Atomic);
        assert_eq!(by_name["list"], ExecutionClass::Idempotent);
        assert_eq!(by_name["check"], ExecutionClass::Idempotent);
        // S8: TTL sweep is Atomic — each pass mutates authority
        // state; safe retry semantics require the caller to
        // understand a re-invocation revokes any grants that
        // expired between passes.
        assert_eq!(by_name["sweep-expired"], ExecutionClass::Atomic);
    }

    // ---- Slice-S8 TTL sweep -------------------------------------------

    fn open_with_test_clock(t: u64) -> (Arc<CapabilityAuthority>, Arc<TestClock>) {
        let clock = TestClock::at(t);
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        let auth = Arc::new(
            CapabilityAuthority::open_with_clock(store, GenesisPolicy::None, clock.clone())
                .unwrap(),
        );
        (auth, clock)
    }

    #[test]
    fn sweep_expired_marks_expired_grants_revoked() {
        // Grant a 60-second-TTL cap at t=0; jump the clock past the
        // TTL; sweep; assert the grant carries revoked_at both in
        // the store and via the check() liveness contract.
        let (auth, clock) = open_with_test_clock(0);
        // 60s in the nanosecond unit expires_at uses.
        let ttl_ns: u64 = 60 * 1_000_000_000;
        let g = seed_grant(
            &auth,
            Principal::user("hank"),
            "wasmos:component-manager/load",
            vec![],
            Some(ttl_ns),
        );

        // Pre-sweep: check() must permit while the clock sits at 0.
        let cap = CapabilityId::new("wasmos:component-manager/load").unwrap();
        assert!(
            matches!(
                auth.check(&Principal::user("hank"), &cap, &[]),
                Decision::Permit { .. },
            ),
            "expected Permit",
        );

        // Advance past the TTL and sweep.
        let now = ttl_ns + 1;
        clock.set(now);
        let report = auth.sweep_expired().expect("sweep");
        assert_eq!(report.swept, 1);
        assert_eq!(report.at_unix, now);

        // Post-sweep the grant must be soft-revoked in the store …
        let stored = auth.store().load(g.grant_id).expect("load post-sweep");
        assert_eq!(
            stored.revoked_at,
            Some(now),
            "revoked_at should match sweep clock"
        );
        // … and check() must now deny (was expired anyway, but the
        // deny reason should reflect the freshly-stamped revocation
        // taking priority over expiry).
        let d = auth.check(&Principal::user("hank"), &cap, &[]);
        let Decision::Deny(reason) = d else {
            panic!("expected Deny, got {d:?}");
        };
        assert!(
            reason.contains("revoked") || reason.contains("expired"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn sweep_expired_ignores_unexpired_grants() {
        // 3600s TTL, advance only 60s → grant is well within its
        // window; a sweep must not touch it.
        let (auth, clock) = open_with_test_clock(0);
        let ttl_ns: u64 = 3600 * 1_000_000_000;
        let g = seed_grant(
            &auth,
            Principal::user("ivy"),
            "wasmos:component-manager/load",
            vec![],
            Some(ttl_ns),
        );

        clock.set(60 * 1_000_000_000);
        let report = auth.sweep_expired().expect("sweep");
        assert_eq!(report.swept, 0, "unexpired grant must not be swept");
        assert_eq!(report.at_unix, 60 * 1_000_000_000);

        // Grant untouched — revoked_at stays None; check() still permits.
        let stored = auth.store().load(g.grant_id).unwrap();
        assert_eq!(stored.revoked_at, None);
        let cap = CapabilityId::new("wasmos:component-manager/load").unwrap();
        assert!(
            matches!(
                auth.check(&Principal::user("ivy"), &cap, &[]),
                Decision::Permit { .. },
            ),
            "expected Permit",
        );
    }

    #[test]
    fn sweep_expired_ignores_already_revoked_grants() {
        // Grant → operator-revoke → advance clock → sweep. The
        // sweep MUST NOT double-stamp revoked_at (the store's
        // `revoked_at IS NULL` filter excludes already-revoked
        // rows, matching the check() semantics).
        let (auth, clock) = open_with_test_clock(0);
        let ttl_ns: u64 = 60 * 1_000_000_000;
        let g = seed_grant(
            &auth,
            Principal::user("jane"),
            "wasmos:capability-authority/read",
            vec![],
            Some(ttl_ns),
        );
        // Operator-revoke at t=10 (via the store + index directly,
        // mirroring handle_revoke's action).
        clock.set(10);
        auth.store().delete(g.grant_id, 10).unwrap();
        auth.index.lock().unwrap().revoke(g.grant_id, 10);

        // Advance past the TTL and sweep.
        clock.set(ttl_ns + 1);
        let report = auth.sweep_expired().expect("sweep");
        assert_eq!(
            report.swept, 0,
            "already-revoked grant must not be re-swept"
        );

        // revoked_at must still be 10 (the operator's timestamp),
        // NOT overwritten by the sweep clock.
        let stored = auth.store().load(g.grant_id).unwrap();
        assert_eq!(stored.revoked_at, Some(10));
    }

    #[test]
    fn sweep_report_at_unix_matches_clock() {
        // The SweepReport carries the exact clock value the sweep
        // read from Clock::now_unix at the start of the pass —
        // regardless of whether anything was actually swept. Same
        // invariant an observer needs to correlate a sweep pass with
        // downstream audit / projection state.
        let (auth, clock) = open_with_test_clock(42);
        let empty = auth.sweep_expired().expect("empty sweep");
        assert_eq!(empty.at_unix, 42, "at_unix must match clock exactly");
        assert_eq!(empty.swept, 0);

        // Advance and re-run — new clock value must be reflected.
        clock.set(1_000_000);
        let nonempty = auth.sweep_expired().expect("second sweep");
        assert_eq!(nonempty.at_unix, 1_000_000);
        assert_eq!(nonempty.swept, 0);
    }

    #[test]
    fn sweep_expired_walks_multiple_grants_in_one_pass() {
        // Two grants past expiry + one still live → sweep reports 2
        // and touches only the two expired ones.
        let (auth, clock) = open_with_test_clock(0);
        let expired1 = seed_grant(
            &auth,
            Principal::user("k1"),
            "wasmos:component-manager/load",
            vec![],
            Some(100),
        );
        let expired2 = seed_grant(
            &auth,
            Principal::user("k2"),
            "wasmos:component-manager/load",
            vec![],
            Some(200),
        );
        let live = seed_grant(
            &auth,
            Principal::user("k3"),
            "wasmos:component-manager/load",
            vec![],
            Some(10_000_000_000),
        );

        clock.set(300);
        let report = auth.sweep_expired().expect("sweep");
        assert_eq!(report.swept, 2);
        assert_eq!(report.at_unix, 300);

        assert!(auth.store().load(expired1.grant_id).unwrap().revoked_at.is_some());
        assert!(auth.store().load(expired2.grant_id).unwrap().revoked_at.is_some());
        assert!(
            auth.store().load(live.grant_id).unwrap().revoked_at.is_none(),
            "live grant must not be swept"
        );
    }

    // ---- Metrics emission — ADR-0016 companion --------------------------

    /// In-memory [`DenialCounter`] recorder for the metrics tests.
    /// Kept module-local so the crate does not grow a test-only
    /// public API — mirrors the `RecorderSink` pattern in
    /// wasmos-chronos::dispatcher::tests.
    #[derive(Debug, Default)]
    struct RecorderCounter(std::sync::Mutex<Vec<wasmos_metrics::DenialKey>>);

    impl wasmos_metrics::DenialCounter for RecorderCounter {
        fn bump(&self, key: wasmos_metrics::DenialKey) {
            self.0.lock().unwrap().push(key);
        }
    }

    impl RecorderCounter {
        fn keys(&self) -> Vec<wasmos_metrics::DenialKey> {
            self.0.lock().unwrap().clone()
        }
    }

    fn open_empty_with_metrics(
        counter: Arc<RecorderCounter>,
        tenant: &str,
    ) -> Arc<CapabilityAuthority> {
        let store: Arc<dyn GrantStore> =
            Arc::new(SqliteGrantStore::open_in_memory().unwrap());
        Arc::new(
            CapabilityAuthority::open(store, GenesisPolicy::None)
                .unwrap()
                .with_metrics(
                    counter as Arc<dyn wasmos_metrics::DenialCounter>,
                    tenant,
                ),
        )
    }

    #[test]
    fn check_deny_bumps_denial_counter_with_expected_key() {
        let counter = Arc::new(RecorderCounter::default());
        let auth = open_empty_with_metrics(Arc::clone(&counter), "acme-prod");
        // No grants seeded → Deny on the "no grants for principal" arm.
        let d = auth.check(
            &Principal::user("nobody"),
            &CapabilityId::new("wasmos:capability-authority/read").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)));

        let keys = counter.keys();
        assert_eq!(keys.len(), 1, "one bump per denied check");
        assert_eq!(keys[0].kind, "wasmos.capabilities.check.denied");
        assert_eq!(keys[0].tenant, "acme-prod");
        assert_eq!(keys[0].capability, "wasmos:capability-authority/read");
        assert_eq!(keys[0].subject_kind.as_deref(), Some("user"));
    }

    #[test]
    fn check_permit_does_not_bump_denial_counter() {
        let counter = Arc::new(RecorderCounter::default());
        let auth = open_empty_with_metrics(Arc::clone(&counter), "default");
        // Seed a live grant so check() permits.
        let _g = seed_grant(
            &auth,
            Principal::user("alice"),
            "wasmos:component-manager/load",
            vec![],
            None,
        );
        let d = auth.check(
            &Principal::user("alice"),
            &CapabilityId::new("wasmos:component-manager/load").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { .. }));
        assert!(
            counter.keys().is_empty(),
            "permit path must not bump denial counter; got {:?}",
            counter.keys(),
        );
    }

    #[test]
    fn check_bootstrap_paradox_permit_does_not_bump_denial_counter() {
        // The bootstrap-paradox seed returns Permit — no bump.
        let counter = Arc::new(RecorderCounter::default());
        let auth = open_empty_with_metrics(Arc::clone(&counter), "default");
        let d = auth.check(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            &CapabilityId::new(CAP_ADMIN).unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Permit { grant_id: None }));
        assert!(counter.keys().is_empty());
    }

    // ---- ADR-0025 S3 — network.connect grant scope ----------------------

    fn seed_network_grant(
        auth: &CapabilityAuthority,
        principal: Principal,
        identity_pattern: &str,
        protocol: &str,
    ) -> Grant {
        seed_grant(
            auth,
            principal,
            CAP_NETWORK_CONNECT,
            vec![
                Constraint::new(
                    NETWORK_CONNECT_IDENTITY_KEY,
                    serde_json::json!(identity_pattern),
                ),
                Constraint::new(
                    NETWORK_CONNECT_PROTOCOL_KEY,
                    serde_json::json!(protocol),
                ),
            ],
            None,
        )
    }

    #[test]
    fn identity_pattern_star_matches_everything_non_empty() {
        assert!(identity_pattern_matches("*", "wasmos:actor/customer-123/cart"));
        assert!(identity_pattern_matches("*", "anything"));
        assert!(!identity_pattern_matches("*", ""));
    }

    #[test]
    fn identity_pattern_literal_requires_exact_equality() {
        assert!(identity_pattern_matches(
            "wasmos:actor/customer-123/cart",
            "wasmos:actor/customer-123/cart"
        ));
        assert!(!identity_pattern_matches(
            "wasmos:actor/customer-123/cart",
            "wasmos:actor/customer-999/cart"
        ));
    }

    #[test]
    fn identity_pattern_segment_wildcard_matches_one_segment() {
        assert!(identity_pattern_matches(
            "wasmos:actor/*/cart",
            "wasmos:actor/customer-123/cart"
        ));
        assert!(!identity_pattern_matches(
            "wasmos:actor/*/cart",
            "wasmos:actor/customer-123/checkout"
        ));
        // Segment counts differ — no match.
        assert!(!identity_pattern_matches(
            "wasmos:actor/*",
            "wasmos:actor/customer-123/cart"
        ));
        // Empty middle segment — refuse to match `*`.
        assert!(!identity_pattern_matches(
            "wasmos:actor/*/cart",
            "wasmos:actor//cart"
        ));
    }

    #[test]
    fn check_network_connect_permits_exact_identity_and_protocol_match() {
        let auth = open_empty();
        let g = seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
        assert_eq!(d.grant_id(), Some(g.grant_id));
    }

    #[test]
    fn check_network_connect_denies_when_no_grant_exists() {
        let auth = open_empty();
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny, got {d:?}");
        };
        assert!(
            reason.contains("no network.connect grants"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_network_connect_permits_wildcard_identity_pattern_on_specific_peer() {
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/*/cart",
            "chronos.replay/1",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-999/cart",
            "chronos.replay/1",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn check_network_connect_permits_wildcard_protocol_on_specific_protocol() {
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "*",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "kv.stream/1",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn check_network_connect_denies_when_pattern_does_not_match() {
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-999/cart",
            "chronos.replay/1",
        );
        assert!(matches!(d, Decision::Deny(_)), "expected Deny, got {d:?}");
    }

    #[test]
    fn check_network_connect_denies_when_protocol_does_not_match() {
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "kv.stream/1",
        );
        assert!(matches!(d, Decision::Deny(_)), "expected Deny, got {d:?}");
    }

    #[test]
    fn check_network_connect_denies_when_grant_is_revoked() {
        let auth = open_empty();
        let g = seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        auth.index.lock().unwrap().revoke(g.grant_id, 100);
        let d = auth.check_network_connect(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny after revoke, got {d:?}");
        };
        assert!(
            reason.contains("revoked"),
            "unexpected reason: {reason}"
        );
    }

    #[test]
    fn check_network_connect_denies_bootstrap_service_without_explicit_grant() {
        // The bootstrap-paradox seed is scoped to
        // wasmos:capability-authority/* — even wasmos-runtime must
        // hold an explicit grant on wasmos:host-network/connect.
        let auth = open_empty();
        let d = auth.check_network_connect(
            &Principal::service(BOOTSTRAP_SERVICE_ID),
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1",
        );
        assert!(
            matches!(d, Decision::Deny(_)),
            "bootstrap service must NOT be seeded onto network.connect, got {d:?}"
        );
    }

    // ---- ADR-0025 §Consequences S3 extension — send/recv gates -----

    #[test]
    fn check_network_send_permits_when_send_grant_matches() {
        let auth = open_empty();
        let g = seed_grant(
            &auth,
            Principal::component("comp-1"),
            CAP_NETWORK_SEND,
            vec![
                Constraint::new(
                    NETWORK_CONNECT_IDENTITY_KEY,
                    serde_json::json!("wasmos:actor/customer-123/cart"),
                ),
                Constraint::new(
                    NETWORK_CONNECT_PROTOCOL_KEY,
                    serde_json::json!("echo/1"),
                ),
            ],
            None,
        );
        let d = auth.check_network_send(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "echo/1",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
        assert_eq!(d.grant_id(), Some(g.grant_id));
    }

    #[test]
    fn check_network_send_denies_when_only_connect_grant_present() {
        // Distinct capability id — connect and send are separately
        // grantable per ADR-0025 §Consequences (S3 extension).
        let auth = open_empty();
        seed_network_grant(
            &auth,
            Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "echo/1",
        );
        let d = auth.check_network_send(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "echo/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny (no send grant), got {d:?}");
        };
        assert!(
            reason.contains("network.send"),
            "reason should name the send verb, got: {reason}"
        );
    }

    #[test]
    fn check_network_recv_permits_when_recv_grant_matches() {
        let auth = open_empty();
        seed_grant(
            &auth,
            Principal::component("comp-1"),
            CAP_NETWORK_RECV,
            vec![
                Constraint::new(
                    NETWORK_CONNECT_IDENTITY_KEY,
                    serde_json::json!("wasmos:actor/*/cart"),
                ),
                Constraint::new(
                    NETWORK_CONNECT_PROTOCOL_KEY,
                    serde_json::json!("*"),
                ),
            ],
            None,
        );
        let d = auth.check_network_recv(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-999/cart",
            "any/proto",
        );
        assert!(matches!(d, Decision::Permit { .. }), "expected Permit, got {d:?}");
    }

    #[test]
    fn check_network_recv_denies_when_no_grant_exists() {
        let auth = open_empty();
        let d = auth.check_network_recv(
            &Principal::component("comp-1"),
            "wasmos:actor/customer-123/cart",
            "echo/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny (no recv grant), got {d:?}");
        };
        assert!(
            reason.contains("network.recv"),
            "reason should name the recv verb, got: {reason}"
        );
    }

    #[test]
    fn check_network_send_deny_names_send_op_in_reason() {
        // Verifies the op_label plumbing on the shared walker names
        // the caller's op in operator-facing deny reasons.
        let auth = open_empty();
        seed_grant(
            &auth,
            Principal::component("comp-1"),
            CAP_NETWORK_SEND,
            vec![
                Constraint::new(
                    NETWORK_CONNECT_IDENTITY_KEY,
                    serde_json::json!("wasmos:actor/other/cart"),
                ),
                Constraint::new(
                    NETWORK_CONNECT_PROTOCOL_KEY,
                    serde_json::json!("echo/1"),
                ),
            ],
            None,
        );
        let d = auth.check_network_send(
            &Principal::component("comp-1"),
            "wasmos:actor/mine/cart",
            "echo/1",
        );
        let Decision::Deny(reason) = d else {
            panic!("expected Deny (pattern miss), got {d:?}");
        };
        assert!(
            reason.contains("network.send"),
            "reason must name send, got: {reason}"
        );
    }

    #[test]
    fn network_grant_matches_requires_both_constraints_present() {
        // Missing protocol constraint → no match (safety default).
        let only_identity = vec![Constraint::new(
            NETWORK_CONNECT_IDENTITY_KEY,
            serde_json::json!("wasmos:actor/*/cart"),
        )];
        assert!(!network_grant_matches(
            &only_identity,
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1"
        ));
        // Missing identity constraint → no match.
        let only_protocol = vec![Constraint::new(
            NETWORK_CONNECT_PROTOCOL_KEY,
            serde_json::json!("chronos.replay/1"),
        )];
        assert!(!network_grant_matches(
            &only_protocol,
            "wasmos:actor/customer-123/cart",
            "chronos.replay/1"
        ));
    }

    #[test]
    fn check_deny_after_revoke_bumps_with_service_principal_kind() {
        // Coverage on a distinct Deny arm — revoked grants — and a
        // distinct principal_kind so the subject_kind field flexes.
        let counter = Arc::new(RecorderCounter::default());
        let auth = open_empty_with_metrics(Arc::clone(&counter), "acme");
        let g = seed_grant(
            &auth,
            Principal::service("wasmos-scheduler"),
            "wasmos:chronos/read",
            vec![],
            None,
        );
        auth.index.lock().unwrap().revoke(g.grant_id, 100);
        let d = auth.check(
            &Principal::service("wasmos-scheduler"),
            &CapabilityId::new("wasmos:chronos/read").unwrap(),
            &[],
        );
        assert!(matches!(d, Decision::Deny(_)));
        let keys = counter.keys();
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].subject_kind.as_deref(), Some("service"));
        assert_eq!(keys[0].capability, "wasmos:chronos/read");
    }
}
