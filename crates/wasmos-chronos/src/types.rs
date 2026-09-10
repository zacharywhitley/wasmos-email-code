//! Chronos data model — the six core types + seven policy records
//! that back everything else in the crate.
//!
//! Mirrors `wit/deps/wasmos-chronos/chronos.wit` field-for-field so
//! that WIT-side and Rust-side callers see the same shape. Serde
//! derives use `tag = "kind", content = "value", rename_all =
//! "kebab-case"` for tagged enums, matching the workspace convention
//! established by `wasmos-sql-types` and `wasmos-capability-authority`.
//!
//! # Core types
//!
//! - [`Job`] + [`JobRevision`] — durable named definition.
//! - [`Occurrence`] — one logical scheduled firing. IDs deterministic
//!   via [`occurrence_id`] so restart recovery and leader changes
//!   don't duplicate occurrences.
//! - [`Execution`] — one processing attempt of an occurrence.
//! - [`Attempt`] — one invocation attempt within an execution.
//! - [`Claim`] — durable ownership assertion with monotonic
//!   [`Claim::lease_epoch`] fencing.
//!
//! # Policy records
//!
//! [`JobPolicies`] bundles seven sub-records: [`MisfirePolicy`],
//! [`ConcurrencyPolicy`], [`RetryPolicy`], [`TimeoutPolicy`],
//! [`DeliveryPolicy`], [`RetentionPolicy`], plus the misfire grace
//! period. [`PlacementPolicy`] lives separately on [`Job`] because
//! placement is a deployment concern, not a per-firing policy.

use std::fmt;
use std::time::{Duration as StdDuration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

// ---------------------------------------------------------------------
// Identifiers
// ---------------------------------------------------------------------

/// UUIDv7 identifier for a [`Job`].
pub type JobId = Uuid;
/// Deterministic identifier for an [`Occurrence`] — derived from
/// `(job_id, job_revision, scheduled_at)` via [`occurrence_id`].
pub type OccurrenceId = Uuid;
/// UUIDv7 identifier for an [`Execution`].
pub type ExecutionId = Uuid;
/// UUIDv7 identifier for an [`Attempt`].
pub type AttemptId = Uuid;
/// UUIDv7 identifier for a [`Claim`].
pub type ClaimId = Uuid;
/// UUIDv7 identifier for a worker.
pub type WorkerId = Uuid;

/// Monotonic lease epoch for [`Claim`] fencing. Bumped on every
/// re-claim so stale workers cannot commit completion after ownership
/// has moved. See ADR-0015 §Distributed coordination.
pub type LeaseEpoch = u64;

/// Fixed UUID namespace for Chronos occurrence-ids. Arbitrary but
/// stable — do not change without a migration story, since existing
/// deterministic occurrence-ids would no longer round-trip.
const OCCURRENCE_NAMESPACE: Uuid = Uuid::from_bytes([
    0x67, 0x8e, 0xc7, 0x60, 0x3c, 0x11, 0x4b, 0x1f, 0x9d, 0x82, 0xc1, 0x0e, 0xf0, 0x15, 0x00, 0x01,
]);

/// Compute a deterministic [`OccurrenceId`] from a job's identity,
/// revision, and scheduled instant. Duplicate suppression across
/// restart and leader change depends on this being a pure function
/// of its inputs — do not add randomness.
///
/// Uses a UUIDv5 (SHA-1 namespace hash) so no additional crypto dep
/// is needed beyond the `uuid` crate itself. SHA-1's collision
/// resistance is more than adequate for occurrence-id uniqueness
/// within a single job (attackers cannot force collisions here since
/// the inputs are internal to Chronos).
#[must_use]
pub fn occurrence_id(job_id: JobId, revision: u64, scheduled_at: Datetime) -> OccurrenceId {
    let mut buf = [0u8; 16 + 8 + 8 + 4];
    buf[..16].copy_from_slice(job_id.as_bytes());
    buf[16..24].copy_from_slice(&revision.to_be_bytes());
    buf[24..32].copy_from_slice(&scheduled_at.seconds.to_be_bytes());
    buf[32..36].copy_from_slice(&scheduled_at.nanoseconds.to_be_bytes());
    Uuid::new_v5(&OCCURRENCE_NAMESPACE, &buf)
}

// ---------------------------------------------------------------------
// Wall-clock + duration types (mirror WIT records)
// ---------------------------------------------------------------------

/// Wall-clock instant. Seconds + nanoseconds since Unix epoch.
/// Signed seconds so pre-epoch times are representable, matching WIT
/// `datetime.seconds: s64`.
///
/// Ordering is lexicographic on `(seconds, nanoseconds)` — earlier
/// instants sort first. Derived `Ord` because field declaration
/// order matches the intended sort.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Datetime {
    /// Seconds since Unix epoch. May be negative.
    pub seconds: i64,
    /// Nanoseconds into the second `[0, 1_000_000_000)`.
    pub nanoseconds: u32,
}

impl Datetime {
    /// Construct from `SystemTime`. Saturates on pre-epoch.
    #[must_use]
    pub fn from_system_time(t: SystemTime) -> Self {
        t.duration_since(UNIX_EPOCH).map_or(
            Self {
                seconds: 0,
                nanoseconds: 0,
            },
            |d| Self {
                seconds: i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
                nanoseconds: d.subsec_nanos(),
            },
        )
    }

