//! Conformance test framework for the [`ResourceProfile`] contract.
//!
//! Given a profile implementation and a [`ProfileFixture`] that knows how to
//! seed a valid workload state for that profile, [`run`] executes a matrix of
//! contract-invariant scenarios and returns a structured
//! [`ConformanceReport`]. Every profile crate that ships (KV, file, timer,
//! HTTP, DB, service, and future ones) is expected to invoke this framework
//! from its own test suite to prove it satisfies the trait contract: adding a
//! new profile therefore reduces to writing a fixture and calling
//! [`assert_conformant`].
//!
//! This crate is the per-profile axis of the design brief's §25 conformance
//! matrix. The `source runtime × destination runtime × transport × failure
//! point` axes are future work and live in later crates; here the goal is
//! runtime-agnostic invariants that must hold for any conforming profile.
//!
//! ## Scope
//!
//! The framework is intentionally minimal. It exercises the trait surface
//! defined in [`wasm_continuity::profile`] and nothing else — no assumptions
//! about a particular backing store, no async, no transport. A failing
//! scenario names the specific mismatch so a profile author can jump straight
//! to the offending method. Scenarios that a fixture cannot support (for
//! example, a profile that has no notion of effect state) are `Skipped`, not
//! `Failed` — skipping is a first-class outcome the report tracks separately.
//!
//! ## Not tested here
//!
//! This crate deliberately does not depend on any concrete profile crate. The
//! synthetic reference profiles in the test module exist only to prove the
//! framework detects success, failure, and skips correctly; real profile
//! coverage lives in each profile crate's own tests, where they instantiate
//! their own fixture and call [`run`] or [`assert_conformant`].

#![forbid(unsafe_code)]

use std::fmt;

use serde::{Deserialize, Serialize};
use wasm_continuity::{
    Disposition, EffectState, EffectStatus, Generation, ProfileError, ReplayPolicy,
    ResourceProfile, RestoreContext, WorkloadId,
};

/// The one thing a caller must supply beyond the profile itself: a source of
/// valid workload state that [`ResourceProfile::freeze_resource`] can
/// snapshot.
///
/// Different profiles have different notions of what "valid" means — a KV
/// profile needs a namespace created, a timer profile needs a scheduled
/// deadline, a service profile needs a recorded subscription. The fixture
/// encapsulates that setup so the framework itself stays profile-agnostic.
pub trait ProfileFixture: Send + Sync {
    /// The profile being tested. Returned by reference so the framework can
    /// call trait methods without moving ownership.
    fn profile(&self) -> &dyn ResourceProfile;

    /// Set up a valid `logical_id` on the profile's backing store such that
    /// `freeze_resource(logical_id)` succeeds. Returns the id the framework
    /// will pass to `freeze_resource`.
    ///
    /// The call should be idempotent: seeding the same id more than once
    /// must not corrupt state. The framework may call this method more than
    /// once per scenario (once per call site), so implementations should
    /// either always use the same id or hand out fresh ids that all resolve
    /// to a valid resource.
    fn seed_valid_resource(&self) -> String;

    /// Optional: seed a valid [`EffectState`] the profile can reconcile
    /// against the given `logical_id`.
    ///
    /// Default returns `None` — profiles that have no notion of effect state
    /// (file, timer, DB in this workspace) opt out. Profiles that do (KV,
    /// HTTP, service) implement this to return an effect that
    /// [`ResourceProfile::reconcile_effect`] will accept.
    fn seed_valid_effect(&self, _logical_id: &str) -> Option<EffectState> {
        None
    }

    /// Optional: return a fresh instance of the profile suitable for
    /// receiving a restored [`ResourceState`](wasm_continuity::ResourceState).
    ///
    /// Some profiles have a natural way to construct a fresh backing store
    /// (KV: `KvResourceProfile::new()` starts empty); others share a single
    /// in-process resource by [`Arc`](std::sync::Arc) and cannot be
    /// meaningfully forked. Default returns `None` and the round-trip
    /// scenario is skipped, not failed.
    fn fresh_destination_profile(&self) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
        None
    }
}

