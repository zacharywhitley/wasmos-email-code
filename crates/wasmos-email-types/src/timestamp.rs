//! Wall-clock instant.
//!
//! Mirrors the `types.timestamp` WIT record (`seconds: s64,
//! nanoseconds: u32`) so the pure-Rust domain layer and the WIT
//! surface interchange cheaply.
//!
//! Internal arithmetic stays inside `std::time::SystemTime` where
//! available; crossing a WIT boundary requires the split-seconds
//! shape per `wasi:clocks` + `wasmos:chronos` house convention.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Wall-clock instant, split into whole seconds + sub-second
/// nanoseconds since the Unix epoch. Pre-epoch instants are expressed
/// with a negative `seconds` field and an unchanged `nanoseconds`
/// field (matching the `wasi:clocks/wall-clock.datetime` shape).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Timestamp {
    /// Seconds since 1970-01-01T00:00:00Z.
    pub seconds: i64,
    /// Non-negative nanosecond offset `[0, 1_000_000_000)`.
    pub nanoseconds: u32,
}

impl Timestamp {
    /// The Unix epoch.
    pub const EPOCH: Timestamp = Timestamp {
        seconds: 0,
        nanoseconds: 0,
    };

    /// Construct from the current system clock. Returns `EPOCH` if
    /// the system clock reports a time before the epoch (unusual on
    /// production hosts; a few embedded deployments default-boot in
    /// 1970 before NTP syncs).
    pub fn now() -> Self {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(Timestamp::from_duration_since_epoch)
            .unwrap_or(Self::EPOCH)
    }

    /// Convert a non-negative `Duration` since the epoch.
    pub fn from_duration_since_epoch(d: Duration) -> Self {
        Timestamp {
            seconds: d.as_secs() as i64,
            nanoseconds: d.subsec_nanos(),
        }
    }

    /// `true` iff `self` is at or before `other`.
    pub fn at_or_before(self, other: Timestamp) -> bool {
        (self.seconds, self.nanoseconds) <= (other.seconds, other.nanoseconds)
    }
}
