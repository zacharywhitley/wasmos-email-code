// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 73 — WIT-to-upstream enum converters.
//
// Extracted from lib.rs during the M73 per-resource split. These are
// pure, stateless mappers between the WIT-shaped enums exported on
// `zenoh:runtime@0.1.0/session` and their `zenoh::…` counterparts
// upstream. Every resource impl (Session, Publisher, Querier, Query,
// etc.) reaches for one or more of these when translating call
// arguments in.

use zenoh::qos::{CongestionControl, Priority, Reliability};
use zenoh::query::QueryTarget;
use zenoh::sample::Locality;

use crate::bindings::exports::zenoh::runtime::session::{
    CongestionControl as WitCongestionControl, Locality as WitLocality, Priority as WitPriority,
    QueryTarget as WitQueryTarget, Reliability as WitReliability,
};

/// M30-wit-observability — map the WIT `congestion-control` variant
/// onto upstream Zenoh's `CongestionControl` enum. The `u32` payload
/// on `BlockFirst` is documented as a hint on the WIT side; upstream
/// 1.9.0 does not consume it (the wait budget lives on the transport
/// manager as a session-wide config knob). Kept in the ABI so a
/// future upstream extension that promotes `wait_before_drop` to a
/// per-put override lands without an ABI bump.
///
/// The `BlockFirst` variant is only present with the `unstable`
/// feature — this crate carries it, so no `#[cfg]` gate is needed
/// here.
pub(crate) fn wit_congestion_to_upstream(cc: WitCongestionControl) -> CongestionControl {
    match cc {
        WitCongestionControl::Block => CongestionControl::Block,
        WitCongestionControl::Drop => CongestionControl::Drop,
        WitCongestionControl::BlockFirst(_wait_hint_ms) => CongestionControl::BlockFirst,
    }
}

/// Milestone 47 — WIT priority enum -> upstream `Priority`.
pub(crate) fn wit_priority_to_upstream(p: WitPriority) -> Priority {
    match p {
        WitPriority::RealTime => Priority::RealTime,
        WitPriority::InteractiveHigh => Priority::InteractiveHigh,
        WitPriority::InteractiveLow => Priority::InteractiveLow,
        WitPriority::DataHigh => Priority::DataHigh,
        WitPriority::Data => Priority::Data,
        WitPriority::DataLow => Priority::DataLow,
        WitPriority::Background => Priority::Background,
    }
}

/// Milestone 47 — WIT reliability enum -> upstream `Reliability`.
pub(crate) fn wit_reliability_to_upstream(r: WitReliability) -> Reliability {
    match r {
        WitReliability::BestEffort => Reliability::BestEffort,
        WitReliability::Reliable => Reliability::Reliable,
    }
}

/// Milestone 56 — WIT locality enum -> upstream `Locality`.
pub(crate) fn wit_locality_to_upstream(l: WitLocality) -> Locality {
    match l {
        WitLocality::SessionLocal => Locality::SessionLocal,
        WitLocality::Remote => Locality::Remote,
        WitLocality::Any => Locality::Any,
    }
}

/// Milestone 49 — WIT query-target enum -> upstream `QueryTarget`.
pub(crate) fn wit_query_target_to_upstream(t: WitQueryTarget) -> QueryTarget {
    match t {
        WitQueryTarget::BestMatching => QueryTarget::BestMatching,
        WitQueryTarget::All => QueryTarget::All,
        WitQueryTarget::AllComplete => QueryTarget::AllComplete,
    }
}