/// One test scenario the framework knows how to run.
///
/// Names are stable across runs and across the crate's lifetime so a caller
/// diffing reports across git commits can identify regressions by name. The
/// `Serialize`/`Deserialize` impls emit `kebab-case` matching
/// [`Scenario::name`].
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Scenario {
    /// [`ResourceProfile::capability_requirements`] on a seeded resource
    /// returns at least one [`CapabilityRequirement`](wasm_continuity::CapabilityRequirement)
    /// with a non-empty `name`.
    CapabilityRequirementsNonEmpty,
    /// `freeze_resource("nonexistent-resource-that-was-not-seeded")` returns
    /// [`ProfileError::NotFound`], or [`ProfileError::Internal`] whose message
    /// contains the substring `"not found"` — the accept-set is documented on
    /// the failure detail when the returned error is neither.
    FreezeRejectsUnknownResource,
    /// Freeze on the source then restore on a fresh destination profile
    /// provided by [`ProfileFixture::fresh_destination_profile`]. Skipped
    /// when the fixture opts out.
    FreezeRestoreRoundTrip,
    /// `freeze_resource(seed_valid_resource())` succeeds and the returned
    /// [`ResourceState`](wasm_continuity::ResourceState) has
    /// `profile == profile.name()`.
    FreezeSucceedsForValidResource,
    /// [`ResourceProfile::reconcile_effect`] with an [`EffectState`] whose
    /// `profile` field does not match [`ResourceProfile::name`] returns
    /// [`ProfileError::Incompatible`].
    ReconcileRejectsProfileNameMismatch,
    /// [`ResourceProfile::reconcile_effect`] on the fixture-supplied valid
    /// effect returns `Ok(_)`. Skipped when the fixture returns `None` from
    /// [`ProfileFixture::seed_valid_effect`].
    ReconcileValidEffect,
    /// [`ResourceProfile::restore_resource`] with a
    /// [`ResourceState`](wasm_continuity::ResourceState) whose `profile`
    /// field does not match [`ResourceProfile::name`] returns
    /// [`ProfileError::Incompatible`].
    RestoreRejectsProfileNameMismatch,
}

impl Scenario {
    /// Every scenario the framework knows how to run, in stable alphabetical
    /// order. Iteration order is what [`run`] uses, so a report's rows appear
    /// in this order.
    pub const ALL: &'static [Scenario] = &[
        Scenario::CapabilityRequirementsNonEmpty,
        Scenario::FreezeRejectsUnknownResource,
        Scenario::FreezeRestoreRoundTrip,
        Scenario::FreezeSucceedsForValidResource,
        Scenario::ReconcileRejectsProfileNameMismatch,
        Scenario::ReconcileValidEffect,
        Scenario::RestoreRejectsProfileNameMismatch,
    ];

    /// Stable `kebab-case` name used by the report's `Display` impl and by
    /// the `serde` representation. Callers may match on this string when
    /// integrating the framework with an external test harness.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::CapabilityRequirementsNonEmpty => "capability-requirements-non-empty",
            Self::FreezeRejectsUnknownResource => "freeze-rejects-unknown-resource",
            Self::FreezeRestoreRoundTrip => "freeze-restore-round-trip",
            Self::FreezeSucceedsForValidResource => "freeze-succeeds-for-valid-resource",
            Self::ReconcileRejectsProfileNameMismatch => "reconcile-rejects-profile-name-mismatch",
            Self::ReconcileValidEffect => "reconcile-valid-effect",
            Self::RestoreRejectsProfileNameMismatch => "restore-rejects-profile-name-mismatch",
        }
    }
}

