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

// Fail-closed getrandom backend. Crypto crates (p256, p384, rsa via
// rand_core) transitively depend on getrandom, whose default build
// refuses wasm32-unknown-unknown. Verification never actually calls
// the RNG — only signing does, which admission controllers do not
// perform. If this function ever executes it indicates a bug, and
// returning UNSUPPORTED will surface it as a clean error rather than
// a link failure or an insecure random source.
getrandom::register_custom_getrandom!(fail_closed_getrandom);
fn fail_closed_getrandom(_dest: &mut [u8]) -> Result<(), getrandom::Error> {
    Err(getrandom::Error::UNSUPPORTED)
}

use bindings::exports::wasmos::admission::control::Guest;
use bindings::wasmos::admission::types::{Decision, WorkloadRequest};

struct Component;

impl Guest for Component {
    fn admit(request: WorkloadRequest) -> Decision {
        // Scaffold placeholder: fail closed, and tell the operator why.
        // Once host:bootstrap and host:artifact-fetch are wired the body
        // becomes: load trust store, fetch token bytes, run
        // fc_verify::Verifier::verify, project grants -> Decision.
        //
        // fc-verify is a real Cargo dep (see Cargo.toml) but nothing in
        // this function reaches it, so linker DCE strips the crypto
        // backends from the shipped .wasm. When admit() is wired the
        // shipped size grows from ~37KB to ~950KB — the crypto link
        // path was proven viable during scaffolding; see git log for
        // the anchoring commit.

        Decision::Deny(format!(
            "fc-admission: scaffold not yet wired to fc-verify — \
             digest {:?} refused. See wasmos ADR 0002 § Implementation \
             punch list for wiring status.",
            request.digest
        ))
    }
}

bindings::export!(Component with_types_in bindings);