    /// Construct from Unix seconds (no nanosecond component).
    #[must_use]
    pub const fn from_unix_secs(seconds: i64) -> Self {
        Self {
            seconds,
            nanoseconds: 0,
        }
    }
}

/// Positive duration. Mirrors WIT `duration`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct Duration {
    /// Whole seconds.
    pub seconds: u64,
    /// Nanoseconds into the second `[0, 1_000_000_000)`.
    pub nanoseconds: u32,
}

impl Duration {
    /// Convert to `std::time::Duration`.
    #[must_use]
    pub fn to_std(&self) -> StdDuration {
        StdDuration::new(self.seconds, self.nanoseconds)
    }

    /// Construct from `std::time::Duration`.
    #[must_use]
    pub fn from_std(d: StdDuration) -> Self {
        Self {
            seconds: d.as_secs(),
            nanoseconds: d.subsec_nanos(),
        }
    }

    /// Construct from whole seconds.
    #[must_use]
    pub const fn from_secs(seconds: u64) -> Self {
        Self {
            seconds,
            nanoseconds: 0,
        }
    }
}

/// Free-form key/value used in metadata, weighted labels, and grant
/// constraint keys (see ADR-0015 §Capability enforcement D8 for the
/// stable constraint-JSON key convention).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyValue {
    /// Key.
    pub key: String,
    /// Value.
    pub value: String,
}

// ---------------------------------------------------------------------
// Pagination
// ---------------------------------------------------------------------

/// Page cursor accepted by `list-jobs` / `list-occurrences`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRequest {
    /// Opaque cursor from a previous [`PageInfo::next_cursor`], or
    /// `None` to start at the beginning.
    pub cursor: Option<String>,
    /// Maximum rows to return.
    pub limit: u32,
}

/// Page cursor returned alongside a page of results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageInfo {
    /// Cursor for the next page, or `None` if the last page.
    pub next_cursor: Option<String>,
}

// ---------------------------------------------------------------------
// Schedule
// ---------------------------------------------------------------------

/// Cron expression dialect. Standard five-field for Phase 1; Quartz
/// variants enumerated for future extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CronDialect {
    /// Standard Unix five-field: `minute hour dom month dow`.
    StandardFiveField,
    /// Quartz six-field with seconds prepended.
    QuartzSixField,
    /// Quartz seven-field with year appended.
    QuartzSevenField,
}

/// Interval schedule mode. See Chronos spec §8.3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IntervalMode {
    /// Next occurrence anchored on the schedule start; runtime does
    /// not shift subsequent times.
    FixedRate,
    /// Next occurrence anchored on the previous execution's
    /// completion.
    FixedDelay,
}

/// One-shot schedule: fires once at [`OnceSchedule::at`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnceSchedule {
    /// The instant to fire at.
    pub at: Datetime,
}

/// Interval schedule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntervalSchedule {
    /// Interval between occurrences.
    pub every: Duration,
    /// Fixed-rate or fixed-delay.
    pub mode: IntervalMode,
    /// Anchor instant. If `None`, defaults to job creation time.
    pub anchor: Option<Datetime>,
}

/// Policy for a cron expression whose local wall-clock time does not
/// exist on a spring-forward day. No cron crate exposes this
/// classification; Chronos owns it atop `chrono-tz`'s
/// [`chrono::LocalResult`] (spec §8.6, ADR-0015 §Cron).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NonexistentTimePolicy {
    /// Drop the occurrence entirely (default). Spring-forward 02:30
    /// with a `30 2 * * *` schedule → no fire that day.
    #[default]
    Skip,
    /// Advance to the next valid local instant (the DST transition
    /// moment). Spring-forward 02:30 → 03:00.
    Shift,
}

/// Policy for a cron expression whose local wall-clock time occurs
/// twice on a fall-back day. See spec §8.6, ADR-0015 §Cron.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RepeatedTimePolicy {
    /// Fire at the first (earlier) occurrence (default). Fall-back
    /// 01:30 → 01:30 EDT (before the rollback).
    #[default]
    First,
    /// Fire at the second (later) occurrence. Fall-back 01:30 →
    /// 01:30 EST (after the rollback).
    Second,
    /// Fire at both occurrences. The scheduler returns the earlier
    /// instant on the first call and the later instant on the
    /// dispatcher's follow-up call (using the earlier instant as
    /// the new `from` cursor).
    Both,
}

/// DST policy pair for a [`CronSchedule`], per Chronos spec §8.6.
/// Defaults (`Skip` + `First`) match the behavior a caller gets when
/// the field is absent from serialized input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DstPolicy {
    /// How to resolve a wall-clock time that does not exist because
    /// the local clock jumped forward.
    pub nonexistent_time: NonexistentTimePolicy,
    /// How to resolve a wall-clock time that occurs twice because
    /// the local clock rolled back.
    pub repeated_time: RepeatedTimePolicy,
}

/// Cron schedule with IANA timezone. DST resolution is Chronos-owned
/// via [`DstPolicy`] atop `chrono-tz`'s
/// [`chrono::LocalResult`] handling — no cron crate exposes the
/// nonexistent/repeated matrix (spec §8.6, ADR-0015 §Cron).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CronSchedule {
    /// The cron expression.
    pub expression: String,
    /// Which cron dialect the expression uses.
    pub dialect: CronDialect,
    /// IANA timezone identifier (e.g. `"America/New_York"`). Required
    /// — fixed-offset strings are rejected at parse time.
    pub timezone: String,
    /// DST policy for nonexistent + repeated wall-clock times.
    /// `#[serde(default)]` preserves round-trip compatibility with
    /// serialized [`CronSchedule`]s that predate the field — missing
    /// values deserialize to `Skip` + `First`, matching the semantics
    /// callers got before the field was added.
    #[serde(default)]
    pub dst_policy: DstPolicy,
}

