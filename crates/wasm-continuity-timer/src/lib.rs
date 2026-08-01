//! Timer resource profile — bridges a workload's timer intents to the
//! WasmOS continuity [`ResourceProfile`] trait.
//!
//! Timers are `Disposition::Recreate`: the destination reconstructs a
//! fresh timer rather than trying to hand off a live handle. To make
//! that safe across the wallclock gap a migration introduces, the
//! workload declares its intent — an absolute deadline plus a policy
//! for what should happen if that deadline has passed by the time the
//! destination restores.
//!
//! [`freeze_resource`](TimerResourceProfile::freeze_resource) reads a
//! previously recorded [`TimerIntent`] out of the reference scheduler
//! and serializes it into [`ResourceState::profile_state`].
//! [`restore_resource`](TimerResourceProfile::restore_resource)
//! compares the deadline against an injectable [`WallClock`] and
//! either schedules, fires immediately, drops, or rejects per the
//! [`MissedFirePolicy`] the workload chose at freeze time.
//!
//! Timers carry no effect state — the timer either fires or it does
//! not; the reconciliation semantics live entirely in the restore-side
//! missed-fire policy — so [`reconcile_effect`](TimerResourceProfile::reconcile_effect)
//! returns [`ReconciliationOutcome::Ignored`].

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use wasm_continuity::{
    CapabilityRequirement, Disposition, EffectState, ProfileError, ReconciliationOutcome,
    ResourceProfile, ResourceState, RestoreContext,
};

/// Profile name — matches [`ResourceState::profile`] and
/// [`EffectState::profile`] on any envelope this profile produces or
/// consumes. Source and destination must resolve this name to
/// compatible implementations for the migration to succeed.
pub const PROFILE_NAME: &str = "timer";

/// What the destination should do when a timer's deadline has already
/// passed at restore time. Declared per-timer by the workload at
/// freeze; honoured by [`TimerResourceProfile::restore_resource`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MissedFirePolicy {
    /// Register the timer to fire ASAP on the destination. The
    /// workload sees the fire callback, just late. Appropriate for
    /// "must happen eventually" reminders.
    FireImmediately,
    /// Skip the timer entirely — the workload never observes the
    /// missed fire. Appropriate for advisory / cache-eviction /
    /// retry-in-N-seconds timers where a missed one just means the
    /// next event will re-arm it.
    Drop,
    /// Refuse restoration if the deadline has passed. Appropriate for
    /// deadlines where the workload's semantic depends on the timer
    /// firing before the current wallclock.
    Reject,
}

/// The workload's declaration of a timer's intent. Serialized into
/// [`ResourceState::profile_state`] on freeze; deserialized on
/// restore.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TimerIntent {
    /// Absolute deadline as seconds since the Unix epoch. Absolute
    /// rather than relative because the wallclock gap between freeze
    /// and restore may be arbitrarily large — a relative delay would
    /// silently drift.
    pub deadline_unix_secs: u64,
    /// What restore should do if [`Self::deadline_unix_secs`] has
    /// already passed by the time the destination [`WallClock`] is
    /// consulted. See [`MissedFirePolicy`] for the trade-offs.
    pub missed_fire: MissedFirePolicy,
    /// Opaque payload the workload attaches to the timer — carried
    /// verbatim through freeze/restore. Common shape: a callback id
    /// or a small state blob the workload uses to route the fire.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub payload: Vec<u8>,
}

/// What `restore_resource` did with a given timer. Available to
/// tests and production callers via [`InProcessTimerScheduler::get`]
/// and [`InProcessTimerScheduler::all`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RestoreAction {
    /// Deadline still in the future — a fresh timer was scheduled
    /// for the remaining duration.
    Scheduled,
    /// Deadline in the past + [`MissedFirePolicy::FireImmediately`]
    /// — a timer was scheduled with zero delay.
    FiredImmediately,
    /// Deadline in the past + [`MissedFirePolicy::Drop`] — the
    /// timer was skipped.
    Dropped,
}

/// One row in the reference scheduler. `restore_action` is `None`
/// until [`TimerResourceProfile::restore_resource`] runs against
/// this timer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScheduledTimer {
    /// The workload's declared intent for this timer (absolute
    /// deadline, missed-fire policy, opaque payload).
    pub intent: TimerIntent,
    /// The outcome the profile recorded when
    /// [`TimerResourceProfile::restore_resource`] ran against this
    /// timer, or `None` if restoration has not run yet.
    pub restore_action: Option<RestoreAction>,
}

/// In-process reference backend. Records intents and, after
/// restore, the resulting [`RestoreAction`]. Does not spawn real
/// tokio timers — production embedders wire a real scheduler in
/// their own profile impl or extend this one.
#[derive(Debug, Default)]
pub struct InProcessTimerScheduler {
    timers: Mutex<HashMap<String, ScheduledTimer>>,
}

