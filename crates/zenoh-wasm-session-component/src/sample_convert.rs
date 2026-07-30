// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 4 — upstream `zenoh::Sample` → WIT `sample` shim.
//
// P1.1 resolution 2026-07-30: the WIT `sample` record carries the FULL
// upstream fields (key-expr, payload, encoding, timestamp-ns,
// source-info). This module produces that record by walking the
// upstream Sample.

use zenoh::sample::{Sample as ZenohSample, SourceInfo as ZenohSourceInfo};

use crate::bindings::exports::zenoh::runtime::session::{
    Sample as WitSample, SourceInfo as WitSourceInfo,
};

/// Lift an upstream `Sample` into the WIT-shaped record. Every field
/// is either directly copyable (key-expr string, payload bytes) or
/// requires a small conversion (Encoding → mime-ish string,
/// Timestamp → nanos, SourceInfo → hex ZID + SN).
pub fn sample_to_wit(sample: &ZenohSample) -> WitSample {
    WitSample {
        key_expr: sample.key_expr().as_str().to_string(),
        payload: sample.payload().to_bytes().into_owned(),
        encoding: sample.encoding().to_string(),
        timestamp_ns: sample.timestamp().and_then(|ts| {
            // uhlc::Timestamp → NTP64 ntp → Unix nanos. The NTP epoch
            // starts 1900-01-01; Unix epoch is 1970-01-01, a difference
            // of 2208988800 seconds. NTP64::to_duration_since_unix_epoch
            // is not in uhlc, so we compute manually.
            let ntp = ts.get_time().as_u64();
            // NTP64 = (secs << 32) | (frac * 2^32 / 1_000_000_000_ish).
            // uhlc's NTP64::as_secs_f64 preserves the whole fixed-point
            // form as an f64 (loses precision but fine for signalling
            // "roughly when"). For an ns integer, work from the two
            // halves:
            let secs = ntp >> 32;
            let frac = ntp & 0xFFFF_FFFF;
            // Frac / 2^32 * 1e9 = frac * 1_000_000_000 / 4_294_967_296
            let ns_from_frac = (frac as u128 * 1_000_000_000u128 / (1u128 << 32)) as u64;
            let ntp_seconds_since_unix_epoch = 2_208_988_800u64;
            if secs >= ntp_seconds_since_unix_epoch {
                Some(
                    (secs - ntp_seconds_since_unix_epoch)
                        .checked_mul(1_000_000_000)
                        .map(|s| s.checked_add(ns_from_frac).unwrap_or(u64::MAX))?,
                )
            } else {
                None
            }
        }),
        source_info: source_info_to_wit(sample.source_info()),
    }
}

/// Lift an upstream `SourceInfo` (behind the `unstable` feature) into
/// the WIT-shaped record. Returns `None` when the upstream side
/// carries no source info (locally generated samples, or received
/// samples without a source-info extension).
pub fn source_info_to_wit(info: Option<&ZenohSourceInfo>) -> Option<WitSourceInfo> {
    info.map(|si| WitSourceInfo {
        // `EntityGlobalId::zid()` returns a `ZenohId`; its `Display`
        // impl produces the hex form upstream uses.
        source_id: si.source_id().zid().to_string(),
        // Upstream `SourceSn = u32`; WIT `source-sn: u64` is a
        // deliberate widening to leave room for future wraparound-
        // resistant encodings without breaking the WIT ABI.
        source_sn: si.source_sn() as u64,
    })
}
