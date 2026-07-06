//! Phase 1 integration tests — prove the `webauthn-broker.assert(..)`
//! WIT boundary is genuinely wired end to end.
//!
//! Two tests, deliberately paired:
//!
//! * `hello_broker_reaches_host_stub` — happy path.  Shows the guest
//!   reached the host, the host's stub reply survived the WIT
//!   round-trip, and both a string field and a `u64` field are
//!   intact.
//! * `broker_error_returns_nonzero_exit` — failure path.  Shows the
//!   WIT `result<_, broker-error>` is wired too — a broker that
//!   returns `Err(..)` produces exit 1 and no `credential-id=` line.
//!
//! Rationale for two tests: the happy path could pass while the
//! error variant is silently mis-encoded and traps on any real
//! failure.  Wiring both up front catches that class of bug now
//! rather than in Phase 2.

use std::sync::Arc;

use webmachine_runtime::{HardcodedStub, Runtime, StubBroker};
use webmachine_webauthn::broker::{AssertRequest, DelegatedAssertion, WebauthnError};

/// Absolute path is stamped in by `build.rs` after it rebuilds the
/// wasm32-wasip2 guest.  If build.rs failed, this `env!` fails at
/// compile time with a clear message from cargo.
const WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));

#[test]
fn hello_broker_reaches_host_stub() {
    let rt = Runtime::new().expect("build runtime");
    let run = rt
        .run_component(WASM, Arc::new(HardcodedStub))
        .expect("run toy guest against hardcoded stub");

    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);

    // (a) The Ok branch was taken — proves the import was actually
    // satisfied rather than trapped.
    assert_eq!(
        run.exit_code, 0,
        "exit_code=={} — guest hit its Err branch; stdout={:?} stderr={:?}",
        run.exit_code, stdout, stderr
    );
    // (b) The Rust stub's `credential_id: "hello"` crossed the WIT
    // boundary intact.
    assert!(
        stdout.contains("credential-id=hello"),
        "missing `credential-id=hello` line; stdout={:?}",
        stdout
    );
    // (c) The u64 field survived too — belt-and-suspenders that a
    // numeric field also went through the WIT record encoding.
    assert!(
        stdout.contains("issued-at-ms=42"),
        "missing `issued-at-ms=42` line; stdout={:?}",
        stdout
    );
}

/// Broker that always returns `UserDeclined` — an enum-only variant
/// so the mapping in `host.rs::map_webauthn_error` gets exercised.
struct DecliningBroker;

impl StubBroker for DecliningBroker {
    fn assert(&self, _req: &AssertRequest) -> Result<DelegatedAssertion, WebauthnError> {
        Err(WebauthnError::UserDeclined)
    }
}

#[test]
fn broker_error_returns_nonzero_exit() {
    let rt = Runtime::new().expect("build runtime");
    let run = rt
        .run_component(WASM, Arc::new(DecliningBroker))
        .expect("run toy guest against declining stub");

    let stdout = String::from_utf8_lossy(&run.stdout);

    // The guest hits its Err branch and calls `std::process::exit(1)`,
    // which the wasip2 std lowers to `wasi:cli/exit.exit(Err(()))`,
    // which our runtime converts back to exit_code 1.
    assert_eq!(
        run.exit_code, 1,
        "expected exit_code 1 from declining broker; got {} (stdout={:?})",
        run.exit_code, stdout
    );
    // No happy-path output.
    assert!(
        !stdout.contains("credential-id="),
        "expected no credential-id line on error path; got stdout={:?}",
        stdout
    );
}