impl InProcessTimerScheduler {
    /// Construct an empty scheduler. The workload wraps the returned
    /// value in an `Arc` and hands one clone to
    /// [`TimerResourceProfile::new`] so freeze/restore see the same
    /// rows the workload records.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Record (or overwrite) a workload-declared timer intent. Any
    /// prior [`RestoreAction`] for the same id is cleared — recording
    /// a new intent means the timer is being re-armed at the source.
    pub fn record(&self, logical_id: impl Into<String>, intent: TimerIntent) {
        let mut guard = self.timers.lock().expect("timer scheduler poisoned");
        guard.insert(
            logical_id.into(),
            ScheduledTimer {
                intent,
                restore_action: None,
            },
        );
    }

    /// Look up the [`ScheduledTimer`] under `logical_id`, or `None`
    /// if the workload never recorded one. Tests inspect the
    /// post-restore [`ScheduledTimer::restore_action`] via this method
    /// to verify the `Scheduled` / `FiredImmediately` / `Dropped`
    /// branch fired.
    #[must_use]
    pub fn get(&self, logical_id: &str) -> Option<ScheduledTimer> {
        let guard = self.timers.lock().expect("timer scheduler poisoned");
        guard.get(logical_id).cloned()
    }

    /// Snapshot every `(logical_id, timer)` pair. Ordering is
    /// unspecified — the underlying storage is a `HashMap`. Intended
    /// for diagnostics and reconciliation tooling.
    #[must_use]
    pub fn all(&self) -> Vec<(String, ScheduledTimer)> {
        let guard = self.timers.lock().expect("timer scheduler poisoned");
        guard.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
    }

    /// Drop every scheduled timer. Tests use this between scenarios
    /// to reset the reference backend without reconstructing the `Arc`.
    pub fn clear(&self) {
        let mut guard = self.timers.lock().expect("timer scheduler poisoned");
        guard.clear();
    }

    fn install(&self, logical_id: &str, intent: TimerIntent, action: RestoreAction) {
        let mut guard = self.timers.lock().expect("timer scheduler poisoned");
        guard.insert(
            logical_id.to_owned(),
            ScheduledTimer {
                intent,
                restore_action: Some(action),
            },
        );
    }
}

/// Injectable wallclock. Production wiring uses [`SystemClock`];
/// tests substitute a fixed-value clock to exercise the past /
/// future branches of [`TimerResourceProfile::restore_resource`]
/// deterministically without sleeping.
pub trait WallClock: Send + Sync {
    /// Current wallclock, seconds since the Unix epoch. Called by
    /// [`TimerResourceProfile::restore_resource`] to decide whether a
    /// timer's [`TimerIntent::deadline_unix_secs`] lies in the past or
    /// the future.
    fn now_unix_secs(&self) -> u64;
}

/// Real-wallclock implementation of [`WallClock`] that reads
/// [`SystemTime::now`]. Wired by [`TimerResourceProfile::new`]; tests
/// substitute a fixed-value clock via
/// [`TimerResourceProfile::with_clock`] instead.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl WallClock for SystemClock {
    fn now_unix_secs(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
}

/// Bridges an [`InProcessTimerScheduler`] to the [`ResourceProfile`]
/// trait. `Arc` shared so the workload and the profile see the same
/// scheduler.
pub struct TimerResourceProfile {
    scheduler: Arc<InProcessTimerScheduler>,
    clock: Arc<dyn WallClock>,
}

impl TimerResourceProfile {
    /// Construct a profile bound to `scheduler` and driven by
    /// [`SystemClock`]. Register the returned value with the
    /// substrate's [`ProfileRegistry`](wasm_continuity::ProfileRegistry)
    /// under [`PROFILE_NAME`] when your workload holds deadlines that
    /// need to survive a continuity boundary. Timers freeze as
    /// [`Disposition::Recreate`] — the destination reconstructs a fresh
    /// scheduler entry rather than trying to hand off a live handle.
    #[must_use]
    pub fn new(scheduler: Arc<InProcessTimerScheduler>) -> Self {
        Self {
            scheduler,
            clock: Arc::new(SystemClock),
        }
    }

    /// Like [`Self::new`], but with an injected [`WallClock`]. Tests
    /// use this to drive the past/future branches of
    /// [`restore_resource`](ResourceProfile::restore_resource)
    /// deterministically without sleeping.
    #[must_use]
    pub fn with_clock(scheduler: Arc<InProcessTimerScheduler>, clock: Arc<dyn WallClock>) -> Self {
        Self { scheduler, clock }
    }

