//! Stream-mode edge primitives — §6 [`EdgeMode`] enum + §23
//! `Sample<T>` carrier.
//!
//! `Value`-mode edges carry one payload per assignment
//! (request/response semantics).  `Stream`-mode edges carry a
//! sequence of [`Sample<T>`] envelopes each stamped with a
//! monotonically-increasing sequence number and an optional
//! wall-clock timestamp — enough for §24 synchronization
//! policies (`latest` / `zip` / `timestamp`) to bootstrap
//! without the full MediaPipe timestamp machinery.  `Resource`-
//! mode edges carry a component-model resource handle whose
//! lifetime is the graph's — used for stateful nodes (§21).
//!
//! Deliberately minimal.  Future variants
//! (`Broadcast`/`LatestValue`/`BoundedQueue`/`LossyStream`/
//! `Window`/`Batch`) land only when execution requirements
//! actually motivate them (§6's explicit constraint).

use core::fmt;

/// How data flows across an edge (§6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum EdgeMode {
    /// One payload per assignment — the request/response case.
    /// This is the default; a graph edge with no explicit mode
    /// projects to this variant.
    Value,
    /// A stream of samples, each carrying a sequence number and
    /// an optional timestamp.  Multi-input nodes on stream edges
    /// consult a §24 synchronization policy to align inputs.
    Stream,
    /// A component-model resource handle whose lifetime is the
    /// graph's.  Used by §21 stateful nodes to share state
    /// across executions without re-instantiating.
    Resource,
}

impl Default for EdgeMode {
    fn default() -> Self {
        EdgeMode::Value
    }
}

impl fmt::Display for EdgeMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EdgeMode::Value => "value",
            EdgeMode::Stream => "stream",
            EdgeMode::Resource => "resource",
        })
    }
}

/// Optional wall-clock timestamp attached to a [`Sample`].
///
/// Represented as monotonic-domain nanoseconds so the runtime
/// can compare two timestamps arithmetically without a clock-
/// aware library.  `0` is a legitimate value (a stream starting
/// at t=0), so absence is expressed via `Option<Timestamp>` on
/// the surrounding [`Sample`], not by a sentinel.
///
/// Wall-clock vs monotonic-clock distinction is intentionally
/// carrier-defined — a producer that emits monotonic
/// nanoseconds looks identical to one emitting wall-clock
/// nanoseconds at this level.  §24 timestamp-matching
/// synchronization is defined only over a common reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Timestamp {
    /// Nanoseconds in whatever reference frame the producer uses.
    pub nanos: u64,
}

impl Timestamp {
    /// Construct from nanoseconds.
    pub const fn from_nanos(nanos: u64) -> Self {
        Self { nanos }
    }

    /// Construct from milliseconds.  Convenience for producers
    /// that carry millisecond-precision timestamps.
    pub const fn from_millis(millis: u64) -> Self {
        Self { nanos: millis.saturating_mul(1_000_000) }
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ns", self.nanos)
    }
}

/// One envelope on a stream-mode edge (§23 `sample<T>`).
///
/// Every sample carries a strictly-monotonic sequence number
/// (the runtime MUST preserve ordering unless the pipeline
/// explicitly permits reordering) and an optional timestamp
/// (a pipeline that doesn't need clock semantics leaves it
/// `None`).
///
/// Generic over the payload type so the same envelope shape
/// wraps every stream: `Sample<Image>`, `Sample<LandmarkList>`,
/// `Sample<DetectionList>`, and so on.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Sample<T> {
    /// Strictly monotonic sequence number.  A downstream node
    /// checking that sequence numbers arrive in ascending order
    /// is legal — the runtime guarantees this unless the
    /// pipeline explicitly opted in to reordering.
    pub sequence: u64,
    /// Optional wall-clock or monotonic-clock timestamp.
    /// `None` = "this stream doesn't carry clock semantics."
    pub timestamp: Option<Timestamp>,
    /// The payload — arbitrary type parametric to the edge's
    /// declared TypeTag.
    pub value: T,
}

impl<T> Sample<T> {
    /// Construct a sample with no timestamp.
    pub const fn new(sequence: u64, value: T) -> Self {
        Self { sequence, timestamp: None, value }
    }

    /// Construct a sample with a timestamp.
    pub const fn timestamped(sequence: u64, timestamp: Timestamp, value: T) -> Self {
        Self {
            sequence,
            timestamp: Some(timestamp),
            value,
        }
    }

    /// Transform the payload while preserving sequence +
    /// timestamp — the standard "map the T" operation.
    pub fn map<U, F: FnOnce(T) -> U>(self, f: F) -> Sample<U> {
        Sample {
            sequence: self.sequence,
            timestamp: self.timestamp,
            value: f(self.value),
        }
    }
}

