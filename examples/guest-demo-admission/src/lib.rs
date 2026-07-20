//! Reference admission controller. Pure policy — no runtime imports.
//!
//! Policy (metadata-driven so it works against any digest):
//! - `metadata` contains `("policy", "allow")` → allow, narrow caps
//!   to whatever's in `requested-caps` MINUS anything named
//!   `"wasi:network"` (illustrating the subset contract).
//! - `metadata` contains `("policy", "deny")` → explicit deny with
//!   the metadata-supplied reason (if any).
//! - No `policy` key → default deny — safe-by-default.
//!
//! Trivial, hard-coded rules — the point is to demonstrate the SHAPE
//! of an admission controller, not to be a real policy engine. A real
//! controller would import `host:bootstrap` to read a policy document
//! and consult a trust store keyed on `digest`.

#[allow(warnings)]
mod bindings;

use bindings::exports::tegmentum::admission::control::Guest;
use bindings::tegmentum::admission::types::{Decision, WorkloadRequest};

struct Component;

impl Guest for Component {
    fn admit(request: WorkloadRequest) -> Decision {
        // Consult metadata. First matching key wins.
        let policy = request
            .metadata
            .iter()
            .find(|(k, _)| k == "policy")
            .map(|(_, v)| v.as_str());

        match policy {
            Some("allow") => {
                // Narrow scope: drop any wasi:network cap the submitter
                // asked for. Demonstrates the "subset" contract — a real
                // controller might have richer per-tenant rules.
                let narrowed: Vec<_> = request
                    .requested_caps
                    .into_iter()
                    .filter(|c| c.name != "wasi:network")
                    .collect();
                Decision::Allow(narrowed)
            }
            Some("deny") => {
                let reason = request
                    .metadata
                    .iter()
                    .find(|(k, _)| k == "deny-reason")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| "explicit deny in metadata".to_string());
                Decision::Deny(reason)
            }
            _ => Decision::Deny(format!(
                "no `policy` metadata key on workload {:?} — default deny",
                request.digest
            )),
        }
    }
}

bindings::export!(Component with_types_in bindings);