/// A schedule variant. See Chronos spec §8.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum Schedule {
    /// One-time schedule.
    Once(OnceSchedule),
    /// Interval schedule.
    Interval(IntervalSchedule),
    /// Cron schedule.
    Cron(CronSchedule),
}

// ---------------------------------------------------------------------
// Invocation target
// ---------------------------------------------------------------------

/// Encoding of `arguments` / `payload` / `request` byte blobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArgumentEncoding {
    /// WIT canonical ABI.
    WitValue,
    /// JSON.
    Json,
    /// MessagePack.
    MessagePack,
    /// Opaque bytes — no encoding contract.
    Opaque,
}

/// Content-addressed or registry-addressed component reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum ComponentReference {
    /// SHA-256 content digest (e.g. `sha256:...`).
    Digest(String),
    /// Registry name + version (e.g. `tegmentum/backup:1.4.2`).
    RegistryName(String),
    /// Local installation name.
    InstalledName(String),
}

/// Component invocation target.
///
/// Accepted at `create-job` and dispatched through the
/// [`crate::dispatcher::ComponentTargetDispatcher`] trait seam
/// (ADR-0015 §Rollout S5 partial landing). Absent an embedder-
/// installed backend, the default
/// [`crate::dispatcher::NullComponentTargetDispatcher`] returns a
/// stable `chronos.component / component-runtime-unavailable`
/// [`ExecutionError`]. See `docs/design/chronos-actor-targets.md`
/// for the seam shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentTarget {
    /// Which component to invoke.
    pub component: ComponentReference,
    /// WIT interface name.
    pub interface_name: String,
    /// Function name on the interface.
    pub function_name: String,
    /// Optional pinned interface hash for D6 mismatch detection.
    pub interface_hash: Option<String>,
    /// Encoded arguments.
    pub arguments: Vec<u8>,
    /// How the arguments are encoded.
    pub argument_encoding: ArgumentEncoding,
}

/// Actor invocation target.
///
/// Accepted at `create-job` and dispatched through the
/// [`crate::dispatcher::ActorTargetDispatcher`] trait seam (ADR-0015
/// §Rollout S5 partial landing). Absent an embedder-installed
/// backend, the default
/// [`crate::dispatcher::NullActorTargetDispatcher`] returns a stable
/// `chronos.actor / actor-runtime-unavailable` [`ExecutionError`].
/// A girder-backed backend is a follow-up; see
/// `docs/design/chronos-actor-targets.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorTarget {
    /// Actor address.
    pub actor: String,
    /// Message type name.
    pub message_type: String,
    /// Encoded payload.
    pub payload: Vec<u8>,
    /// How the payload is encoded.
    pub argument_encoding: ArgumentEncoding,
}

/// SQL service invocation target. **The only S1-supported target.**
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceTarget {
    /// SQL schema, e.g. `"wasmos.components"`.
    pub service: String,
    /// Operation on the schema, e.g. `"start"`.
    pub operation: String,
    /// Encoded request.
    pub request: Vec<u8>,
    /// How the request is encoded.
    pub argument_encoding: ArgumentEncoding,
}

/// Invocation target variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum InvocationTarget {
    /// Component target (Phase 3+).
    Component(ComponentTarget),
    /// Actor target (Phase 3+).
    Actor(ActorTarget),
    /// SQL service target (Phase 1).
    Service(ServiceTarget),
}

// ---------------------------------------------------------------------
// Execution identity
// ---------------------------------------------------------------------

/// Principal kind. Mirrors `wasmos_capability::PrincipalKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PrincipalKind {
    /// Boot-time principal (configuration digest URI as `id`).
    Boot,
    /// A live component instance.
    Component,
    /// A SQL session.
    Session,
    /// A named service (e.g. `"wasmos-chronos"`).
    Service,
    /// A user or operator.
    User,
}

/// Structured principal reference.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PrincipalRef {
    /// Kind of principal.
    pub kind: PrincipalKind,
    /// Identifier (component instance UUID, service name, etc.).
    pub id: String,
}

/// Delegated execution identity — the principal Chronos presents to
/// `wasmos-capability-authority` at dispatch time, the list of grant
/// UUIDs the job may exercise, and an optional pinned WIT interface
/// hash for argument validation. See ADR-0015 §Capability enforcement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionIdentity {
    /// Delegated principal.
    pub principal: PrincipalRef,
    /// Grant UUIDs from `wasmos-capability-authority`. Real jobs need
    /// multiple grants (dispatch + http + fs + secret).
    pub grants: Vec<String>,
    /// Pinned target WIT interface hash for argument-shape validation.
    pub interface_hash: Option<String>,
}

// ---------------------------------------------------------------------
// Policies
// ---------------------------------------------------------------------

/// Bounded catch-up policy for [`MisfirePolicy::CatchUp`]. A maximum
/// is required to prevent unbounded recovery storms (spec §12.5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatchUpPolicy {
    /// Cap on catch-up occurrences per recovery event.
    pub maximum_occurrences: u32,
    /// Optional wall-clock horizon — occurrences older than this are
    /// skipped even if the count budget allows them.
    pub maximum_age: Option<Duration>,
    /// Optional inter-occurrence pacing.
    pub pacing: Option<Duration>,
}