/// Outcome of one scenario.
#[derive(Clone, Debug)]
pub enum ScenarioResult {
    /// The scenario ran and every invariant held.
    Passed,
    /// The scenario ran but a specific invariant was violated. `detail`
    /// names the exact mismatch so a profile author can jump straight to
    /// the offending method.
    Failed {
        /// Human-readable description of the invariant that was violated.
        /// Suitable for inclusion in a panic message or a CI log.
        detail: String,
    },
    /// The fixture could not run this scenario (returned `None` from
    /// [`ProfileFixture::seed_valid_effect`], no
    /// [`ProfileFixture::fresh_destination_profile`], and so on). Not
    /// counted as a failure by [`ConformanceReport::all_passed`].
    Skipped {
        /// Human-readable reason the scenario was skipped; typically
        /// names the fixture hook that opted out.
        reason: String,
    },
}

impl ScenarioResult {
    /// True when this result is [`ScenarioResult::Passed`].
    #[must_use]
    pub fn is_passed(&self) -> bool {
        matches!(self, Self::Passed)
    }

    /// True when this result is [`ScenarioResult::Failed`]. Skips do
    /// NOT count as failures.
    #[must_use]
    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed { .. })
    }

    /// True when this result is [`ScenarioResult::Skipped`].
    #[must_use]
    pub fn is_skipped(&self) -> bool {
        matches!(self, Self::Skipped { .. })
    }
}

/// The report [`run`] returns.
///
/// Structured so tests can assert on specific scenarios via
/// [`ConformanceReport::result`], and printable via [`fmt::Display`] for
/// panic diagnostics.
#[derive(Clone, Debug)]
pub struct ConformanceReport {
    /// [`ResourceProfile::name`] of the profile under test — captured once
    /// at [`run`] time so the report is self-describing after the fixture
    /// has gone out of scope.
    pub profile_name: String,
    /// One entry per [`Scenario::ALL`] element, in the same order.
    pub results: Vec<(Scenario, ScenarioResult)>,
}

impl ConformanceReport {
    /// True when no scenario failed. Skipped scenarios do not count as
    /// failures — a fixture that legitimately opts out of a scenario is
    /// still conformant.
    #[must_use]
    pub fn all_passed(&self) -> bool {
        self.results.iter().all(|(_, r)| !r.is_failed())
    }

    /// How many scenarios finished with [`ScenarioResult::Passed`].
    #[must_use]
    pub fn passed_count(&self) -> usize {
        self.results.iter().filter(|(_, r)| r.is_passed()).count()
    }

    /// How many scenarios finished with [`ScenarioResult::Failed`]. This
    /// is the count [`ConformanceReport::all_passed`] gates on.
    #[must_use]
    pub fn failed_count(&self) -> usize {
        self.results.iter().filter(|(_, r)| r.is_failed()).count()
    }

    /// How many scenarios finished with [`ScenarioResult::Skipped`].
    /// Skips are legitimate opt-outs and do not fail conformance.
    #[must_use]
    pub fn skipped_count(&self) -> usize {
        self.results.iter().filter(|(_, r)| r.is_skipped()).count()
    }

    /// The result of a specific scenario, or `None` if — for some future
    /// reason — the scenario was not run.
    #[must_use]
    pub fn result(&self, scenario: Scenario) -> Option<&ScenarioResult> {
        self.results
            .iter()
            .find(|(s, _)| *s == scenario)
            .map(|(_, r)| r)
    }
}

impl fmt::Display for ConformanceReport {
    /// Multi-line summary. Each scenario appears on its own line with a
    /// `PASS` / `FAIL` / `SKIP` prefix; the last line is the aggregate
    /// counts. Suitable for `println!` and `panic!` diagnostics.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "conformance report for profile '{}':", self.profile_name)?;
        for (scenario, result) in &self.results {
            match result {
                ScenarioResult::Passed => writeln!(f, "  PASS {}", scenario.name())?,
                ScenarioResult::Failed { detail } => {
                    writeln!(f, "  FAIL {}: {detail}", scenario.name())?;
                }
                ScenarioResult::Skipped { reason } => {
                    writeln!(f, "  SKIP {}: {reason}", scenario.name())?;
                }
            }
        }
        write!(
            f,
            "  totals: {} passed, {} failed, {} skipped",
            self.passed_count(),
            self.failed_count(),
            self.skipped_count(),
        )
    }
}

