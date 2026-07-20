//! Trivial allow-all admission controller.
//!
//! Returns `Decision::Allow(request.requested_caps)` for every
//! workload. The executor still narrows the caps against the
//! manifest's `caps-granted` and its own ambient scope; a truly
//! permissive controller doesn't mean the workload gets anything
//! outside those bounds.

#[allow(warnings)]
mod bindings;

use bindings::exports::tegmentum::admission::control::Guest;
use bindings::tegmentum::admission::types::{Decision, WorkloadRequest};

struct Component;

impl Guest for Component {
    fn admit(request: WorkloadRequest) -> Decision {
        Decision::Allow(request.requested_caps)
    }
}

bindings::export!(Component with_types_in bindings);