/// Missed-occurrence policy. See Chronos spec §12.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum MisfirePolicy {
    /// Skip missed occurrences.
    Skip,
    /// Fire once for the latest missed time.
    FireOnce,
    /// Fire for every missed occurrence, bounded.
    CatchUp(CatchUpPolicy),
    /// Fire once with `coalesced_count` reflecting the missed span.
    Coalesce,
}

/// Overflow policy for a [`QueuePolicy`] whose depth is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueueOverflowPolicy {
    /// Reject new occurrences.
    RejectNewest,
    /// Drop the oldest queued occurrence.
    DropOldest,
    /// Coalesce into one occurrence.
    Coalesce,
}

/// Queue policy for [`ConcurrencyPolicy::Queue`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuePolicy {
    /// Maximum queue depth.
    pub maximum_depth: u32,
    /// What happens when the queue is full.
    pub overflow: QueueOverflowPolicy,
}

/// Overlapping-execution policy. See Chronos spec §13.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum ConcurrencyPolicy {
    /// Every occurrence may execute independently.
    AllowOverlap,
    /// Refuse to start a new occurrence while a prior is running.
    ForbidOverlap,
    /// Cancel the running execution and start the new one.
    Replace,
    /// Queue occurrences with bounded depth + overflow policy.
    Queue(QueuePolicy),
}

/// Jitter policy for a retry backoff. See Chronos spec §14.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum JitterPolicy {
    /// No jitter.
    None,
    /// Full-jitter: pick uniformly from `[0, delay]`.
    Full,
    /// Equal-jitter: pick uniformly from `[delay/2, delay]`.
    Equal,
    /// Bounded-jitter: `delay ± bound`.
    Bounded(Duration),
}

/// Exponential backoff parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExponentialBackoff {
    /// First-attempt delay.
    pub initial_delay: Duration,
    /// Multiplier applied on each retry.
    pub multiplier: f64,
    /// Cap on delay growth.
    pub maximum_delay: Duration,
    /// Which jitter policy to apply.
    pub jitter: JitterPolicy,
}

/// Backoff policy for retries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum BackoffPolicy {
    /// No backoff — retry immediately.
    None,
    /// Fixed delay between retries.
    Fixed(Duration),
    /// Exponential backoff.
    Exponential(ExponentialBackoff),
}

/// Retry policy. Error classification uses structured error codes
/// (`domain:code`) rather than message substrings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetryPolicy {
    /// Maximum attempts per execution (including the first).
    pub maximum_attempts: u32,
    /// Backoff policy.
    pub backoff: BackoffPolicy,
    /// Error codes that should retry. `*` matches all.
    pub retryable_errors: Vec<String>,
    /// Error codes that should NOT retry. Takes precedence over the
    /// retryable list.
    pub non_retryable_errors: Vec<String>,
}

/// Delivery guarantee. See Chronos spec §16.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DeliveryPolicy {
    /// Chronos marks the occurrence dispatched *before* invocation.
    /// Loses work on worker failure post-dispatch.
    AtMostOnce,
    /// Chronos retries unconfirmed executions. Target must be
    /// idempotent or use `occurrence_id` for dedup.
    AtLeastOnce,
}

/// Timeout policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeoutPolicy {
    /// Maximum wait between dispatch and start-report.
    pub start_timeout: Option<Duration>,
    /// Maximum runtime for a single attempt.
    pub execution_timeout: Option<Duration>,
    /// Grace period after cancellation request before forcible stop.
    pub cancellation_grace_period: Duration,
}

/// Retention policy for execution history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicy {
    /// How long to keep succeeded executions.
    pub successful_executions: Duration,
    /// How long to keep failed executions.
    pub failed_executions: Duration,
    /// Optional cap on total retained executions per job.
    pub maximum_executions: Option<u64>,
}

/// All job-level policies bundled into one record. Mirrors the WIT
/// `job-policies` record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobPolicies {
    /// Grace period before an occurrence counts as misfired.
    pub misfire_grace_period: Duration,
    /// What to do with misfired occurrences.
    pub misfire: MisfirePolicy,
    /// What to do with overlapping executions.
    pub concurrency: ConcurrencyPolicy,
    /// Retry policy.
    pub retry: RetryPolicy,
    /// Timeout policy.
    pub timeout: TimeoutPolicy,
    /// Delivery guarantee.
    pub delivery: DeliveryPolicy,
    /// History retention policy.
    pub retention: RetentionPolicy,
}

// ---------------------------------------------------------------------
// Placement
// ---------------------------------------------------------------------

/// Locality preference for worker selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LocalityPolicy {
    /// Must run on the local node.
    LocalOnly,
    /// Prefer local but accept remote.
    PreferLocal,
    /// No preference.
    Any,
    /// Must run remotely.
    RemoteOnly,
}

/// Fallback when required placement constraints cannot be met.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlacementFallback {
    /// Wait for a compatible worker to appear.
    Wait,
    /// Fail the execution.
    Fail,
    /// Delegate to another WasmOS node that can satisfy the
    /// requirements (used by browsers, spec §24.3).
    Delegate,
}

/// Weighted preference label — higher `weight` means stronger
/// preference during placement scoring.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeightedLabel {
    /// Label key.
    pub key: String,
    /// Label value.
    pub value: String,
    /// Preference weight (may be negative to penalize).
    pub weight: i32,
}