/// Run every [`Scenario::ALL`] against `fixture` and collect the results.
///
/// Never panics. Scenarios that fail invariants become
/// [`ScenarioResult::Failed`]; scenarios the fixture cannot support become
/// [`ScenarioResult::Skipped`]. The report is returned intact even when
/// everything failed — callers decide whether to treat that as a hard error.
pub fn run(fixture: &dyn ProfileFixture) -> ConformanceReport {
    let profile_name = fixture.profile().name().to_owned();
    let mut results = Vec::with_capacity(Scenario::ALL.len());
    for &scenario in Scenario::ALL {
        results.push((scenario, run_scenario(fixture, scenario)));
    }
    ConformanceReport {
        profile_name,
        results,
    }
}

/// Convenience wrapper: [`run`] the framework and panic with the full report
/// when any scenario failed. Skipped scenarios do not trigger a panic.
///
/// Use this from a profile crate's `#[test]` when the crate wants "either
/// pass the whole suite or the test breaks" semantics; use [`run`] directly
/// when the crate wants to assert on specific scenarios.
///
/// # Panics
///
/// Panics with the [`ConformanceReport`] rendered via [`fmt::Display`] when
/// [`ConformanceReport::all_passed`] returns `false`.
pub fn assert_conformant(fixture: &dyn ProfileFixture) {
    let report = run(fixture);
    assert!(report.all_passed(), "conformance failed:\n{report}");
}

fn ctx() -> RestoreContext {
    RestoreContext::new(WorkloadId::new(), Generation::new(1))
}

fn run_scenario(fixture: &dyn ProfileFixture, scenario: Scenario) -> ScenarioResult {
    match scenario {
        Scenario::CapabilityRequirementsNonEmpty => scenario_capabilities(fixture),
        Scenario::FreezeRejectsUnknownResource => scenario_freeze_rejects_unknown(fixture),
        Scenario::FreezeRestoreRoundTrip => scenario_freeze_restore_round_trip(fixture),
        Scenario::FreezeSucceedsForValidResource => scenario_freeze_succeeds(fixture),
        Scenario::ReconcileRejectsProfileNameMismatch => {
            scenario_reconcile_rejects_mismatch(fixture)
        }
        Scenario::ReconcileValidEffect => scenario_reconcile_valid_effect(fixture),
        Scenario::RestoreRejectsProfileNameMismatch => scenario_restore_rejects_mismatch(fixture),
    }
}

fn scenario_freeze_succeeds(fixture: &dyn ProfileFixture) -> ScenarioResult {
    let profile = fixture.profile();
    let logical_id = fixture.seed_valid_resource();
    match profile.freeze_resource(&logical_id) {
        Ok(state) => {
            let expected = profile.name();
            if state.profile != expected {
                return ScenarioResult::Failed {
                    detail: format!(
                        "frozen state.profile '{}' does not match profile.name() '{expected}'",
                        state.profile
                    ),
                };
            }
            // Enum exhaustiveness — a future Disposition variant added
            // upstream forces a conscious review here rather than silently
            // widening the accept-set.
            match state.disposition {
                Disposition::Revalidate
                | Disposition::Recreate
                | Disposition::Reconnect
                | Disposition::Reject
                | Disposition::Reauthorize => {}
            }
            ScenarioResult::Passed
        }
        Err(e) => ScenarioResult::Failed {
            detail: format!("freeze_resource returned error on seeded resource: {e}"),
        },
    }
}

fn scenario_freeze_rejects_unknown(fixture: &dyn ProfileFixture) -> ScenarioResult {
    let unknown = "nonexistent-resource-that-was-not-seeded";
    match fixture.profile().freeze_resource(unknown) {
        Ok(_) => ScenarioResult::Failed {
            detail: format!(
                "freeze_resource({unknown:?}) returned Ok; expected ProfileError::NotFound or ProfileError::Internal containing 'not found'"
            ),
        },
        Err(ProfileError::NotFound(_)) => ScenarioResult::Passed,
        Err(ProfileError::Internal(msg)) if msg.to_lowercase().contains("not found") => {
            ScenarioResult::Passed
        }
        Err(other) => ScenarioResult::Failed {
            detail: format!(
                "expected ProfileError::NotFound or ProfileError::Internal containing 'not found', got: {other}"
            ),
        },
    }
}