    /// Borrow the shared `Arc<InProcessTimerScheduler>` so the workload
    /// can keep recording and inspecting timers through the same
    /// backend the profile freezes from.
    #[must_use]
    pub fn scheduler(&self) -> &Arc<InProcessTimerScheduler> {
        &self.scheduler
    }
}

impl Default for TimerResourceProfile {
    fn default() -> Self {
        Self::new(Arc::new(InProcessTimerScheduler::new()))
    }
}

impl std::fmt::Debug for TimerResourceProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TimerResourceProfile")
            .field("scheduler", &self.scheduler)
            .finish_non_exhaustive()
    }
}

impl ResourceProfile for TimerResourceProfile {
    fn name(&self) -> &str {
        PROFILE_NAME
    }

    /// Looks the timer up by `logical_id` in the scheduler and
    /// serializes its [`TimerIntent`] into
    /// [`ResourceState::profile_state`] as JSON. Returns
    /// [`ProfileError::NotFound`] if the workload never recorded a
    /// timer under that id.
    fn freeze_resource(&self, logical_id: &str) -> Result<ResourceState, ProfileError> {
        let scheduled = self
            .scheduler
            .get(logical_id)
            .ok_or_else(|| ProfileError::NotFound(format!("timer {logical_id}")))?;
        let bytes = serde_json::to_vec(&scheduled.intent)
            .map_err(|e| ProfileError::Internal(format!("intent serialize: {e}")))?;
        Ok(ResourceState {
            profile: PROFILE_NAME.to_owned(),
            logical_id: logical_id.to_owned(),
            disposition: Disposition::Recreate,
            profile_state: bytes,
        })
    }

    /// Deserializes the [`TimerIntent`], compares its deadline to
    /// [`WallClock::now_unix_secs`], and either installs a fresh
    /// scheduled timer, records `FiredImmediately`, records
    /// `Dropped`, or refuses restoration per the intent's
    /// [`MissedFirePolicy`]. Returns [`ProfileError::Incompatible`]
    /// when the envelope's profile name is not `timer`, or
    /// [`ProfileError::Rejected`] when the policy is `Reject` and
    /// the deadline has passed.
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
        let intent: TimerIntent = serde_json::from_slice(&state.profile_state)
            .map_err(|e| ProfileError::Internal(format!("intent deserialize: {e}")))?;

        let now = self.clock.now_unix_secs();
        let action = if intent.deadline_unix_secs > now {
            RestoreAction::Scheduled
        } else {
            match intent.missed_fire {
                MissedFirePolicy::FireImmediately => RestoreAction::FiredImmediately,
                MissedFirePolicy::Drop => RestoreAction::Dropped,
                MissedFirePolicy::Reject => {
                    return Err(ProfileError::Rejected(format!(
                        "timer '{}': deadline passed (deadline={} now={})",
                        state.logical_id, intent.deadline_unix_secs, now
                    )));
                }
            }
        };

