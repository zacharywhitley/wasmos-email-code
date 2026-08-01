//! [`wasm_continuity_conformance`] fixture and runner for
//! [`TimerResourceProfile`].
//!
//! Seeds a housekeeping timer with a far-future deadline (year ~2280) so
//! the destination's [`WallClock`] reads it as still in the future
//! regardless of when the test runs; that keeps
//! [`ResourceProfile::restore_resource`] on the [`Scheduled`]
//! branch. `fresh_destination_profile` constructs a completely new
//! `InProcessTimerScheduler` — the timer profile stores its intents in
//! the scheduler, so a truly independent destination must have its own.

use std::sync::Arc;

use wasm_continuity::ResourceProfile;
use wasm_continuity_conformance::{assert_conformant, ProfileFixture};
use wasm_continuity_timer::{
    InProcessTimerScheduler, MissedFirePolicy, TimerIntent, TimerResourceProfile,
};

const SEEDED_TIMER_ID: &str = "conformance-timer";
/// Deep-future UNIX timestamp (~year 2280). Well outside the range any
/// realistic [`WallClock`] reading will pass, so `restore_resource`
/// always installs the timer as [`RestoreAction::Scheduled`] without
/// depending on [`MissedFirePolicy`].
const FAR_FUTURE_DEADLINE: u64 = 9_800_000_000;

struct TimerFixture {
    scheduler: Arc<InProcessTimerScheduler>,
    profile: TimerResourceProfile,
}

impl TimerFixture {
    fn new() -> Self {
        let scheduler = Arc::new(InProcessTimerScheduler::new());
        let profile = TimerResourceProfile::new(Arc::clone(&scheduler));
        Self { scheduler, profile }
    }
}

impl ProfileFixture for TimerFixture {
    fn profile(&self) -> &dyn ResourceProfile {
        &self.profile
    }

    fn seed_valid_resource(&self) -> String {
        // Idempotent by design: `record` overwrites any prior entry
        // under the same id, so repeated seeding leaves the fixture in
        // the same shape.
        self.scheduler.record(
            SEEDED_TIMER_ID,
            TimerIntent {
                deadline_unix_secs: FAR_FUTURE_DEADLINE,
                missed_fire: MissedFirePolicy::FireImmediately,
                payload: b"conformance-payload".to_vec(),
            },
        );
        SEEDED_TIMER_ID.to_owned()
    }

    // Timers have no effect journal — `seed_valid_effect` stays at the
    // default `None`.

    fn fresh_destination_profile(&self) -> Option<Box<dyn ResourceProfile + Send + Sync>> {
        // A wholly fresh scheduler: the destination profile is
        // independent of the source's scheduler storage.
        Some(Box::new(TimerResourceProfile::new(Arc::new(
            InProcessTimerScheduler::new(),
        ))))
    }
}

#[test]
fn profile_is_conformant() {
    assert_conformant(&TimerFixture::new());
}
