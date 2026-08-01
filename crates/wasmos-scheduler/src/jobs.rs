//! Job + trigger + state types for the Slice-S1 scheduler.
//!
//! [`Job`] is the record the [`crate::store::SchedulerStore`] persists.
//! [`Trigger`] enumerates the four firing patterns ADR-0013 §Context
//! commits to. [`JobState`] captures the lifecycle transitions Slice
//! S1's `pause` / `resume` / `cancel` procedures drive.
//!
//! Every type is `serde` round-trippable — the store uses that today
//! for the `describe` procedure's JSON row, and Slice S3's `KvStore`
//! impl will use it to serialize records into `wasmos:host/kv`.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The four trigger patterns Slice-S1 accepts on `schedule`.
///
/// Encoded on the wire as the ADR-0013 §Notes JSON envelope
/// `{ "kind": "at"|"after"|"cron"|"once-on-boot", "value": <...> }`.
/// This `serde` tagging keeps the wire shape stable as new trigger
/// kinds land (e.g. `event(...)` when the event bus exists per
/// ADR-0013 §Non-goals).
///
/// Slice S1 only validates the envelope; no timer arms and no cron
/// expression is parsed. The `cron` crate lands with Slice S3.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum Trigger {
    /// Fire once at the given wall-clock time (Unix epoch seconds).
    At(u64),
    /// Fire once after the given duration (seconds).
    After(u64),
    /// Recurring cron expression. Slice S1 stores the string
    /// verbatim; Slice S3 parses + arms it.
    Cron(String),
    /// Fire exactly once at scheduler start (i.e. next boot).
    OnceOnBoot,
}

/// Job lifecycle state. Transitions gated by
/// [`JobState::next_after`] so procedure handlers can reject an
/// illegal transition (e.g. resuming a completed job) at the store
/// boundary rather than mid-way through a mutation.
///
/// Slice S1 never transitions a job to [`JobState::Completed`] — the
/// firing engine that would flip a `once-on-boot` job to completed
/// after its lone firing arrives in Slice S2. The variant exists on
/// day one so store impls (in-memory + future KV) never need a
/// schema bump when Slice S2 lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobState {
    /// Freshly created, awaiting its trigger. `resume`'s target.
    Scheduled,
    /// `pause`'s target. `resume` transitions back to `Scheduled`.
    Paused,
    /// Terminal state a Slice-S2 firing engine sets after a
    /// non-recurring trigger fires. Slice S1 never sets it.
    Completed,
    /// Terminal state `cancel` sets. No further transitions.
    Cancelled,
}

impl JobState {
    /// True when the state is one of the two terminal states
    /// (`Completed`, `Cancelled`). Terminal states reject all
    /// further `pause` / `resume` / `cancel` transitions.
    #[must_use]
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled)
    }

    /// Compute the state a valid transition to `target` would
    /// produce, or return the illegal (`from`, `to`) pair for the
    /// caller to error on.
    ///
    /// Legal transitions:
    ///
    /// | from       | to         | allowed? |
    /// |------------|------------|----------|
    /// | Scheduled  | Paused     | yes (pause) |
    /// | Paused     | Scheduled  | yes (resume) |
    /// | Scheduled  | Cancelled  | yes (cancel) |
    /// | Paused     | Cancelled  | yes (cancel) |
    /// | any other combination | | no |
    ///
    /// # Errors
    ///
    /// Returns `Err((self, target))` when the transition is not
    /// legal. Callers map this to `ProcedureError::Conflict`.
    pub fn next_after(self, target: Self) -> Result<Self, (Self, Self)> {
        match (self, target) {
            (Self::Scheduled, Self::Paused) => Ok(Self::Paused),
            (Self::Paused, Self::Scheduled) => Ok(Self::Scheduled),
            (Self::Scheduled | Self::Paused, Self::Cancelled) => Ok(Self::Cancelled),
            _ => Err((self, target)),
        }
    }
}