/// Multi-input synchronization policy on a stream node (§24).
///
/// A node whose input arity is exactly 1 doesn't need one — the
/// arriving sample simply triggers execution.  A node with 2+
/// stream inputs consults its declared [`SyncPolicy`] to decide
/// when the *set* of arriving samples is complete enough to run.
///
/// Deliberately minimal — three policies matching the spec's
/// initial list.  Additional MediaPipe-family policies land
/// only when execution requirements actually motivate them
/// (§24's explicit constraint).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum SyncPolicy {
    /// Execute when the *triggering* input arrives, using the
    /// most-recent sample cached on every other input.  A slow
    /// side-channel input holds an execution back only until
    /// its first sample; thereafter the trigger drives the
    /// cadence.  Useful for camera + config-side-packet
    /// pipelines where the camera drives the rate.
    Latest,
    /// Execute when EVERY input has produced its next sample.
    /// Draws exactly one sample from each input queue and
    /// zips them into one execution.  Slowest input dictates
    /// the rate.  Useful for lock-step multi-source fusion
    /// (e.g. stereo camera pairs, RGB+depth streams).
    Zip,
    /// Execute when every input has a sample whose timestamp
    /// matches (all equal within an optional epsilon set at
    /// runtime).  Draws the matched set from each queue.
    /// Useful when producers may race but samples carry a
    /// shared clock reference.  Requires every input's
    /// samples to carry a [`Timestamp`]; a missing one is a
    /// resolver error (§32 diagnostic).
    Timestamp,
}

impl Default for SyncPolicy {
    /// [`SyncPolicy::Latest`] is the pragmatic default — every
    /// node that doesn't opt in gets the "drive by trigger
    /// input, use latest of everything else" policy that
    /// matches MediaPipe's default `SyncSetInputStreamHandler`.
    fn default() -> Self {
        SyncPolicy::Latest
    }
}

impl fmt::Display for SyncPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SyncPolicy::Latest => "latest",
            SyncPolicy::Zip => "zip",
            SyncPolicy::Timestamp => "timestamp",
        })
    }
}

impl SyncPolicy {
    /// Does this policy require every input's samples to carry
    /// a [`Timestamp`]?  Callers use this to enforce the
    /// [`SyncPolicy::Timestamp`]-plus-untimestamped-stream
    /// invariant at validation time.
    pub fn requires_timestamp(&self) -> bool {
        matches!(self, SyncPolicy::Timestamp)
    }
}

/// Queue-behavior policy on a stream-mode edge (§25).
///
/// Every streaming edge MUST have explicit queue behavior —
/// there is no implicit "unbounded" fallback that would let a
/// slow consumer accumulate a producer's samples without limit.
/// The policy chosen determines what the runtime does when the
/// per-edge queue is full at enqueue time.
///
/// Not applicable to [`EdgeMode::Value`] edges (those are
/// request/response with no queue) — a value-mode edge carrying
/// a queue policy is a resolver warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum QueuePolicy {
    /// Producer stalls until the queue has room.  Preserves
    /// every sample; slow consumers directly rate-limit fast
    /// producers.  The safe default.
    Backpressure,
    /// Full queue drops its oldest entry to make room for the
    /// new arrival.  Preserves ordering-of-recency at the cost
    /// of losing history.
    DropOldest,
    /// Full queue drops the new arrival.  Preserves history at
    /// the cost of losing the freshest data.  Useful when a
    /// consumer must see the START of a stream (e.g. session
    /// setup) but can tolerate gaps thereafter.
    DropNewest,
    /// The queue depth is always 1 — every new arrival
    /// overwrites the current holder.  Real-time video pipelines
    /// use this to avoid the "process obsolete frames while
    /// backlog grows" pathology.
    LatestOnly,
    /// Queue is bounded, but the runtime decides on-the-fly
    /// which strategy to apply when full (typically deferred to
    /// scheduler policy).  A permissive default useful when the
    /// pipeline author doesn't yet know the right choice.
    Bounded,
}

impl Default for QueuePolicy {
    /// [`QueuePolicy::Backpressure`] — the spec-named default
    /// (§25 explicit).  Every streaming edge that doesn't opt
    /// in gets it.
    fn default() -> Self {
        QueuePolicy::Backpressure
    }
}

impl fmt::Display for QueuePolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            QueuePolicy::Backpressure => "backpressure",
            QueuePolicy::DropOldest => "drop-oldest",
            QueuePolicy::DropNewest => "drop-newest",
            QueuePolicy::LatestOnly => "latest-only",
            QueuePolicy::Bounded => "bounded",
        })
    }
}

