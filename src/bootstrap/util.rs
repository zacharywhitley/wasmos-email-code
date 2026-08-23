//! Small helpers shared across the bootstrap submodules — id +
//! timestamp generation and the boot-event record builder.
//!
//! Extracted mechanically from the pre-split `bootstrap.rs`; behaviour
//! is bit-for-bit identical to the pre-split call sites.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::projections::BootEventRecord;

/// Generate a per-boot id. Format: `<prefix>-<random hex>-<nanos>`.
/// Not a cryptographic identifier; slice 5+ can grow to UUIDs via
/// getrandom if a stable format is called for.
pub(super) fn fresh_id(prefix: &str) -> String {
    let mut buf = [0u8; 8];
    let _ = getrandom::fill(&mut buf);
    let rand_hex: String = buf.iter().map(|b| format!("{b:02x}")).collect();
    format!("{prefix}-{rand_hex}-{}", now_ns())
}

pub(super) fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Emit one boot-event record with the current timestamp and the
/// next sequence number. Sequence + timestamp captured atomically
/// per call so the boot_events relation orders deterministically.
pub(super) fn make_boot_event(
    seq: &mut u32,
    phase: &str,
    severity: &str,
    event_code: &str,
    message: impl Into<String>,
) -> BootEventRecord {
    let event = BootEventRecord {
        sequence: *seq,
        timestamp_ns: now_ns(),
        phase: phase.into(),
        severity: severity.into(),
        event_code: event_code.into(),
        message: message.into(),
    };
    *seq += 1;
    event
}
