//! Error mapping between [`wasmos_crdt_types::CrdtError`] and
//! [`wasmos_rich_text_doc::DocError`].
//!
//! The WIT `doc-error` variant on [`wasmos:rich-text-doc`] does not
//! carry a provider-drift arm — that's a leak from the CRDT service
//! that this shim's job is to project onto the rich-text-doc wire.
//! Mapping choices are documented in this module + the crate root's
//! rustdoc so the audit trail lives next to the implementation.

use wasmos_crdt_types::CrdtError;
use wasmos_rich_text_doc::DocError;

/// Project a [`CrdtError`] onto a [`DocError`]. Called on every
/// interaction with the sibling capability. See the crate root's
/// rustdoc for the mapping table.
///
/// The `document_id` argument is folded into the `PermissionDenied`
/// arm so the WIT-shape "which document" callers expect stays
/// meaningful — the `CrdtError::PathOutOfScope` payload carries only
/// the path detail, which is less useful than the doc id when the
/// error bubbles up.
#[must_use]
pub fn crdt_error_to_doc_error(err: CrdtError, document_id: &str) -> DocError {
    match err {
        // The two typed drift errors documented in wasmos-crdt
        // design §7 and §12.5 — both project to `Internal` because
        // the WIT `doc-error` variant does not have a distinct
        // provider-drift arm. Callers watching for provider drift
        // specifically should inspect the `"provider mismatch: "`
        // prefix on the payload.
        CrdtError::ProviderMismatch { expected, observed } => DocError::Internal(format!(
            "provider mismatch: expected {expected:?}, observed {observed:?}"
        )),
        CrdtError::AlreadyOpen(doc_id) => {
            DocError::Internal(format!("wasmos:crdt already-open: {doc_id}"))
        }

        // Path-out-of-scope is the closest CRDT-side match to the
        // WIT `permission-denied` — the caller's grant did not
        // cover the requested handle path.
        CrdtError::PathOutOfScope(_detail) => DocError::PermissionDenied(document_id.to_string()),

        // Read-only violation, missing grant, invalid path all
        // reduce to `Internal` — they represent misconfiguration in
        // how the store wired the CRDT document rather than a
        // condition the rich-text-doc caller can act on.
        CrdtError::ReadOnlyViolation(detail) => {
            DocError::Internal(format!("wasmos:crdt read-only violation: {detail}"))
        }
        CrdtError::MissingGrant(detail) => {
            DocError::Internal(format!("wasmos:crdt missing grant: {detail}"))
        }
        CrdtError::InvalidPath(detail) => {
            DocError::Internal(format!("wasmos:crdt invalid path: {detail}"))
        }

        // Invalid-delta is the classic caller-facing patch error —
        // the framing was wrong, the provider payload was malformed,
        // etc. Projects to the WIT `invalid-patch` arm.
        CrdtError::InvalidDelta(detail) => DocError::InvalidPatch(detail),

        // Storage/continuity substrate errors surface as internal.
        CrdtError::Io(detail) => DocError::Internal(format!("wasmos:crdt io: {detail}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_mismatch_maps_to_internal_with_prefix() {
        let e = crdt_error_to_doc_error(
            CrdtError::ProviderMismatch {
                expected: "loro".into(),
                observed: "yrs".into(),
            },
            "doc-42",
        );
        match e {
            DocError::Internal(msg) => {
                assert!(msg.starts_with("provider mismatch: "), "got {msg}");
                assert!(msg.contains("loro"));
                assert!(msg.contains("yrs"));
            }
            other => panic!("expected Internal, got {other:?}"),
        }
    }

    #[test]
    fn already_open_maps_to_internal() {
        let e = crdt_error_to_doc_error(CrdtError::AlreadyOpen("doc-1".into()), "doc-1");
        assert!(matches!(e, DocError::Internal(msg) if msg.contains("already-open")));
    }

    #[test]
    fn path_out_of_scope_maps_to_permission_denied() {
        let e = crdt_error_to_doc_error(CrdtError::PathOutOfScope("nodes".into()), "doc-x");
        assert_eq!(e, DocError::PermissionDenied("doc-x".to_string()));
    }

    #[test]
    fn invalid_delta_maps_to_invalid_patch() {
        let e = crdt_error_to_doc_error(CrdtError::InvalidDelta("truncated".into()), "doc-1");
        assert_eq!(e, DocError::InvalidPatch("truncated".to_string()));
    }

    #[test]
    fn io_maps_to_internal_with_prefix() {
        let e = crdt_error_to_doc_error(CrdtError::Io("disk full".into()), "doc-1");
        assert!(matches!(e, DocError::Internal(msg) if msg.starts_with("wasmos:crdt io: ")));
    }

    #[test]
    fn missing_grant_maps_to_internal() {
        let e = crdt_error_to_doc_error(CrdtError::MissingGrant("text-ops".into()), "doc-1");
        assert!(matches!(e, DocError::Internal(msg) if msg.contains("missing grant")));
    }

    #[test]
    fn read_only_violation_maps_to_internal() {
        let e = crdt_error_to_doc_error(CrdtError::ReadOnlyViolation("locked".into()), "doc-1");
        assert!(matches!(e, DocError::Internal(msg) if msg.contains("read-only")));
    }

    #[test]
    fn invalid_path_maps_to_internal() {
        let e = crdt_error_to_doc_error(CrdtError::InvalidPath("nodes/0".into()), "doc-1");
        assert!(matches!(e, DocError::Internal(msg) if msg.contains("invalid path")));
    }
}