impl QueuePolicy {
    /// Does this policy drop samples when the queue is full?
    /// The runtime uses this to distinguish "lossless"
    /// (Backpressure) from "lossy" (DropOldest / DropNewest /
    /// LatestOnly) policies for §32 diagnostics — a downstream
    /// stage that assumes lossless input feeding on a lossy
    /// edge is a resolver warning.
    pub fn is_lossy(&self) -> bool {
        !matches!(self, QueuePolicy::Backpressure)
    }
}

/// Combined edge queue configuration — [`QueuePolicy`] + queue
/// depth.
///
/// The spec's default (§25) is `capacity: 1, overflow:
/// backpressure`.  A [`QueueConfig`] with `capacity: 1` and
/// `QueuePolicy::LatestOnly` degenerates to a single-slot
/// slot-that-overwrites; with `Backpressure` it degenerates to
/// a per-sample synchronous handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct QueueConfig {
    /// Maximum number of samples in flight on this edge.  The
    /// spec's default is 1.  A capacity of 0 is illegal and
    /// callers should reject it at validation time — a "capacity
    /// 0" queue can't hold a sample long enough to deliver it.
    pub capacity: u32,
    /// How the runtime handles a full-queue enqueue.
    pub policy: QueuePolicy,
}

impl Default for QueueConfig {
    /// Spec-named default: `capacity: 1, policy: backpressure`.
    fn default() -> Self {
        Self {
            capacity: 1,
            policy: QueuePolicy::Backpressure,
        }
    }
}

impl QueueConfig {
    /// Well-formedness check: capacity must be at least 1.
    /// Callers should surface a §32 diagnostic on failure.
    pub fn is_valid(&self) -> bool {
        self.capacity >= 1
    }
}

/// Pipeline-level execution model (§22).
///
/// The mode set at the pipeline level — distinct from an
/// individual edge's [`EdgeMode`] — governs the whole graph's
/// invocation shape.  A pipeline can be:
///
/// - [`ExecutionMode::RequestResponse`] — one input, run to
///   completion, one output.  The classic
///   `classify(image) -> classification-list` shape.
/// - [`ExecutionMode::Stream`] — samples flow through
///   continuously; each frame produces a corresponding output
///   sample (or nothing, in a filter node's case).  Live
///   camera / audio inputs consume this mode.
/// - [`ExecutionMode::Session`] — the pipeline maintains
///   long-lived stateful sessions across many invocations
///   (`session.open` → `session.process(...)` * N → `session.close`).
///   Speech-recognition + interactive tracking use this.
///
/// The mode constrains which [`NodeLifecycle`] shapes are legal
/// in the graph:
///
/// - RequestResponse — accepts Function + ResourceInstance
///   (stateless is safe; a per-invocation resource is safe as
///   long as the constructor + destroy runs each call).  MUST
///   NOT contain StreamProcessor nodes (there's no stream to
///   drive them).
/// - Stream — accepts every lifecycle.
/// - Session — accepts every lifecycle, and REQUIRES at least
///   one stateful node (session semantics without state is
///   just RequestResponse).
///
/// [`NodeLifecycle`]: crate::stateful::NodeLifecycle
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "kebab-case"))]
#[non_exhaustive]
pub enum ExecutionMode {
    /// One-shot invocation.  Default.
    RequestResponse,
    /// Continuous stream of samples.
    Stream,
    /// Long-lived session with open / process / close
    /// semantics.
    Session,
}

impl Default for ExecutionMode {
    fn default() -> Self {
        ExecutionMode::RequestResponse
    }
}

impl fmt::Display for ExecutionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ExecutionMode::RequestResponse => "request-response",
            ExecutionMode::Stream => "stream",
            ExecutionMode::Session => "session",
        })
    }
}

impl ExecutionMode {
    /// Is a [`NodeLifecycle::StreamProcessor`] legal under this
    /// execution mode?
    ///
    /// [`NodeLifecycle::StreamProcessor`]: crate::stateful::NodeLifecycle::StreamProcessor
    pub fn allows_stream_processor(&self) -> bool {
        !matches!(self, ExecutionMode::RequestResponse)
    }