fn scenario_freeze_restore_round_trip(fixture: &dyn ProfileFixture) -> ScenarioResult {
    let Some(destination) = fixture.fresh_destination_profile() else {
        return ScenarioResult::Skipped {
            reason: "fixture returned None from fresh_destination_profile".to_owned(),
        };
    };
    let profile = fixture.profile();
    if destination.name() != profile.name() {
        return ScenarioResult::Failed {
            detail: format!(
                "fresh destination profile name '{}' differs from source profile name '{}'",
                destination.name(),
                profile.name()
            ),
        };
    }
    let logical_id = fixture.seed_valid_resource();
    let state = match profile.freeze_resource(&logical_id) {
        Ok(state) => state,
        Err(e) => {
            return ScenarioResult::Failed {
                detail: format!("freeze_resource on seeded resource failed: {e}"),
            };
        }
    };
    match destination.restore_resource(&state, &ctx()) {
        Ok(()) => ScenarioResult::Passed,
        Err(e) => ScenarioResult::Failed {
            detail: format!("restore_resource on fresh destination failed: {e}"),
        },
    }
}

fn scenario_restore_rejects_mismatch(fixture: &dyn ProfileFixture) -> ScenarioResult {
    let profile = fixture.profile();
    let logical_id = fixture.seed_valid_resource();
    let mut state = match profile.freeze_resource(&logical_id) {
        Ok(state) => state,
        Err(e) => {
            return ScenarioResult::Failed {
                detail: format!(
                    "could not obtain a valid ResourceState (freeze_resource failed: {e})"
                ),
            };
        }
    };
    "not-this-profile".clone_into(&mut state.profile);
    match profile.restore_resource(&state, &ctx()) {
        Err(ProfileError::Incompatible(_)) => ScenarioResult::Passed,
        Ok(()) => ScenarioResult::Failed {
            detail: "restore_resource accepted a state whose profile field did not match profile.name(); expected ProfileError::Incompatible".to_owned(),
        },
        Err(other) => ScenarioResult::Failed {
            detail: format!(
                "expected ProfileError::Incompatible on profile-name mismatch, got: {other}"
            ),
        },
    }
}

fn scenario_reconcile_valid_effect(fixture: &dyn ProfileFixture) -> ScenarioResult {
    let logical_id = fixture.seed_valid_resource();
    let Some(effect) = fixture.seed_valid_effect(&logical_id) else {
        return ScenarioResult::Skipped {
            reason: "fixture returned None from seed_valid_effect".to_owned(),
        };
    };
    match fixture.profile().reconcile_effect(&effect) {
        Ok(_) => ScenarioResult::Passed,
        Err(e) => ScenarioResult::Failed {
            detail: format!("reconcile_effect on seeded valid effect returned error: {e}"),
        },
    }
}

fn scenario_reconcile_rejects_mismatch(fixture: &dyn ProfileFixture) -> ScenarioResult {
    let logical_id = fixture.seed_valid_resource();
    let bogus = EffectState {
        operation_id: "conformance-mismatch-op".to_owned(),
        profile: "not-this-profile".to_owned(),
        resource: logical_id,
        status: EffectStatus::Indeterminate,
        idempotency_key: None,
        replay_policy: ReplayPolicy::Query,
        payload: Vec::new(),
    };
    match fixture.profile().reconcile_effect(&bogus) {
        Err(ProfileError::Incompatible(_)) => ScenarioResult::Passed,
        Ok(_) => ScenarioResult::Failed {
            detail: "reconcile_effect accepted an effect whose profile field did not match profile.name(); expected ProfileError::Incompatible".to_owned(),
        },
        Err(other) => ScenarioResult::Failed {
            detail: format!(
                "expected ProfileError::Incompatible on profile-name mismatch, got: {other}"
            ),
        },
    }
}

