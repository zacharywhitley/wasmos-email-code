//! Free-standing helpers shared by the authority's check paths, the
//! bootstrap-defaults surface, and audit / metrics reason strings.
//!
//! Extracted verbatim from `authority.rs` — no behaviour change. The
//! `pub fn` items (`constraints_satisfy`, `identity_pattern_matches`,
//! `network_grant_matches`) are re-exported by `authority/mod.rs` and
//! thence by `lib.rs`; the private helpers (`default_null_audit_sink`,
//! `display_principal`, `principal_kind_str`) are consumed via
//! `pub(super) use` inside the parent module.

use std::sync::Arc;

use wasmos_audit::{AuditSink, NullAuditSink};

use crate::grant::Constraint;
use crate::principal::{Principal, PrincipalKind};

use super::{NETWORK_CONNECT_IDENTITY_KEY, NETWORK_CONNECT_PROTOCOL_KEY};

/// Whether a [`crate::grant::Grant`]'s constraint set permits `network.connect(peer,
/// protocol)` per ADR-0025 §Consequences (Capability authority).
///
/// Both the identity pattern and the protocol constraints must be
/// present AND match. A grant missing either constraint denies
/// (well-formed grants issued by [`super::CAP_NETWORK_CONNECT`]-shaped
/// tooling always carry both — a missing key is treated as an
/// operator-authored mistake, not an implicit wildcard). At most one
/// of each key is honored; a well-formed grant carries one identity
/// and one protocol.
#[must_use]
pub fn network_grant_matches(
    constraints: &[Constraint],
    peer: &str,
    protocol: &str,
) -> bool {
    let mut peer_ok = false;
    let mut proto_ok = false;
    for c in constraints {
        if c.key == NETWORK_CONNECT_IDENTITY_KEY {
            if let Some(pat) = c.value.as_str() {
                if identity_pattern_matches(pat, peer) {
                    peer_ok = true;
                }
            }
        } else if c.key == NETWORK_CONNECT_PROTOCOL_KEY {
            if let Some(pat) = c.value.as_str() {
                if protocol == pat || pat == "*" {
                    proto_ok = true;
                }
            }
        }
    }
    peer_ok && proto_ok
}

/// Segment-glob matcher for ADR-0025 identity-pattern constraints.
///
/// - A bare `"*"` pattern matches any identity.
/// - Otherwise the pattern and the identity are split on `/` and
///   each segment must match: literal segments compare byte-exact;
///   a `*` segment matches any single non-empty segment. Segment
///   counts MUST match — `wasmos:actor/*` does NOT match
///   `wasmos:actor/customer-123/cart`.
///
/// The split axis is `/` only (not `:`) — ADR-0012's grammar puts
/// `:` between namespace and subsystem as one identity-carrying
/// segment (`wasmos:actor`), whereas `/` separates the identity's
/// path components (see the `wasmos:actor/*/cart` example). Callers
/// wanting a subsystem-side wildcard write `*` for the whole first
/// segment (`*/customer-123/cart`).
#[must_use]
pub fn identity_pattern_matches(pattern: &str, identity: &str) -> bool {
    if pattern == "*" {
        return !identity.is_empty();
    }
    let pat_parts: Vec<&str> = pattern.split('/').collect();
    let id_parts: Vec<&str> = identity.split('/').collect();
    if pat_parts.len() != id_parts.len() {
        return false;
    }
    pat_parts
        .iter()
        .zip(id_parts.iter())
        .all(|(p, i)| {
            if *p == "*" {
                !i.is_empty()
            } else {
                p == i
            }
        })
}

/// Construct a [`NullAuditSink`]-backed handle for the default
/// constructor path, emitting a WARN so operators see the drift.
///
/// [`NullAuditSink`] itself also emits a WARN on its first
/// [`AuditSink::record`] call — the two are complementary. This warn
/// fires at construction so the operator sees the default even on
/// authorities that never emit a single event; the record-time warn
/// on `NullAuditSink` fires when something is actually being dropped
/// on the floor. Both are gated on the log crate being initialized;
/// unit tests without env_logger init see neither.
pub(super) fn default_null_audit_sink() -> Arc<dyn AuditSink> {
    log::warn!(
        target: "wasmos::capability_authority",
        "no AuditSink configured — defaulting to NullAuditSink. \
         grant/revoke/sweep-expired mutations will not be recorded. \
         Wire a real backend via CapabilityAuthority::open_with_audit \
         (see ADR-0016)."
    );
    Arc::new(NullAuditSink::new())
}

/// Compact `kind:id` renderer for [`super::Decision::Deny`] messages.
///
/// The wire form matches the [`crate::procedures::decode_principal`]
/// parse shape, so an operator can copy-paste a denial reason
/// directly into a follow-up `CALL wasmos.capabilities.list(...)`.
pub(super) fn display_principal(p: &Principal) -> String {
    format!("{kind}:{id}", kind = principal_kind_str(&p.kind), id = p.id)
}

/// Kebab-case name for a [`PrincipalKind`]. Same wire form the serde
/// tag uses; shared between the `Decision::Deny` message renderer and
/// the metrics `subject_kind` field on `DenialKey` so audit and
/// metrics rows carry one identity string.
pub(super) fn principal_kind_str(kind: &PrincipalKind) -> &'static str {
    match kind {
        PrincipalKind::Boot => "boot",
        PrincipalKind::Component => "component",
        PrincipalKind::Session => "session",
        PrincipalKind::Service => "service",
        PrincipalKind::User => "user",
    }
}

/// Exact constraint match — v1 semantics per S3.
///
/// For every constraint the request cites, at least one grant
/// constraint must match on both `key` and `value` (byte-exact JSON
/// equality). A request with no constraints imposes no filter — the
/// grant matches on principal + capability alone.
///
/// Typed comparators, subset semantics, wildcard values, and other
/// richer matchers are Slice-12+ per ADR-0011 §Non-goals.
#[must_use]
pub fn constraints_satisfy(
    request: &[Constraint],
    grant: &[Constraint],
) -> bool {
    request.iter().all(|req_c| {
        grant
            .iter()
            .any(|g_c| g_c.key == req_c.key && g_c.value == req_c.value)
    })
}
