//! Workload-side trait implemented by the `#[continuity_workload]` macro.
//!
//! A [`Snapshotable`] type is a workload's portable, logical state — the
//! data that can be encoded into a
//! [`LogicalState`], sealed into an envelope, moved
//! across a boundary, and decoded on the destination. The trait is the
//! contract the substrate coordinator (`Substrate::checkpoint`
//! in `wasm-continuity-driver`) leans on so callers do not have to
//! hand-build a `FreezeRequest` for every checkpoint.
//!
//! Implementations are almost always generated — hand-rolling this trait
//! is fine but rarely worth it. The
//! [`wasm-continuity-macros`](https://crates.io/crates/wasm-continuity-macros)
//! `#[continuity_workload(encoding = postcard, effects = none)]` attribute
//! emits an implementation that agrees with the workload's own
//! `snapshot_state` / `hydrate` inherent methods so the two shapes never
//! drift.
//!
//! `hydrate` is fallible because a genuine decode failure is a first-class
//! signal — an envelope written by a component with a different encoding
//! scheme is a valid restoration outcome (the destination rejects it),
//! not a programmer error.

use crate::{ComponentIdentity, EffectState, LogicalEncoding, LogicalState};

/// A workload whose logical state is portable across a continuity
/// boundary.
///
/// Every [`Snapshotable`] agrees on four things:
///
/// * a stable [`ComponentIdentity`] — what code shape this workload is,
///   so the destination can decide whether it can host it;
/// * a [`LogicalEncoding`] tag — how the bytes in
///   [`LogicalState::bytes`](crate::LogicalState::bytes) are encoded, so
///   a stranger scheme can be rejected up front;
/// * how to encode `self` into a [`LogicalState`]
///   ([`snapshot_state`](Self::snapshot_state)) and pair it with an
///   in-flight effect list
///   ([`snapshot_for_freeze`](Self::snapshot_for_freeze));
/// * how to decode a [`LogicalState`] back into `Self`
///   ([`hydrate`](Self::hydrate)).
///
/// The trait is deliberately synchronous — a freeze must not block on
/// async work — and takes `&self` for the snapshot side because a
/// checkpoint must never mutate the workload.
///
/// # Example
///
/// A hand-written impl on a plain struct. The `#[continuity_workload]`
/// macro emits the same shape from a struct definition; hand-rolling
/// is fine when the macro's assumptions don't fit.
///
/// ```
/// use wasm_continuity::{
///     ComponentDigest, ComponentIdentity, LogicalEncoding, LogicalState,
///     Snapshotable, WorkloadDecodeError,
/// };
///
/// #[derive(Debug, PartialEq)]
/// struct Counter { value: u64 }
///
/// impl Snapshotable for Counter {
///     fn workload_identity() -> ComponentIdentity {
///         ComponentIdentity {
///             name: "counter".into(),
///             version: "0.1.0".into(),
///             digest: ComponentDigest::blake3_of(b"counter-bytes"),
///         }
///     }
///     fn encoding() -> LogicalEncoding { LogicalEncoding::Json }
///     fn snapshot_state(&self) -> LogicalState {
///         LogicalState::new(
///             Self::encoding(),
///             format!("{{\"value\":{}}}", self.value).into_bytes(),
///         )
///     }
///     fn hydrate(state: &LogicalState) -> Result<Self, WorkloadDecodeError> {
///         if state.encoding != Self::encoding() {
///             return Err(WorkloadDecodeError::EncodingMismatch {
///                 expected: Self::encoding(),
///                 actual: state.encoding.clone(),
///             });
///         }
///         let text = std::str::from_utf8(&state.bytes)
///             .map_err(|e| WorkloadDecodeError::Decode(e.to_string()))?;
///         let value: u64 = text
///             .trim_start_matches("{\"value\":")
///             .trim_end_matches('}')
///             .parse()
///             .map_err(|e: std::num::ParseIntError| WorkloadDecodeError::Decode(e.to_string()))?;
///         Ok(Counter { value })
///     }
/// }
///
/// let counter = Counter { value: 42 };
/// let state = counter.snapshot_state();
/// let restored = Counter::hydrate(&state).unwrap();
/// assert_eq!(restored, counter);
/// ```
pub trait Snapshotable: Sized {
    /// Stable component identity for this workload — same value on the
    /// source and the destination so both sides seal / expect the same
    /// [`ComponentIdentity`].
    #[must_use]
    fn workload_identity() -> ComponentIdentity;