/// Placement policy. Consumed by `chronos-placement` (Phase 3+) which
/// matches against `wasmos-machine::MachineGraph` worker inventories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlacementPolicy {
    /// Features the worker must have.
    pub required_features: Vec<String>,
    /// Features the worker should have if possible.
    pub preferred_features: Vec<String>,
    /// Labels the worker must match.
    pub required_labels: Vec<KeyValue>,
    /// Labels the worker should match if possible.
    pub preferred_labels: Vec<WeightedLabel>,
    /// Locality preference.
    pub locality: LocalityPolicy,
    /// Fallback when no worker satisfies required constraints.
    pub fallback: PlacementFallback,
}

impl Default for PlacementPolicy {
    /// "No preferences" placement policy — no required or preferred
    /// features/labels, `PreferLocal` locality, `Wait` fallback. Used
    /// by the per-invocation dispatch seam as the sentinel that
    /// callers may substitute a construction-time deployment default:
    /// see `crates/wasmos-chronos-zenoh-workers/src/lib.rs` for the
    /// wrapper's fallback behavior.
    fn default() -> Self {
        Self {
            required_features: Vec::new(),
            preferred_features: Vec::new(),
            required_labels: Vec::new(),
            preferred_labels: Vec::new(),
            locality: LocalityPolicy::PreferLocal,
            fallback: PlacementFallback::Wait,
        }
    }
}

// ---------------------------------------------------------------------
// Job
// ---------------------------------------------------------------------

/// A job specification as accepted by `create-job` / `update-job`.
/// Mirrors WIT `job-spec`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobSpec {
    /// Namespace — supports multi-tenant grouping.
    pub namespace: String,
    /// Job name, unique within the namespace.
    pub name: String,
    /// When the job fires.
    pub schedule: Schedule,
    /// What the job invokes.
    pub target: InvocationTarget,
    /// Delegated identity + grants + interface hash.
    pub identity: ExecutionIdentity,
    /// Behavioral policies.
    pub policies: JobPolicies,
    /// Placement policy.
    pub placement: PlacementPolicy,
    /// Free-form metadata. May carry an `idempotency-key` entry.
    pub metadata: Vec<KeyValue>,
    /// Whether the job is enabled at creation time.
    pub enabled: bool,
}

/// Lifecycle state of a [`Job`]. See Chronos spec §17.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum JobState {
    /// Planner generates occurrences.
    Enabled,
    /// No new occurrences generated.
    Paused,
    /// A resolvable dependency (capability, target, etc.) is
    /// unavailable.
    Blocked,
    /// A bounded schedule reached its final occurrence.
    Exhausted,
    /// One-time schedule completed.
    Completed,
    /// Permanent configuration or state error.
    Failed,
    /// Tombstoned.
    Deleted,
}

/// A durable job, including current state + revision cursor +
/// next-fire projection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Job {
    /// Job identifier.
    pub id: JobId,
    /// Namespace.
    pub namespace: String,
    /// Name.
    pub name: String,
    /// Current revision. Every material update bumps this.
    pub revision: u64,
    /// Current lifecycle state.
    pub state: JobState,
    /// Current schedule.
    pub schedule: Schedule,
    /// Current invocation target.
    pub target: InvocationTarget,
    /// Current execution identity.
    pub identity: ExecutionIdentity,
    /// Current policies.
    pub policies: JobPolicies,
    /// Current placement policy.
    pub placement: PlacementPolicy,
    /// Metadata.
    pub metadata: Vec<KeyValue>,
    /// Creation timestamp.
    pub created_at: Datetime,
    /// Principal that created the job.
    pub created_by: PrincipalRef,
    /// Last update timestamp.
    pub updated_at: Datetime,
    /// Principal that made the last update.
    pub updated_by: PrincipalRef,
    /// Projected next-fire instant, or `None` if the schedule is
    /// exhausted / the job is paused / the state is terminal.
    pub next_fire_at: Option<Datetime>,
}

/// A frozen definition of a job at a specific revision. Occurrences
/// reference the exact revision that generated them so a job modified
/// at 12:01 does not change the target or policies of an occurrence
/// scheduled at 12:00.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobRevision {
    /// Which job.
    pub job_id: JobId,
    /// Revision number.
    pub revision: u64,
    /// Schedule at this revision.
    pub schedule: Schedule,
    /// Target at this revision.
    pub target: InvocationTarget,
    /// Identity at this revision.
    pub identity: ExecutionIdentity,
    /// Policies at this revision.
    pub policies: JobPolicies,
    /// Placement at this revision.
    pub placement: PlacementPolicy,
    /// When this revision became effective.
    pub effective_at: Datetime,
}

/// Compact job summary for `list-jobs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JobSummary {
    /// Job identifier.
    pub id: JobId,
    /// Namespace.
    pub namespace: String,
    /// Name.
    pub name: String,
    /// Current revision.
    pub revision: u64,
    /// Current state.
    pub state: JobState,
    /// Projected next-fire instant.
    pub next_fire_at: Option<Datetime>,
    /// Creation timestamp.
    pub created_at: Datetime,
    /// Last update timestamp.
    pub updated_at: Datetime,
}

/// Full job details for `get-job` / `create-job` return values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JobDetail {
    /// Summary + primary metadata.
    pub summary: JobSummary,
    /// Full current spec.
    pub spec: JobSpec,
    /// If `state == Blocked`, the reason.
    pub blocked_reason: Option<String>,
}

