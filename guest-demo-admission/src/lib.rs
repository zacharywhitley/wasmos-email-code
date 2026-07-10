//! Reference admission controller. Pure policy — no runtime imports.
//!
//! Policy:
//! - Digest starting `"blake3:allowed"` → allow, narrow caps to
//!   whatever's in `requested-caps` MINUS anything named `"wasi:network"`
//!   (illustrating scope narrowing).
//! - Any other digest → deny.
//!
//! Trivial, hard-coded rules — the point is to demonstrate the SHAPE
//! of an admission controller, not to be a real policy engine. A real
//! controller would import `host:bootstrap` to read a policy document.

#[allow(warnings)]
mod bindings;

use bindings::exports::tegmentum::admission::control::Guest;
use bindings::tegmentum::admission::types::{Decision, WorkloadRequest};

struct Component;

impl Guest for Component {
    fn admit(request: WorkloadRequest) -> Decision {
        // Simple digest whitelist.
        if !request.digest.starts_with("blake3:allowed") {
            return Decision::Deny(format!(
                "digest {:?} not in whitelist",
                request.digest
            ));
        }

        // Narrow scope: drop any wasi:network cap the submitter asked
        // for. Demonstrates the "subset" contract — a real controller
        // might have richer per-tenant rules.
        let narrowed: Vec<_> = request
            .requested_caps
            .into_iter()
            .filter(|c| c.name != "wasi:network")
            .collect();

        Decision::Allow(narrowed)
    }
}

bindings::export!(Component with_types_in bindings);