fn scenario_capabilities(fixture: &dyn ProfileFixture) -> ScenarioResult {
    let logical_id = fixture.seed_valid_resource();
    let reqs = fixture.profile().capability_requirements(&logical_id);
    if reqs.is_empty() {
        return ScenarioResult::Failed {
            detail: "capability_requirements returned an empty vec on a seeded resource".to_owned(),
        };
    }
    for (idx, req) in reqs.iter().enumerate() {
        if req.name.trim().is_empty() {
            return ScenarioResult::Failed {
                detail: format!(
                    "capability_requirements[{idx}].name is empty; every requirement must have a non-empty name"
                ),
            };
        }
    }
    ScenarioResult::Passed
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::Mutex;

    use wasm_continuity::{
        CapabilityRequirement, Disposition, ReconciliationOutcome, ResourceState,
    };

    use super::*;

    // A synthetic reference profile with a mutable string set as its
    // backing store. Enough surface to exercise every scenario the framework
    // supports; nothing profile-specific.
    struct GoodProfile {
        name: &'static str,
        store: Mutex<HashSet<String>>,
    }

    impl GoodProfile {
        fn new(name: &'static str) -> Self {
            Self {
                name,
                store: Mutex::new(HashSet::new()),
            }
        }

        fn seed(&self, id: &str) {
            self.store
                .lock()
                .expect("store poisoned")
                .insert(id.to_owned());
        }

        fn contains(&self, id: &str) -> bool {
            self.store.lock().expect("store poisoned").contains(id)
        }
    }

    impl ResourceProfile for GoodProfile {
        fn name(&self) -> &str {
            self.name
        }

        fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
            if !self.contains(logical_id) {
                return Err(ProfileError::NotFound(logical_id.to_owned()));
            }
            Ok(ResourceState {
                profile: self.name.to_owned(),
                logical_id: logical_id.to_owned(),
                disposition: Disposition::Reconnect,
                profile_state: b"seeded".to_vec(),
            })
        }

        fn restore_resource(
            &self,
            state: &ResourceState,
            _ctx: &RestoreContext,
        ) -> Result<(), ProfileError> {
            if state.profile != self.name {
                return Err(ProfileError::Incompatible(format!(
                    "expected profile '{}', got '{}'",
                    self.name, state.profile
                )));
            }
            self.seed(&state.logical_id);
            Ok(())
        }

        fn reconcile_effect(
            &self,
            effect: &EffectState,
        ) -> Result<ReconciliationOutcome, ProfileError> {
            if effect.profile != self.name {
                return Err(ProfileError::Incompatible(format!(
                    "expected profile '{}', got '{}'",
                    self.name, effect.profile
                )));
            }
            Ok(ReconciliationOutcome::Succeeded)
        }

        fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement> {
            vec![CapabilityRequirement {
                name: format!("{}:{logical_id}", self.name),
                scope: Some("test".to_owned()),
                claims: serde_json::Value::Null,
            }]
        }
    }

    struct GoodFixture {
        profile: GoodProfile,
    }

    impl GoodFixture {
        fn new() -> Self {
            Self {
                profile: GoodProfile::new("good"),
            }
        }
    }

    impl ProfileFixture for GoodFixture {
        fn profile(&self) -> &dyn ResourceProfile {
            &self.profile
        }

        fn seed_valid_resource(&self) -> String {
            self.profile.seed("res-1");
            "res-1".to_owned()
        }

        fn seed_valid_effect(&self, logical_id: &str) -> Option<EffectState> {
            Some(EffectState {
                operation_id: "op-1".to_owned(),
                profile: self.profile.name().to_owned(),
                resource: logical_id.to_owned(),
                status: EffectStatus::Indeterminate,
                idempotency_key: None,
                replay_policy: ReplayPolicy::Query,
                payload: Vec::new(),
            })
        }

        fn fresh_destination_profile(&self) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
            Some(Box::new(GoodProfile::new("good")))
        }
    }

    /// Wraps a `GoodProfile` but returns an empty vec from
    /// `capability_requirements` — proves the framework catches that
    /// invariant violation and names it in the report.
    struct BrokenCapsProfile {
        inner: GoodProfile,
    }

    impl ResourceProfile for BrokenCapsProfile {
        fn name(&self) -> &str {
            self.inner.name()
        }
        fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
            self.inner.freeze_resource(logical_id)
        }
        fn restore_resource(
            &self,
            state: &ResourceState,
            ctx: &RestoreContext,
        ) -> Result<(), ProfileError> {
            self.inner.restore_resource(state, ctx)
        }
        fn reconcile_effect(
            &self,
            effect: &EffectState,
        ) -> Result<ReconciliationOutcome, ProfileError> {
            self.inner.reconcile_effect(effect)
        }
        fn capability_requirements(&self, _logical_id: &str) -> Vec<CapabilityRequirement> {
            Vec::new()
        }
    }

    struct BrokenCapsFixture {
        profile: BrokenCapsProfile,
    }

    impl BrokenCapsFixture {
        fn new() -> Self {
            Self {
                profile: BrokenCapsProfile {
                    inner: GoodProfile::new("broken-caps"),
                },
            }
        }
    }

    impl ProfileFixture for BrokenCapsFixture {
        fn profile(&self) -> &dyn ResourceProfile {
            &self.profile
        }
        fn seed_valid_resource(&self) -> String {
            self.profile.inner.seed("res-1");
            "res-1".to_owned()
        }
        fn seed_valid_effect(&self, logical_id: &str) -> Option<EffectState> {
            Some(EffectState {
                operation_id: "op-1".to_owned(),
                profile: self.profile.name().to_owned(),
                resource: logical_id.to_owned(),
                status: EffectStatus::Indeterminate,
                idempotency_key: None,
                replay_policy: ReplayPolicy::Query,
                payload: Vec::new(),
            })
        }
        fn fresh_destination_profile(&self) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
            Some(Box::new(GoodProfile::new("broken-caps")))
        }
    }

    /// Uses `GoodProfile` but returns `None` from `seed_valid_effect` and
    /// `None` from `fresh_destination_profile` — proves the framework skips
    /// (rather than fails) the round-trip and reconcile-valid scenarios,
    /// and that skips don't tip [`ConformanceReport::all_passed`] to false.
    struct PartialFixture {
        profile: GoodProfile,
    }

    impl PartialFixture {
        fn new() -> Self {
            Self {
                profile: GoodProfile::new("partial"),
            }
        }
    }

    impl ProfileFixture for PartialFixture {
        fn profile(&self) -> &dyn ResourceProfile {
            &self.profile
        }
        fn seed_valid_resource(&self) -> String {
            self.profile.seed("res-1");
            "res-1".to_owned()
        }
        // seed_valid_effect intentionally left at default (returns None).
        // fresh_destination_profile intentionally left at default.
    }

    #[test]
    fn good_fixture_passes_every_scenario() {
        let fixture = GoodFixture::new();
        let report = run(&fixture);
        assert!(
            report.all_passed(),
            "expected every scenario to pass:\n{report}"
        );
        assert_eq!(report.profile_name, "good");
        assert_eq!(report.passed_count(), Scenario::ALL.len());
        assert_eq!(report.failed_count(), 0);
        assert_eq!(report.skipped_count(), 0);
        for &scenario in Scenario::ALL {
            let result = report
                .result(scenario)
                .expect("scenario should be in report");
            assert!(
                result.is_passed(),
                "scenario {scenario:?} should be passed, got {result:?}"
            );
        }
    }

    #[test]
    fn assert_conformant_does_not_panic_on_good_fixture() {
        assert_conformant(&GoodFixture::new());
    }

    #[test]
    fn broken_caps_fixture_fails_only_the_capabilities_scenario() {
        let fixture = BrokenCapsFixture::new();
        let report = run(&fixture);
        assert!(
            !report.all_passed(),
            "broken fixture should not report all_passed:\n{report}"
        );
        assert_eq!(report.failed_count(), 1);

        let caps = report
            .result(Scenario::CapabilityRequirementsNonEmpty)
            .expect("capabilities scenario should be in report");
        match caps {
            ScenarioResult::Failed { detail } => {
                assert!(
                    detail.contains("capability_requirements"),
                    "failure detail should name the offending method, got: {detail}"
                );
            }
            other => panic!("expected Failed for capabilities scenario, got {other:?}"),
        }

        // Every other scenario must still have passed — the broken profile
        // is otherwise well-formed, so the framework must not falsely
        // implicate unrelated scenarios.
        for &scenario in Scenario::ALL {
            if scenario == Scenario::CapabilityRequirementsNonEmpty {
                continue;
            }
            let result = report
                .result(scenario)
                .expect("scenario should be in report");
            assert!(
                result.is_passed(),
                "scenario {scenario:?} should still be passing on broken-caps fixture, got {result:?}"
            );
        }
    }

    #[test]
    fn assert_conformant_panics_on_broken_fixture_with_report_in_message() {
        let result = std::panic::catch_unwind(|| assert_conformant(&BrokenCapsFixture::new()));
        let panic = result.expect_err("assert_conformant should have panicked");
        let msg = panic
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| {
                panic
                    .downcast_ref::<&'static str>()
                    .map(|s| (*s).to_owned())
            })
            .expect("panic payload should be a string");
        assert!(
            msg.contains("FAIL capability-requirements-non-empty"),
            "panic message should include the failing scenario name and detail; got:\n{msg}"
        );
    }

    #[test]
    fn partial_fixture_skips_effect_and_round_trip_scenarios() {
        let fixture = PartialFixture::new();
        let report = run(&fixture);

        let reconcile = report
            .result(Scenario::ReconcileValidEffect)
            .expect("reconcile scenario should be in report");
        match reconcile {
            ScenarioResult::Skipped { reason } => {
                assert!(
                    reason.contains("seed_valid_effect"),
                    "skip reason should name the opt-out, got: {reason}"
                );
            }
            other => panic!("expected Skipped for reconcile scenario, got {other:?}"),
        }

        let round_trip = report
            .result(Scenario::FreezeRestoreRoundTrip)
            .expect("round-trip scenario should be in report");
        match round_trip {
            ScenarioResult::Skipped { reason } => {
                assert!(
                    reason.contains("fresh_destination_profile"),
                    "skip reason should name the opt-out, got: {reason}"
                );
            }
            other => panic!("expected Skipped for round-trip scenario, got {other:?}"),
        }

        assert_eq!(report.skipped_count(), 2);
        assert_eq!(report.failed_count(), 0);
    }

    #[test]
    fn all_passed_stays_true_when_scenarios_are_skipped() {
        let fixture = PartialFixture::new();
        let report = run(&fixture);
        assert!(
            report.all_passed(),
            "skips should not fail all_passed:\n{report}"
        );
        // And the convenience wrapper does not panic either.
        assert_conformant(&fixture);
    }

    #[test]
    fn scenario_all_covers_every_variant_and_is_alphabetical() {
        // Guard against ALL going stale when a new Scenario variant is
        // added: length must equal the variant count.
        let seen: HashSet<Scenario> = Scenario::ALL.iter().copied().collect();
        assert_eq!(seen.len(), Scenario::ALL.len(), "ALL contains duplicates");
        assert_eq!(seen.len(), 7, "expected exactly seven scenarios");

        let names: Vec<&str> = Scenario::ALL.iter().map(|s| s.name()).collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(
            names, sorted,
            "Scenario::ALL should be in alphabetical order"
        );
    }

    #[test]
    fn display_renders_pass_fail_skip_lines_and_totals() {
        let report = run(&PartialFixture::new());
        let rendered = report.to_string();
        assert!(rendered.contains("conformance report for profile 'partial'"));
        assert!(rendered.contains("PASS"));
        assert!(rendered.contains("SKIP"));
        assert!(rendered.contains("passed"));
        assert!(rendered.contains("skipped"));
    }
}