/// One scheduled job. The shape ADR-0013 §Persistence commits to;
/// Slice S3's `KvStore` will serialize this via serde at
/// `sched/job/{uuid}`.
///
/// `PartialEq` participates in test-facing round-trip assertions
/// through the store (e.g. `assert_eq!(store.get_job(id), Ok(job))`);
/// every field is `PartialEq`, so the derive is a straight extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    /// UUIDv7 handle. Also the store key; duplicated on the record
    /// so `list()` / `describe()` can serialize rows without a
    /// second lookup.
    pub id: Uuid,
    /// Caller-supplied name from the `schedule(name, ...)` call.
    /// Not unique — repeated schedules with the same name and no
    /// `idempotency_key` create distinct jobs.
    pub name: String,
    /// Fully-qualified `schema.procedure` the scheduler will CALL
    /// when the trigger fires. Slice S1 stores this verbatim; Slice
    /// S2's dispatcher validates that the target is a registered
    /// procedure at fire time.
    pub target: String,
    /// Positional argument list the scheduler will pass to the
    /// target procedure, encoded as a JSON array string per the
    /// ADR-0013 §Decision `arguments: policy-json` note. Slice S1
    /// stores verbatim; Slice S2 decodes it before dispatch.
    pub arguments_json: String,
    /// The firing trigger the caller requested.
    pub trigger: Trigger,
    /// Current lifecycle state. See [`JobState`] for the transition
    /// graph.
    pub state: JobState,
    /// Wall-clock nanoseconds since Unix epoch at `schedule` time.
    /// Best-effort — `SystemTime::now` may skew; audit records carry
    /// the correlation id for ordering purposes.
    pub created_at: u64,
    /// Wall-clock nanoseconds since Unix epoch of the last firing,
    /// if any. Slice S1 never sets this (no firings happen). Slice
    /// S2's firing engine stamps it after each dispatch completes.
    pub last_firing_at: Option<u64>,
    /// History of firings for this job. Slice S1 always empty; Slice
    /// S2's firing engine (both timer-driven and `trigger-now`) appends
    /// one entry per dispatch. `describe` surfaces this list. Kept
    /// unbounded in S2 — bounded retention lands with `purge-history`
    /// gaining real semantics in S4.
    #[serde(default)]
    pub firings: Vec<Firing>,
}

/// One record of a job firing — recorded by both the timer-driven
/// driver task and `trigger-now`. Persisted alongside the [`Job`]
/// itself in Slice-S2's [`crate::store::InMemoryStore`]; Slice-S3's
/// KV store will hoist these out to the `sched/firing/{uuid}/{op-id}`
/// keys ADR-0013 §Persistence names.
///
/// A firing is only recorded once `dispatcher.dispatch(...)` has
/// returned (or errored) — so `started_at <= completed_at` always
/// holds and `result_summary` is a terminal summary rather than a
/// mid-flight status. The workflow substrate follow-up ADR (see
/// ADR-0013 §Consequences) is what would grow mid-flight progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Firing {
    /// The job that fired.
    pub job_id: Uuid,
    /// `sched:{uuid}` workflow-id per ADR-0013 §Workflow-id-semantics —
    /// same string `trigger-now` returned (for a trigger-now firing)
    /// or the same shape the driver task minted (for a timer-driven
    /// firing).
    pub workflow_id: String,
    /// Wall-clock nanoseconds since Unix epoch at dispatch start.
    pub started_at: u64,
    /// Wall-clock nanoseconds since Unix epoch at dispatch return.
    pub completed_at: u64,
    /// Human-readable terminal summary — one of `"ok:void"`,
    /// `"ok:rows[N]"`, `"ok:workflow-id"`, or `"err:<variant>"`.
    /// Stringly-typed by design in S2; a typed `FiringOutcome` shape
    /// lands with S4's `describe` extension.
    pub result_summary: String,
}

impl Firing {
    /// Construct a firing record from its parts. Callers stamp the
    /// summary based on the [`ProcedureResult`] the dispatcher
    /// returned. Extracted so the timer-driven driver task and the
    /// `trigger-now` sync path emit an identical shape.
    #[must_use]
    pub fn new(
        job_id: Uuid,
        workflow_id: String,
        started_at: u64,
        completed_at: u64,
        result_summary: String,
    ) -> Self {
        Self {
            job_id,
            workflow_id,
            started_at,
            completed_at,
            result_summary,
        }
    }
}