// ---------------------------------------------------------------------
// Occurrence
// ---------------------------------------------------------------------

/// Lifecycle state of an [`Occurrence`]. See Chronos spec §18.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OccurrenceState {
    /// Materialized but scheduled time not reached.
    Pending,
    /// Scheduled time reached; awaiting a worker.
    Eligible,
    /// Claimed by a worker.
    Claimed,
    /// Worker confirmed start.
    Running,
    /// Awaiting retry backoff.
    RetryWait,
    /// Terminal: succeeded.
    Succeeded,
    /// Terminal: failed.
    Failed,
    /// Terminal: skipped (misfire policy).
    Skipped,
    /// Terminal: cancelled by request.
    Cancelled,
    /// Terminal: deadline exceeded.
    Expired,
    /// Terminal: capability revoked or placement impossible.
    Blocked,
}

/// A materialized occurrence — one logical scheduled firing of a job.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Occurrence {
    /// Deterministic occurrence identifier — see [`occurrence_id`].
    pub id: OccurrenceId,
    /// Which job.
    pub job_id: JobId,
    /// Which revision of the job scheduled this occurrence.
    pub job_revision: u64,
    /// The scheduled instant.
    pub scheduled_at: Datetime,
    /// The instant at which the occurrence becomes eligible for
    /// dispatch (equal to `scheduled_at` for immediate eligibility).
    pub eligible_at: Datetime,
    /// Optional hard deadline after which the occurrence is expired
    /// even if not yet dispatched.
    pub deadline_at: Option<Datetime>,
    /// Current state.
    pub state: OccurrenceState,
    /// Creation timestamp.
    pub created_at: Datetime,
    /// How many missed firings this occurrence represents (for the
    /// coalesce misfire policy).
    pub coalesced_count: u64,
}

/// Compact occurrence summary for `list-occurrences`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OccurrenceSummary {
    /// Deterministic occurrence identifier.
    pub id: OccurrenceId,
    /// Which job.
    pub job_id: JobId,
    /// Which revision of the job.
    pub job_revision: u64,
    /// Scheduled instant.
    pub scheduled_at: Datetime,
    /// Eligibility instant.
    pub eligible_at: Datetime,
    /// Current state.
    pub state: OccurrenceState,
    /// Coalesced firing count.
    pub coalesced_count: u64,
}

// ---------------------------------------------------------------------
// Execution + Attempt + Claim
// ---------------------------------------------------------------------

/// Structured execution result reported back to Chronos.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum ExecutionResult {
    /// Successful terminal result. Opaque bytes; encoding matches the
    /// target's declared response shape.
    Success(Vec<u8>),
    /// Failed terminal result with a structured error.
    Failure(ExecutionError),
}

/// Structured error emitted by an invocation attempt. `message` is
/// diagnostic; classification is by `domain` + `code` + `retryable`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecutionError {
    /// Error domain (e.g. `"chronos.dispatch"`, `"target"`).
    pub domain: String,
    /// Machine-readable error code.
    pub code: String,
    /// Diagnostic message. Not a machine classifier.
    pub message: String,
    /// Whether Chronos should retry per the retry policy.
    pub retryable: bool,
    /// Optional retry-after hint from the target.
    pub retry_after: Option<Duration>,
    /// Structured detail key/value pairs.
    pub details: Vec<KeyValue>,
}

/// Lifecycle state of an [`Execution`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecutionState {
    /// Created, awaiting claim.
    Pending,
    /// Claimed by a worker.
    Claimed,
    /// Worker confirmed start.
    Running,
    /// Terminal: succeeded.
    Succeeded,
    /// Terminal: failed.
    Failed,
    /// Terminal: cancelled.
    Cancelled,
    /// Terminal: expired.
    Expired,
}

/// A processing attempt for an [`Occurrence`]. Multiple executions
/// can share one occurrence (retries — each retry creates a new
/// Execution with `attempt_count` incremented).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Execution {
    /// Execution identifier.
    pub id: ExecutionId,
    /// Which occurrence.
    pub occurrence_id: OccurrenceId,
    /// Which job (denormalized for query convenience).
    pub job_id: JobId,
    /// Current state.
    pub state: ExecutionState,
    /// 1-based attempt number within the occurrence.
    pub attempt_count: u32,
    /// Worker currently handling this execution, if claimed. Always
    /// `None` in single-node S1 — worker assignment lands with
    /// Phase 3 Girder/Zenoh integration.
    pub assigned_worker: Option<WorkerId>,
    /// Current claim. Always `None` in single-node S1 — claims land
    /// with Phase 4 distributed coordination.
    pub claim_id: Option<ClaimId>,
    /// When execution started, if it has.
    pub started_at: Option<Datetime>,
    /// When execution completed, if it has.
    pub completed_at: Option<Datetime>,
    /// Instant this execution becomes ready for dispatch. Set by the
    /// dispatcher on retry creation (= now + backoff). `None` means
    /// "ready immediately" (typical for the first attempt of an
    /// occurrence).
    pub next_attempt_at: Option<Datetime>,
    /// Terminal result, if complete.
    pub result: Option<ExecutionResult>,
}

/// Outcome of a single [`Attempt`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AttemptOutcome {
    /// Attempt succeeded.
    Success,
    /// Attempt failed retryably.
    RetryableFailure,
    /// Attempt failed non-retryably.
    PermanentFailure,
    /// Attempt was cancelled.
    Cancelled,
    /// Attempt exceeded a deadline.
    Timeout,
}

