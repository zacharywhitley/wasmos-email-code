//! FortuneCookie admission-controller component.
//!
//! Exports `wasmos:admission/control@0.1.0`. The full end-to-end
//! implementation — trust-store loading, digest resolution,
//! `fc_verify::Verifier` invocation, grant projection — is described
//! in the wasmos repo's `docs/adr/0002-fc-admission-integration.md`
//! (§ Concrete integration § fc-admission — the guest component).
//!
//! This first cut is a compilable scaffold: WIT world binds cleanly,
//! `admit()` returns a well-formed `Decision::Deny` explaining why.
//! Wiring in the host imports (`host:bootstrap` for the trust anchor,
//! `host:artifact-fetch` for the token bytes) and the fc-verify call
//! itself is deferred to follow-up punch-list items.

#[allow(warnings)]
mod bindings;

use bindings::exports::wasmos::admission::control::Guest;
use bindings::wasmos::admission::types::{Decision, WorkloadRequest};

struct Component;

impl Guest for Component {
    fn admit(request: WorkloadRequest) -> Decision {
        // Scaffold placeholder: fail closed, and tell the operator why.
        // Once host:bootstrap and host:artifact-fetch are wired the body
        // becomes: load trust store, fetch token bytes, run
        // fc_verify::Verifier::verify, project grants -> Decision.
        Decision::Deny(format!(
            "fc-admission: scaffold not yet wired to fc-verify — \
             digest {:?} refused. See wasmos ADR 0002 § Implementation \
             punch list for wiring status.",
            request.digest
        ))
    }
}

bindings::export!(Component with_types_in bindings);