    /// The encoding scheme used by [`snapshot_state`](Self::snapshot_state)
    /// and expected by [`hydrate`](Self::hydrate). Advisory: the substrate
    /// never inspects the bytes, but a destination is entitled to refuse
    /// an envelope whose encoding it does not implement.
    #[must_use]
    fn encoding() -> LogicalEncoding;

    /// The schema version this workload snapshots to today.
    ///
    /// Bumped by the workload author whenever the on-wire shape of the
    /// state changes. `snapshot_state` must stamp this value onto the
    /// [`LogicalState::version`] field; `hydrate` uses it to distinguish
    /// "decode directly" (source version matches) from "run a migration
    /// chain" (source version is older). Defaults to
    /// [`LogicalState::DEFAULT_VERSION`] for workloads that have never
    /// evolved their state shape.
    #[must_use]
    fn current_version() -> u32 {
        LogicalState::DEFAULT_VERSION
    }

    /// Encode `self` into a [`LogicalState`] tagged with
    /// [`Self::encoding`] and [`Self::current_version`].
    #[must_use]
    fn snapshot_state(&self) -> LogicalState;

    /// The pair a `FreezeRequest` (from `wasm-continuity-driver`)
    /// needs: this workload's logical bytes plus its in-flight
    /// [`EffectState`] list. For workloads declared with `effects = none`
    /// the list is always empty and the default implementation is exactly
    /// that.
    #[must_use]
    fn snapshot_for_freeze(&self) -> (LogicalState, Vec<EffectState>) {
        (self.snapshot_state(), Vec::new())
    }

    /// Decode a [`LogicalState`] back into `Self`.
    ///
    /// A version-aware implementation inspects [`LogicalState::version`]
    /// and either decodes directly (version == [`Self::current_version`])
    /// or runs a registered migration chain to bring an older version's
    /// bytes up to the current shape before decoding. The default
    /// implementation accepts only the current version and returns
    /// [`WorkloadDecodeError::UnsupportedVersion`] for anything else —
    /// workloads that have never evolved past v1 can rely on it, and
    /// versioned workloads override it (the `#[continuity_workload]`
    /// macro emits an appropriate override when `version = N` /
    /// `migrate_from(...)` are set).
    ///
    /// Rejects a mismatched encoding with
    /// [`WorkloadDecodeError::EncodingMismatch`] before attempting to
    /// deserialize — a workload written with `encoding = postcard` should
    /// never be handed JSON bytes and try to make sense of them.
    ///
    /// # Errors
    ///
    /// Returns [`WorkloadDecodeError`] when the envelope's encoding does
    /// not match [`Self::encoding`], when the envelope's version is not
    /// one this workload can handle, or when the underlying deserializer
    /// refuses the bytes.
    fn hydrate(state: &LogicalState) -> Result<Self, WorkloadDecodeError>;
}

/// Reasons decoding a [`LogicalState`] back into a workload can fail.
///
/// Both variants are legitimate first-class restoration outcomes — an
/// envelope written by a stranger scheme is not a bug, and a corrupted
/// blob is a routine defensive check. Every [`Snapshotable::hydrate`]
/// implementation is entitled to surface either.
#[derive(Debug, thiserror::Error)]
pub enum WorkloadDecodeError {
    /// The envelope's encoding tag is not the one this workload
    /// implements.
    #[error(
        "workload decode: encoding mismatch: expected {expected:?}, got {actual:?}"
    )]
    EncodingMismatch {
        /// Encoding the workload was compiled to decode; matches
        /// [`Snapshotable::encoding`].
        expected: LogicalEncoding,
        /// Encoding actually carried by the incoming envelope.
        actual: LogicalEncoding,
    },
    /// The bytes were rejected by the workload's own deserializer.
    /// The wrapped string is the deserializer's own message — the
    /// concrete error type is not surfaced to avoid a hard dependency
    /// on any particular codec.
    #[error("workload decode: deserialization failed: {0}")]
    Decode(String),
    /// The envelope's [`LogicalState::version`] is one this workload
    /// does not know how to handle. Fires either when a v1-only workload
    /// receives a v2 envelope (rolling upgrade in reverse — no
    /// down-migration path) or when a versioned workload is missing a
    /// `migrate_from` entry for the source version.
    #[error("workload decode: unsupported schema version {0}")]
    UnsupportedVersion(u32),
}
