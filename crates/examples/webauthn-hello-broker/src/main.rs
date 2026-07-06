//! Toy wasip2 guest that calls `webauthn-broker.assert(..)` once and
//! prints the resulting assertion fields to stdout — Phase 1's tiny
//! stub, extended in Phase 2 with enough surface to prove the WIT
//! record and error-tag encodings survive the wasm round-trip.
//!
//! Its ONLY job is to prove that a Rust host `impl Host` in
//! `webmachine-runtime` genuinely receives the WIT call and that
//! every field of `assertion` / `assert-request` / `broker-error`
//! survives translation.  There is no crypto, no state.
//!
//! Env-vars the runtime hands the guest:
//!
//! * `PATHFINDER_RELYING_PARTY` — RP to request an assertion for.
//!   Defaults to "example.com".
//! * `PATHFINDER_ORIGIN` — Origin to embed in clientDataJSON.
//!   Defaults to "https://example.com".
//! * `PATHFINDER_CHALLENGE` — base64url challenge string.  Defaults
//!   to "aGVsbG8".
//! * `PATHFINDER_SESSION_ID` — string the guest supplies in the
//!   AssertRequest.session_id field.  Per the WIT contract the host
//!   OVERWRITES this before dispatch — the runtime `host-stamps
//!   session and machine ids` test drives that mechanism.  Defaults
//!   to "" (guest supplies nothing).
//! * `PATHFINDER_MACHINE_ID` — same story for machine_id.
//!
//! Stdout format (test greps for these):
//!
//! * happy path:
//!   ```
//!   credential-id=<b64>
//!   signature=<b64>
//!   authenticator-data=<b64>
//!   client-data-json=<b64>
//!   issued-at-ms=<u64>
//!   ```
//! * error path (goes to stdout so the test's `stdout` capture sees
//!   it):
//!   ```
//!   broker-error-kind=<snake_case>
//!   ```
//!   followed by `exit(1)`.
//!
//! Note the `wit_bindgen::generate!` macro produces `extern "C"`
//! import stubs that are only wired for `wasm32-*` targets — on a
//! host build it falls through to `unreachable!()` (that's a design
//! decision inside wit-bindgen).  We rely on this so the crate can
//! still be a plain workspace member and `cargo check --workspace`
//! stays green without special-casing.  `main()` is never actually
//! invoked on the host — the build.rs in `webmachine-runtime`
//! rebuilds this crate for `wasm32-wasip2` and hands the resulting
//! component to wasmtime.

mod bindings {
    // Path is resolved relative to this Cargo.toml.  From
    // `crates/examples/webauthn-hello-broker/` the workspace-top-level
    // `wit/pathfinder/` is three parents + one child down.  We point
    // at the subdirectory (not the top-level `wit/`) because
    // wit-parser treats each directory as a single package — the
    // top-level `wit/` has peer files declaring several different
    // packages.  See wit/pathfinder/pathfinder.wit for the full
    // rationale.
    wit_bindgen::generate!({
        path: "../../../wit/pathfinder",
        world: "pathfinder",
        generate_all,
    });
}

use bindings::webmachine::webauthn::webauthn_broker as broker;

fn getenv(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn main() {
    // The guest supplies session-id / machine-id but the WIT contract
    // (wit/webauthn-broker.wit) is that the host OVERWRITES them
    // before dispatch — a hostile guest cannot impersonate a
    // different session or machine.  Phase 2's
    // `pathfinder_host_stamps_session_and_machine_ids` test drives
    // this: it sets PATHFINDER_SESSION_ID=hostile and asserts the
    // request the broker actually sees carries the host-configured
    // "sess-real" instead.
    let req = broker::AssertRequest {
        relying_party: getenv("PATHFINDER_RELYING_PARTY", "example.com"),
        challenge: getenv("PATHFINDER_CHALLENGE", "aGVsbG8"),
        origin: getenv("PATHFINDER_ORIGIN", "https://example.com"),
        session_id: getenv("PATHFINDER_SESSION_ID", ""),
        machine_id: getenv("PATHFINDER_MACHINE_ID", ""),
        purpose: Some("phase2-pathfinder".to_string()),
    };

    match broker::assert(&req) {
        Ok(a) => {
            // Phase 2 verify-through-wasm test decodes every field
            // and reruns ed25519_dalek::Verifier — keep the format
            // stable.
            println!("credential-id={}", a.credential_id);
            println!("signature={}", a.signature);
            println!("authenticator-data={}", a.authenticator_data);
            println!("client-data-json={}", a.client_data_json);
            println!("issued-at-ms={}", a.issued_at_ms);
        }
        Err(e) => {
            // Snake-case error tags so the test can distinguish
            // RelyingPartyNotAllowed vs NoLiveBrowser vs anything
            // else — the WIT -> Rust enum names carry no extra
            // detail, so a stable stringification is enough.
            let kind = match e {
                broker::BrokerError::RelyingPartyNotAllowed => "relying-party-not-allowed",
                broker::BrokerError::NoCredential => "no-credential",
                broker::BrokerError::NoLiveBrowser => "no-live-browser",
                broker::BrokerError::UserDeclined => "user-declined",
                broker::BrokerError::Timeout => "timeout",
                broker::BrokerError::SessionRevoked => "session-revoked",
                broker::BrokerError::BrokerError => "broker-error",
            };
            println!("broker-error-kind={}", kind);
            // std::process::exit(1) on wasip2 lowers to the
            // wasi:cli/exit.exit(Err(())) call, which the host
            // wasmtime-wasi impl converts to an `I32Exit(1)` trap.
            // The test asserts exit_code == 1 to confirm the
            // error-path wiring works.
            std::process::exit(1);
        }
    }
}