/// One invocation attempt within an [`Execution`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attempt {
    /// Attempt identifier.
    pub id: AttemptId,
    /// Which execution.
    pub execution_id: ExecutionId,
    /// 1-based sequence number within the execution.
    pub attempt_number: u32,
    /// Worker that ran this attempt.
    pub worker_id: WorkerId,
    /// When the attempt started.
    pub started_at: Datetime,
    /// Last heartbeat observed from the worker.
    pub heartbeat_at: Datetime,
    /// When the attempt completed, if it has.
    pub completed_at: Option<Datetime>,
    /// Outcome, if terminal.
    pub outcome: Option<AttemptOutcome>,
    /// Error, if the outcome carried one.
    pub error: Option<ExecutionError>,
}

/// Durable ownership assertion for an [`Execution`]. `lease_epoch`
/// must monotonically increase; workers include it when reporting
/// completion so stale workers cannot complete after ownership moved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claim {
    /// Claim identifier.
    pub id: ClaimId,
    /// Which execution.
    pub execution_id: ExecutionId,
    /// Which worker owns it.
    pub worker_id: WorkerId,
    /// Monotonic lease epoch — fencing token.
    pub lease_epoch: LeaseEpoch,
    /// When the claim was acquired.
    pub acquired_at: Datetime,
    /// When the claim expires without renewal.
    pub expires_at: Datetime,
    /// Last renewal timestamp.
    pub last_renewed_at: Datetime,
}

// ---------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------

/// Structured Chronos error. The variant tag is the stable
/// machine-readable classifier; the inner `String` is diagnostic and
/// must not be parsed programmatically.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "kebab-case")]
pub enum SchedulerError {
    /// Schedule failed validation.
    #[error("invalid schedule: {0}")]
    InvalidSchedule(String),
    /// Invocation target failed validation.
    #[error("invalid target: {0}")]
    InvalidTarget(String),
    /// A policy record was malformed.
    #[error("invalid policy: {0}")]
    InvalidPolicy(String),
    /// The caller is not authorized.
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    /// The requested resource was not found.
    #[error("not found: {0}")]
    NotFound(String),
    /// Optimistic concurrency conflict — `expected-revision` did not
    /// match.
    #[error("conflict: {0}")]
    Conflict(String),
    /// A grant referenced by `execution-identity` has been revoked.
    #[error("capability revoked: {0}")]
    CapabilityRevoked(String),
    /// The requested delivery/durability guarantee cannot be
    /// satisfied by this Chronos deployment.
    #[error("unsupported guarantee: {0}")]
    UnsupportedGuarantee(String),
    /// The invocation target kind is not supported yet (S1: only
    /// `Service`; `Component`/`Actor` typed but not dispatchable).
    #[error("unsupported target: {0}")]
    UnsupportedTarget(String),
    /// No worker satisfies the placement policy.
    #[error("placement unavailable: {0}")]
    PlacementUnavailable(String),
    /// The target's WIT interface hash differs from the pinned hash
    /// on `execution-identity.interface_hash`.
    #[error("interface hash mismatch: {0}")]
    InterfaceHashMismatch(String),
    /// Store-level error (SQLite constraint violation, IO error).
    #[error("storage error: {0}")]
    StorageError(String),
    /// Internal error — a bug or unexpected condition.
    #[error("internal error: {0}")]
    InternalError(String),
}

