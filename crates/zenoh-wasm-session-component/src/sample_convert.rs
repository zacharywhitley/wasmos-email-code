// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 5 Phase 4 — upstream `zenoh::Sample` → WIT `sample` shim.
//
// P1.1 resolution 2026-07-30: the WIT `sample` record carries the FULL
// upstream fields (key-expr, payload, encoding, timestamp-ns,
// source-info). This module produces that record by walking the
// upstream Sample.

use zenoh::qos::{CongestionControl as ZenohCongestionControl, Priority as ZenohPriority};
use zenoh::query::Reply as ZenohReply;
use zenoh::sample::{Sample as ZenohSample, SampleKind as ZenohSampleKind, SourceInfo as ZenohSourceInfo};

use crate::bindings::exports::zenoh::runtime::session::{
    CongestionControl as WitCongestionControl, Priority as WitPriority,
    Reply as WitReply, ReplyErr as WitReplyErr, ReplyResult as WitReplyResult, Sample as WitSample,
    SampleKind as WitSampleKind, SourceInfo as WitSourceInfo,
};

/// Lift an upstream `Sample` into the WIT-shaped record. Every field
/// is either directly copyable (key-expr string, payload bytes) or
/// requires a small conversion (Encoding → mime-ish string,
/// Timestamp → nanos, SourceInfo → hex ZID + SN).
pub fn sample_to_wit(sample: &ZenohSample) -> WitSample {
    WitSample {
        key_expr: sample.key_expr().as_str().to_string(),
        // Milestone 45 — surface the SampleKind (put/delete) on the
        // WIT boundary. Upstream's SampleKind is #[non_exhaustive] but
        // in Zenoh 1.9.0 the only variants are Put and Delete.
        kind: match sample.kind() {
            ZenohSampleKind::Put => WitSampleKind::Put,
            ZenohSampleKind::Delete => WitSampleKind::Delete,
        },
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
        // Milestone 46 — surface user-attachment bytes.
        attachment: sample.attachment().map(|a| a.to_bytes().into_owned()),
        // Milestone 66 — inbound QoS: express, priority, congestion-control.
        express: sample.express(),
        priority: match sample.priority() {
            ZenohPriority::RealTime => WitPriority::RealTime,
            ZenohPriority::InteractiveHigh => WitPriority::InteractiveHigh,
            ZenohPriority::InteractiveLow => WitPriority::InteractiveLow,
            ZenohPriority::DataHigh => WitPriority::DataHigh,
            ZenohPriority::Data => WitPriority::Data,
            ZenohPriority::DataLow => WitPriority::DataLow,
            ZenohPriority::Background => WitPriority::Background,
        },
        congestion_control: match sample.congestion_control() {
            ZenohCongestionControl::Block => WitCongestionControl::Block,
            ZenohCongestionControl::Drop => WitCongestionControl::Drop,
            ZenohCongestionControl::BlockFirst => WitCongestionControl::BlockFirst(0),
        },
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

/// Lift an upstream `Sample` into the WIT-shaped `reply` record.
///
/// The `reply` record duplicates `sample`'s field set today (see
/// wit/session.wit for the "distinct record" rationale — leaves room
/// for reply-only metadata like a future `replier-id` without widening
/// the sample record). The conversion is therefore field-for-field
/// identical to `sample_to_wit`, expressed via the same helpers so any
/// future divergence stays localized.
pub fn sample_to_wit_reply(sample: &ZenohSample) -> WitReply {
    let s = sample_to_wit(sample);
    // WitReply does NOT carry `kind` — queryables return Put samples;
    // the reply record was deliberately kept distinct in the M45 doc
    // so future reply-only metadata can grow without widening sample.
    WitReply {
        key_expr: s.key_expr,
        payload: s.payload,
        encoding: s.encoding,
        timestamp_ns: s.timestamp_ns,
        source_info: s.source_info,
        // Milestone 46 — mirror sample.attachment onto reply.
        attachment: s.attachment,
    }
}

/// Lift an upstream `Reply` into the WIT-shaped `reply-result`.
///
/// - `Ok(sample)` → `WitReplyResult::Ok(reply_record)` via
///   `sample_to_wit_reply`.
/// - `Err(reply_error)` → `WitReplyResult::Err(utf8-decoded-payload)`.
///   Upstream `ReplyError` carries a `ZBytes` payload + `Encoding`; we
///   flatten to a UTF-8-decoded string per the Phase-3 WIT shape (see
///   the `reply-result` variant doc in wit/session.wit). Non-UTF-8
///   payloads fall back to a `<N bytes>` sentinel so the caller still
///   gets a distinguishing message rather than a decode panic.
pub fn reply_to_wit(reply: &ZenohReply) -> WitReplyResult {
    match reply.result() {
        Ok(sample) => WitReplyResult::Ok(sample_to_wit_reply(sample)),
        Err(err) => {
            let bytes = err.payload().to_bytes();
            let message = match std::str::from_utf8(&bytes) {
                Ok(s) => s.to_string(),
                Err(_) => format!("<{} bytes, non-utf8 payload>", bytes.len()),
            };
            // Milestone 58 — expose raw payload + encoding alongside
            // the convenience UTF-8 decode.
            WitReplyResult::Err(WitReplyErr {
                payload: bytes.into_owned(),
                encoding: err.encoding().to_string(),
                message,
            })
        }
    }
}
