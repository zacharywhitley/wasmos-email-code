//! Toy wasip2 guest that calls `webauthn-broker.assert(..)` once and
//! prints the resulting `credential-id` / `issued-at-ms` fields to
//! stdout.  Its ONLY job is to prove — in Phase 1 of the wasmtime
//! embedding plan — that a Rust host `impl Host` in
//! `webmachine-runtime` genuinely receives that WIT call.
//!
//! There is no crypto, no state, no error handling beyond flipping
//! `exit(1)` when the broker returns Err.  The runtime crate's
//! integration test compares stdout against the stub's hardcoded
//! reply and calls it a day.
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

fn main() {
    // Every field is guest-supplied but session-id / machine-id are
    // host-stamped per the WIT contract (see wit/webauthn-broker.wit
    // doc-comments).  Emit "" instead of plausible-looking ids to
    // reinforce that.
    let req = broker::AssertRequest {
        relying_party: "example.com".to_string(),
        challenge: "aGVsbG8".to_string(),
        origin: "https://example.com".to_string(),
        session_id: String::new(),
        machine_id: String::new(),
        purpose: Some("phase1-pathfinder".to_string()),
    };

    match broker::assert(&req) {
        Ok(a) => {
            // The runtime integration test greps stdout for these
            // exact prefixes — keep the format stable across Phase 2.
            println!("credential-id={}", a.credential_id);
            println!("issued-at-ms={}", a.issued_at_ms);
        }
        Err(e) => {
            eprintln!("broker error: {:?}", e);
            // std::process::exit(1) on wasip2 lowers to the
            // wasi:cli/exit.exit(Err(())) call, which the host
            // wasmtime-wasi impl converts to an `I32Exit(1)` trap.
            // The test asserts exit_code == 1 to confirm the
            // error-path wiring works.
            std::process::exit(1);
        }
    }
}
