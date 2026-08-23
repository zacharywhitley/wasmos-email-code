//! Conversions between Chronos value types and their SQLite column
//! representations.
//!
//! Datetimes ride as `INTEGER` nanoseconds since the Unix epoch —
//! signed to represent pre-epoch instants. Complex payloads (schedules,
//! targets, identities, policies, placement, metadata, principals)
//! ride as JSON blobs.

use crate::types::{Datetime, SchedulerError};

// ---------------------------------------------------------------------
// Datetime <-> INTEGER nanoseconds helpers
// ---------------------------------------------------------------------

pub(super) fn dt_to_ns(dt: Datetime) -> i64 {
    dt.seconds
        .saturating_mul(1_000_000_000)
        .saturating_add(i64::from(dt.nanoseconds))
}

pub(super) fn ns_to_dt(ns: i64) -> Datetime {
    let seconds = ns.div_euclid(1_000_000_000);
    let nanos = ns.rem_euclid(1_000_000_000);
    Datetime {
        seconds,
        nanoseconds: u32::try_from(nanos).unwrap_or(0),
    }
}

pub(super) fn opt_dt_to_ns(dt: Option<Datetime>) -> Option<i64> {
    dt.map(dt_to_ns)
}

// ---------------------------------------------------------------------
// Serde helpers for JSON-blob columns
// ---------------------------------------------------------------------

pub(super) fn to_blob<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, SchedulerError> {
    serde_json::to_vec(value)
        .map_err(|e| SchedulerError::InternalError(format!("serialize: {e}")))
}

pub(super) fn from_blob<T: serde::de::DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, SchedulerError> {
    serde_json::from_slice(bytes)
        .map_err(|e| SchedulerError::InternalError(format!("deserialize: {e}")))
}