    /// Does this mode REQUIRE at least one stateful node in the
    /// graph?  Only [`ExecutionMode::Session`] does.
    pub fn requires_stateful(&self) -> bool {
        matches!(self, ExecutionMode::Session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_mode_default_is_value() {
        assert_eq!(EdgeMode::default(), EdgeMode::Value);
    }

    #[test]
    fn edge_mode_display_matches_kebab() {
        assert_eq!(format!("{}", EdgeMode::Value), "value");
        assert_eq!(format!("{}", EdgeMode::Stream), "stream");
        assert_eq!(format!("{}", EdgeMode::Resource), "resource");
    }

    #[test]
    fn timestamp_millis_converts_to_nanos() {
        let t = Timestamp::from_millis(5);
        assert_eq!(t.nanos, 5_000_000);
    }

    #[test]
    fn timestamps_are_ordered_by_nanos() {
        let a = Timestamp::from_nanos(1000);
        let b = Timestamp::from_nanos(2000);
        assert!(a < b);
    }

    #[test]
    fn sample_new_leaves_timestamp_none() {
        let s: Sample<u32> = Sample::new(42, 7);
        assert_eq!(s.sequence, 42);
        assert!(s.timestamp.is_none());
        assert_eq!(s.value, 7);
    }

    #[test]
    fn sample_timestamped_keeps_all_three_fields() {
        let s = Sample::timestamped(1, Timestamp::from_millis(500), "payload");
        assert_eq!(s.sequence, 1);
        assert_eq!(s.timestamp, Some(Timestamp::from_millis(500)));
        assert_eq!(s.value, "payload");
    }

    #[test]
    fn sample_map_preserves_sequence_and_timestamp() {
        let s = Sample::timestamped(9, Timestamp::from_nanos(42), 5u32);
        let mapped = s.map(|v| v.to_string());
        assert_eq!(mapped.sequence, 9);
        assert_eq!(mapped.timestamp, Some(Timestamp::from_nanos(42)));
        assert_eq!(mapped.value, "5");
    }

    #[test]
    fn sync_policy_default_is_latest() {
        assert_eq!(SyncPolicy::default(), SyncPolicy::Latest);
    }

    #[test]
    fn sync_policy_display_matches_kebab() {
        assert_eq!(format!("{}", SyncPolicy::Latest), "latest");
        assert_eq!(format!("{}", SyncPolicy::Zip), "zip");
        assert_eq!(format!("{}", SyncPolicy::Timestamp), "timestamp");
    }

    #[test]
    fn only_timestamp_policy_requires_timestamps() {
        assert!(!SyncPolicy::Latest.requires_timestamp());
        assert!(!SyncPolicy::Zip.requires_timestamp());
        assert!(SyncPolicy::Timestamp.requires_timestamp());
    }

    #[test]
    fn queue_policy_default_is_backpressure() {
        assert_eq!(QueuePolicy::default(), QueuePolicy::Backpressure);
    }

    #[test]
    fn queue_policy_display_matches_kebab() {
        assert_eq!(format!("{}", QueuePolicy::Backpressure), "backpressure");
        assert_eq!(format!("{}", QueuePolicy::DropOldest), "drop-oldest");
        assert_eq!(format!("{}", QueuePolicy::DropNewest), "drop-newest");
        assert_eq!(format!("{}", QueuePolicy::LatestOnly), "latest-only");
        assert_eq!(format!("{}", QueuePolicy::Bounded), "bounded");
    }

    #[test]
    fn only_backpressure_is_lossless() {
        assert!(!QueuePolicy::Backpressure.is_lossy());
        assert!(QueuePolicy::DropOldest.is_lossy());
        assert!(QueuePolicy::DropNewest.is_lossy());
        assert!(QueuePolicy::LatestOnly.is_lossy());
        assert!(QueuePolicy::Bounded.is_lossy());
    }

    #[test]
    fn queue_config_default_matches_spec() {
        let c = QueueConfig::default();
        assert_eq!(c.capacity, 1);
        assert_eq!(c.policy, QueuePolicy::Backpressure);
        assert!(c.is_valid());
    }

    #[test]
    fn zero_capacity_queue_is_invalid() {
        let c = QueueConfig { capacity: 0, policy: QueuePolicy::Backpressure };
        assert!(!c.is_valid());
    }

    #[test]
    fn execution_mode_default_is_request_response() {
        assert_eq!(ExecutionMode::default(), ExecutionMode::RequestResponse);
    }

    #[test]
    fn execution_mode_display_matches_kebab() {
        assert_eq!(format!("{}", ExecutionMode::RequestResponse), "request-response");
        assert_eq!(format!("{}", ExecutionMode::Stream), "stream");
        assert_eq!(format!("{}", ExecutionMode::Session), "session");
    }

    #[test]
    fn request_response_rejects_stream_processor() {
        assert!(!ExecutionMode::RequestResponse.allows_stream_processor());
        assert!(ExecutionMode::Stream.allows_stream_processor());
        assert!(ExecutionMode::Session.allows_stream_processor());
    }

    #[test]
    fn only_session_requires_stateful() {
        assert!(!ExecutionMode::RequestResponse.requires_stateful());
        assert!(!ExecutionMode::Stream.requires_stateful());
        assert!(ExecutionMode::Session.requires_stateful());
    }
}