impl Job {
    /// Construct a freshly-scheduled job with `state = Scheduled`
    /// and `last_firing_at = None`. Used by the `schedule` procedure
    /// handler.
    #[must_use]
    pub fn new(
        id: Uuid,
        name: String,
        target: String,
        arguments_json: String,
        trigger: Trigger,
        created_at: u64,
    ) -> Self {
        Self {
            id,
            name,
            target,
            arguments_json,
            trigger,
            state: JobState::Scheduled,
            created_at,
            last_firing_at: None,
            firings: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_round_trips_through_serde() {
        for trigger in [
            Trigger::At(1_700_000_000),
            Trigger::After(60),
            Trigger::Cron("*/5 * * * *".into()),
            Trigger::OnceOnBoot,
        ] {
            let wire = serde_json::to_string(&trigger).expect("serialize");
            let back: Trigger = serde_json::from_str(&wire).expect("deserialize");
            assert_eq!(trigger, back, "round-trip mismatch: {wire}");
        }
    }

    #[test]
    fn trigger_wire_shape_matches_adr_0013() {
        // ADR-0013 §Notes commits to `{ "kind": "...", "value": <...> }`.
        assert_eq!(
            serde_json::to_string(&Trigger::At(1_700_000_000)).unwrap(),
            r#"{"kind":"at","value":1700000000}"#
        );
        assert_eq!(
            serde_json::to_string(&Trigger::After(60)).unwrap(),
            r#"{"kind":"after","value":60}"#
        );
        assert_eq!(
            serde_json::to_string(&Trigger::Cron("* * * * *".into())).unwrap(),
            r#"{"kind":"cron","value":"* * * * *"}"#
        );
        // `once-on-boot` is a unit variant — serde emits just the tag,
        // no `value` field. Callers who want to send `{"kind":"once-on-boot"}`
        // may omit the value; explicit `null` is also accepted.
        assert_eq!(
            serde_json::to_string(&Trigger::OnceOnBoot).unwrap(),
            r#"{"kind":"once-on-boot"}"#
        );
    }

    #[test]
    fn job_state_legal_transitions() {
        // pause / resume cycle.
        assert_eq!(
            JobState::Scheduled.next_after(JobState::Paused),
            Ok(JobState::Paused)
        );
        assert_eq!(
            JobState::Paused.next_after(JobState::Scheduled),
            Ok(JobState::Scheduled)
        );
        // cancel from either active state.
        assert_eq!(
            JobState::Scheduled.next_after(JobState::Cancelled),
            Ok(JobState::Cancelled)
        );
        assert_eq!(
            JobState::Paused.next_after(JobState::Cancelled),
            Ok(JobState::Cancelled)
        );
    }

    #[test]
    fn job_state_illegal_transitions_rejected() {
        // cannot pause a paused job / resume a running one.
        assert_eq!(
            JobState::Paused.next_after(JobState::Paused),
            Err((JobState::Paused, JobState::Paused))
        );
        assert_eq!(
            JobState::Scheduled.next_after(JobState::Scheduled),
            Err((JobState::Scheduled, JobState::Scheduled))
        );
        // terminal states reject everything.
        for from in [JobState::Cancelled, JobState::Completed] {
            for to in [
                JobState::Scheduled,
                JobState::Paused,
                JobState::Cancelled,
                JobState::Completed,
            ] {
                assert!(
                    from.next_after(to).is_err(),
                    "terminal {from:?} should reject → {to:?}"
                );
            }
        }
    }

    #[test]
    fn job_state_terminal_predicate() {
        assert!(JobState::Cancelled.is_terminal());
        assert!(JobState::Completed.is_terminal());
        assert!(!JobState::Scheduled.is_terminal());
        assert!(!JobState::Paused.is_terminal());
    }

    #[test]
    fn job_new_starts_scheduled_no_firings() {
        let id = Uuid::now_v7();
        let job = Job::new(
            id,
            "nightly".into(),
            "wasmos.system.refresh".into(),
            "[]".into(),
            Trigger::Cron("0 0 * * *".into()),
            42,
        );
        assert_eq!(job.id, id);
        assert_eq!(job.state, JobState::Scheduled);
        assert_eq!(job.created_at, 42);
        assert!(job.last_firing_at.is_none());
    }
}