impl fmt::Display for JobState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Self::Enabled => "enabled",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::Exhausted => "exhausted",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Deleted => "deleted",
        };
        f.write_str(s)
    }
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_job() -> Job {
        Job {
            id: Uuid::now_v7(),
            namespace: "production".to_string(),
            name: "nightly-reconciliation".to_string(),
            revision: 1,
            state: JobState::Enabled,
            schedule: Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_800_000_000),
            }),
            target: InvocationTarget::Service(ServiceTarget {
                service: "wasmos.components".to_string(),
                operation: "start".to_string(),
                request: vec![1, 2, 3],
                argument_encoding: ArgumentEncoding::Json,
            }),
            identity: ExecutionIdentity {
                principal: PrincipalRef {
                    kind: PrincipalKind::Service,
                    id: "wasmos-chronos".to_string(),
                },
                grants: vec!["11111111-1111-7111-8111-111111111111".to_string()],
                interface_hash: Some("sha256:abc".to_string()),
            },
            policies: JobPolicies {
                misfire_grace_period: Duration::from_secs(60),
                misfire: MisfirePolicy::FireOnce,
                concurrency: ConcurrencyPolicy::ForbidOverlap,
                retry: RetryPolicy {
                    maximum_attempts: 3,
                    backoff: BackoffPolicy::Exponential(ExponentialBackoff {
                        initial_delay: Duration::from_secs(1),
                        multiplier: 2.0,
                        maximum_delay: Duration::from_secs(300),
                        jitter: JitterPolicy::Full,
                    }),
                    retryable_errors: vec!["*".to_string()],
                    non_retryable_errors: vec![],
                },
                timeout: TimeoutPolicy {
                    start_timeout: Some(Duration::from_secs(30)),
                    execution_timeout: Some(Duration::from_secs(600)),
                    cancellation_grace_period: Duration::from_secs(30),
                },
                delivery: DeliveryPolicy::AtLeastOnce,
                retention: RetentionPolicy {
                    successful_executions: Duration::from_secs(7 * 24 * 3600),
                    failed_executions: Duration::from_secs(30 * 24 * 3600),
                    maximum_executions: None,
                },
            },
            placement: PlacementPolicy {
                required_features: vec![],
                preferred_features: vec![],
                required_labels: vec![],
                preferred_labels: vec![],
                locality: LocalityPolicy::PreferLocal,
                fallback: PlacementFallback::Wait,
            },
            metadata: vec![],
            created_at: Datetime::from_unix_secs(1_700_000_000),
            created_by: PrincipalRef {
                kind: PrincipalKind::User,
                id: "operator".to_string(),
            },
            updated_at: Datetime::from_unix_secs(1_700_000_000),
            updated_by: PrincipalRef {
                kind: PrincipalKind::User,
                id: "operator".to_string(),
            },
            next_fire_at: Some(Datetime::from_unix_secs(1_800_000_000)),
        }
    }

    #[test]
    fn duration_roundtrips_through_std() {
        let d = Duration {
            seconds: 42,
            nanoseconds: 500_000_000,
        };
        let std_d = d.to_std();
        assert_eq!(Duration::from_std(std_d), d);
    }

    #[test]
    fn cron_schedule_deserializes_without_dst_policy_field() {
        // Backward compat: serialized `CronSchedule`s that predate the
        // `dst_policy` field must still deserialize, filling in the
        // defaults (Skip + First) that match the historical behavior.
        let json = r#"{
            "expression": "0 0 * * *",
            "dialect": "standard-five-field",
            "timezone": "America/New_York"
        }"#;
        let s: CronSchedule = serde_json::from_str(json).unwrap();
        assert_eq!(s.dst_policy, DstPolicy::default());
        assert_eq!(s.dst_policy.nonexistent_time, NonexistentTimePolicy::Skip);
        assert_eq!(s.dst_policy.repeated_time, RepeatedTimePolicy::First);
    }

    #[test]
    fn dst_policy_variants_roundtrip_through_serde_json() {
        let cases = [
            DstPolicy {
                nonexistent_time: NonexistentTimePolicy::Skip,
                repeated_time: RepeatedTimePolicy::First,
            },
            DstPolicy {
                nonexistent_time: NonexistentTimePolicy::Shift,
                repeated_time: RepeatedTimePolicy::Second,
            },
            DstPolicy {
                nonexistent_time: NonexistentTimePolicy::Shift,
                repeated_time: RepeatedTimePolicy::Both,
            },
        ];
        for policy in cases {
            let json = serde_json::to_string(&policy).unwrap();
            let back: DstPolicy = serde_json::from_str(&json).unwrap();
            assert_eq!(policy, back);
        }
    }

    #[test]
    fn schedule_variants_roundtrip_through_serde_json() {
        let cases = [
            Schedule::Once(OnceSchedule {
                at: Datetime::from_unix_secs(1_800_000_000),
            }),
            Schedule::Interval(IntervalSchedule {
                every: Duration::from_secs(60),
                mode: IntervalMode::FixedRate,
                anchor: None,
            }),
            Schedule::Cron(CronSchedule {
                expression: "0 0 * * *".to_string(),
                dialect: CronDialect::StandardFiveField,
                timezone: "America/New_York".to_string(),
                dst_policy: DstPolicy::default(),
            }),
        ];
        for sched in cases {
            let json = serde_json::to_string(&sched).unwrap();
            let back: Schedule = serde_json::from_str(&json).unwrap();
            assert_eq!(sched, back);
        }
    }

    #[test]
    fn job_full_roundtrips_through_serde_json() {
        let job = sample_job();
        let json = serde_json::to_string(&job).unwrap();
        let back: Job = serde_json::from_str(&json).unwrap();
        assert_eq!(job, back);
    }

    #[test]
    fn scheduler_error_variants_roundtrip() {
        let cases = [
            SchedulerError::InvalidSchedule("bad expr".to_string()),
            SchedulerError::UnsupportedTarget("Component targets pending".to_string()),
            SchedulerError::Conflict("revision mismatch".to_string()),
            SchedulerError::CapabilityRevoked("grant xyz revoked".to_string()),
        ];
        for err in cases {
            let json = serde_json::to_string(&err).unwrap();
            let back: SchedulerError = serde_json::from_str(&json).unwrap();
            assert_eq!(err, back);
        }
    }

    #[test]
    fn occurrence_id_is_deterministic() {
        let job = Uuid::from_bytes([7u8; 16]);
        let ts = Datetime::from_unix_secs(1_800_000_000);
        let a = occurrence_id(job, 1, ts);
        let b = occurrence_id(job, 1, ts);
        assert_eq!(a, b);
        // Different inputs → different outputs.
        assert_ne!(a, occurrence_id(job, 2, ts));
        assert_ne!(
            a,
            occurrence_id(job, 1, Datetime::from_unix_secs(1_800_000_001))
        );
    }

    #[test]
    fn job_state_display_matches_serde() {
        for state in [
            JobState::Enabled,
            JobState::Paused,
            JobState::Blocked,
            JobState::Exhausted,
            JobState::Completed,
            JobState::Failed,
            JobState::Deleted,
        ] {
            // Display should match serde's kebab-case rendering.
            let json = serde_json::to_string(&state).unwrap();
            let stripped = json.trim_matches('"');
            assert_eq!(state.to_string(), stripped);
        }
    }
}
