//! Row-level authorization helpers shared across the `scan_*`
//! functions.
//!
//! `is_namespace_visible` performs the per-row `check(...)` against
//! the attached [`CapabilityAuthority`]. `resolve_namespace` memoizes
//! `get_job(...)` lookups across a single scan so relations that
//! carry only `job_id` (occurrences, executions, job_revisions,
//! failures) don't pay an O(rows) store cost when the authority is
//! attached — the cache keeps the cost at O(distinct job_ids).
//! `parse_principal_wire` turns the SqlService wire-form principal
//! into the typed [`Principal`] the authority API expects.

use std::collections::HashMap;

use wasmos_capability::CapabilityId;
use wasmos_capability_authority::{
    CapabilityAuthority, Constraint, Decision, Principal, PrincipalKind,
};

use crate::store::ChronosStore;
use crate::types::JobId;

/// The read capability rows are checked against under the row-level
/// authorization pass — same string the CALL surface's `get-job` /
/// `list-jobs` / `list-occurrences` procedures gate on.
pub(super) const READ_CAP: &str = "wasmos:chronos/read";
/// The constraint key row-level authorization scopes a grant against.
/// Grants written as `wasmos:chronos/read` + `namespace = "<ns>"` are
/// what limit a caller to jobs in `<ns>`.
pub(super) const NAMESPACE_CONSTRAINT_KEY: &str = "namespace";

/// Return `true` if the caller identified by `principal` is
/// authorized to read a row whose owning job lives in `namespace`.
///
/// Consults `authority.check(&principal, wasmos:chronos/read,
/// [namespace = <namespace>])` and returns `true` on
/// [`Decision::Permit`] / `false` on [`Decision::Deny`]. A malformed
/// `wasmos:chronos/read` constant would be a build-time typo — we
/// treat any construction failure as a deny (fail-closed).
pub(super) fn is_namespace_visible(
    authority: &CapabilityAuthority,
    principal: &Principal,
    namespace: &str,
) -> bool {
    let Ok(capability) = CapabilityId::new(READ_CAP) else {
        // Defense-in-depth: fail closed if the constant is ever
        // corrupted at build time. Practically unreachable.
        return false;
    };
    let constraints = [Constraint::new(
        NAMESPACE_CONSTRAINT_KEY,
        serde_json::Value::String(namespace.to_string()),
    )];
    matches!(
        authority.check(principal, &capability, &constraints),
        Decision::Permit { .. }
    )
}

/// Look up a job's namespace, memoizing the answer in `cache` so a
/// per-tick scan over N rows costs at most `distinct(job_id)`
/// `get_job` lookups rather than N.
///
/// Returns `None` if the store no longer carries a row for `job_id` —
/// the caller uses that as a signal to drop the row (a dangling
/// occurrence / execution / revision whose parent has been hard-
/// deleted cannot be attributed to any namespace and so cannot pass
/// a namespace-scoped grant check).
pub(super) fn resolve_namespace(
    store: &dyn ChronosStore,
    cache: &mut HashMap<JobId, Option<String>>,
    job_id: JobId,
) -> Option<String> {
    if let Some(cached) = cache.get(&job_id) {
        return cached.clone();
    }
    let ns = store
        .get_job(job_id)
        .ok()
        .flatten()
        .map(|j| j.namespace);
    cache.insert(job_id, ns.clone());
    ns
}

/// Parse the SqlService wire-form principal into the typed
/// [`Principal`] the authority's `check(...)` API expects.
///
/// Wire form is `"kind:id"` (e.g. `"user:alice"`); bare strings
/// without a recognized `kind:` prefix fall back to
/// [`PrincipalKind::Service`] — matches the shape `src/sql.rs`'s
/// `parse_principal_wire` uses so the projection surface behaves the
/// same way the CALL surface does. Duplicated here (rather than
/// imported from `wasmos-runtime`) so `wasmos-chronos` stays free of
/// the runtime dep (ADR-0015 §Crate layout).
pub(super) fn parse_principal_wire(raw: &str) -> Principal {
    if let Some((kind_str, id)) = raw.split_once(':') {
        if !id.is_empty() {
            let kind = match kind_str {
                "boot" => Some(PrincipalKind::Boot),
                "component" => Some(PrincipalKind::Component),
                "session" => Some(PrincipalKind::Session),
                "service" => Some(PrincipalKind::Service),
                "user" => Some(PrincipalKind::User),
                _ => None,
            };
            if let Some(kind) = kind {
                return Principal::new(kind, id);
            }
        }
    }
    Principal::service(raw)
}