        self.scheduler.install(&state.logical_id, intent, action);
        Ok(())
    }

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

    fn capability_requirements(&self, logical_id: &str) -> Vec<CapabilityRequirement> {
        vec![CapabilityRequirement {
            name: format!("timer:{logical_id}"),
            scope: Some("schedule".into()),
            claims: serde_json::Value::Null,
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasm_continuity::{Generation, WorkloadId};

    struct FixedClock(u64);

    impl WallClock for FixedClock {
        fn now_unix_secs(&self) -> u64 {
            self.0
        }
    }

    fn ctx() -> RestoreContext {
        RestoreContext::new(WorkloadId::new(), Generation::new(2))
    }

    fn intent(deadline: u64, policy: MissedFirePolicy) -> TimerIntent {
        TimerIntent {
            deadline_unix_secs: deadline,
            missed_fire: policy,
            payload: b"cb-42".to_vec(),
        }
    }

    fn freeze_with_clock(now: u64, deadline: u64, policy: MissedFirePolicy) -> ResourceState {
        let scheduler = Arc::new(InProcessTimerScheduler::new());
        scheduler.record("t-1", intent(deadline, policy));
        let profile = TimerResourceProfile::with_clock(scheduler, Arc::new(FixedClock(now)));
        profile.freeze_resource("t-1").unwrap()
    }

    #[test]
    fn freeze_resource_captures_timer_intent() {
        let scheduler = Arc::new(InProcessTimerScheduler::new());
        let want = intent(1_800_000_000, MissedFirePolicy::FireImmediately);
        scheduler.record("t-1", want.clone());
        let profile =
            TimerResourceProfile::with_clock(scheduler, Arc::new(FixedClock(1_700_000_000)));

        let frozen = profile.freeze_resource("t-1").unwrap();
        assert_eq!(frozen.profile, PROFILE_NAME);
        assert_eq!(frozen.logical_id, "t-1");
        assert_eq!(frozen.disposition, Disposition::Recreate);

        let round_tripped: TimerIntent = serde_json::from_slice(&frozen.profile_state).unwrap();
        assert_eq!(round_tripped, want);
    }

    #[test]
    fn restore_future_deadline_schedules_a_fresh_timer() {
        let deadline = 1_800_000_000;
        let state = freeze_with_clock(deadline - 10, deadline, MissedFirePolicy::FireImmediately);

        let dst_scheduler = Arc::new(InProcessTimerScheduler::new());
        let dst = TimerResourceProfile::with_clock(
            Arc::clone(&dst_scheduler),
            Arc::new(FixedClock(deadline - 10)),
        );
        dst.restore_resource(&state, &ctx()).unwrap();

        let scheduled = dst_scheduler.get("t-1").expect("timer was installed");
        assert_eq!(scheduled.restore_action, Some(RestoreAction::Scheduled));
        assert_eq!(scheduled.intent.deadline_unix_secs, deadline);
    }

    #[test]
    fn restore_past_deadline_with_fire_immediately_records_fired_immediately() {
        let deadline = 1_800_000_000;
        let state = freeze_with_clock(deadline - 60, deadline, MissedFirePolicy::FireImmediately);

        let dst_scheduler = Arc::new(InProcessTimerScheduler::new());
        let dst = TimerResourceProfile::with_clock(
            Arc::clone(&dst_scheduler),
            Arc::new(FixedClock(deadline + 60)),
        );
        dst.restore_resource(&state, &ctx()).unwrap();

        let scheduled = dst_scheduler.get("t-1").unwrap();
        assert_eq!(
            scheduled.restore_action,
            Some(RestoreAction::FiredImmediately)
        );
    }

    #[test]
    fn restore_past_deadline_with_drop_records_dropped() {
        let deadline = 1_800_000_000;
        let state = freeze_with_clock(deadline - 60, deadline, MissedFirePolicy::Drop);

        let dst_scheduler = Arc::new(InProcessTimerScheduler::new());
        let dst = TimerResourceProfile::with_clock(
            Arc::clone(&dst_scheduler),
            Arc::new(FixedClock(deadline + 60)),
        );
        dst.restore_resource(&state, &ctx()).unwrap();

        let scheduled = dst_scheduler.get("t-1").unwrap();
        assert_eq!(scheduled.restore_action, Some(RestoreAction::Dropped));
    }

    #[test]
    fn restore_past_deadline_with_reject_returns_error_with_deadline_passed_reason() {
        let deadline = 1_800_000_000;
        let state = freeze_with_clock(deadline - 60, deadline, MissedFirePolicy::Reject);

        let dst_scheduler = Arc::new(InProcessTimerScheduler::new());
        let dst = TimerResourceProfile::with_clock(
            Arc::clone(&dst_scheduler),
            Arc::new(FixedClock(deadline + 60)),
        );
        let err = dst.restore_resource(&state, &ctx()).unwrap_err();
        match err {
            ProfileError::Rejected(msg) => assert!(
                msg.contains("deadline passed"),
                "expected `deadline passed` in error, got: {msg}"
            ),
            other => panic!("expected Rejected, got {other:?}"),
        }
        assert!(
            dst_scheduler.get("t-1").is_none(),
            "rejected restore must not install the timer"
        );
    }

    #[test]
    fn freeze_of_unknown_timer_is_not_found() {
        let profile = TimerResourceProfile::default();
        let err = profile.freeze_resource("does-not-exist").unwrap_err();
        assert!(matches!(err, ProfileError::NotFound(_)));
    }

    #[test]
    fn restore_rejects_profile_name_mismatch() {
        let profile = TimerResourceProfile::default();
        let bogus = ResourceState {
            profile: "not-timer".into(),
            logical_id: "t-1".into(),
            disposition: Disposition::Recreate,
            profile_state: Vec::new(),
        };
        let err = profile.restore_resource(&bogus, &ctx()).unwrap_err();
        assert!(matches!(err, ProfileError::Incompatible(_)));
    }

    #[test]
    fn reconcile_effect_returns_ignored() {
        use wasm_continuity::{EffectStatus, ReplayPolicy};
        let profile = TimerResourceProfile::default();
        let effect = EffectState {
            operation_id: "op-1".into(),
            profile: PROFILE_NAME.into(),
            resource: "t-1".into(),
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
    fn profile_is_object_safe_and_dispatches_via_trait() {
        let profile: Box<dyn ResourceProfile + Send + Sync> =
            Box::new(TimerResourceProfile::default());
        assert_eq!(profile.name(), PROFILE_NAME);
    }
}
