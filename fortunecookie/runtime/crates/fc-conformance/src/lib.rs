//! FortuneCookie conformance runner — runtime-agnostic harness that
//! drives any FC implementation against a directory of golden fixtures.
//!
//! ## Fixture layout
//!
//! ```text
//! spec/conformance/fixtures/
//!   verify/
//!     allow.fc                    # canonical envelope bytes
//!     allow.expected.toml         # expected `ConformanceOutcome`
//!     allow.trust-store.toml      # optional trust-store side-car
//! ```
//!
//! Every fixture is two files: a `<name>.fc` envelope and a
//! `<name>.expected.toml` sibling that describes the outcome the fixture
//! author asserts the runtime should observe. An optional
//! `<name>.trust-store.toml` pins the `(principal, key)` pairs the
//! fixture treats as trusted; when absent, the loader constructs a
//! deterministic default keyed on the category name (see
//! [`TrustStoreSnapshot::for_category`]).
//!
//! ## Public surface
//!
//! * [`ConformanceRuntime`] — implement this trait on top of your
//!   verifier. The runner never touches the envelope bytes itself; the
//!   runtime under test does.
//! * [`load_fixtures`] — walk `spec/conformance/fixtures/<category>/`
//!   and produce one [`Fixture`] per `.fc` / `.expected.toml` pair.
//! * [`run_suite`] — drive a runtime through every fixture in a
//!   directory and return a [`SuiteReport`] carrying per-fixture pass /
//!   fail entries.
//!
//! The runner deliberately owns no wasmtime dependency: the reference
//! `fc-runtime-wasmtime-v48` integration lives in its own crate and adds
//! wasmtime as a dev-dep of that binding. Keeping the runner
//! wasmtime-free means CI can spin up alternate implementations
//! (interpreters, remote hosts, mocks) against the same fixture pack.
//!
//! ## Expected-outcome schema
//!
//! See the module-level docs on [`expected`] for the exact TOML shape.
//! At a glance:
//!
//! ```toml
//! # Case A: verification succeeded (executed to a decision).
//! [verification]
//! decision = "Allow"
//! trusted_signature_count = 1
//! verified_signature_count = 1
//!
//! [[verification.signatures]]
//! algorithm = "Ed25519"
//! principal_type = "did:web"
//! principal_value = "signer.example.com"
//! verified = true
//! trusted = true
//!
//! [[grants]]
//! interface = "wasi:filesystem/types@0.2.6"
//! operations = ["read", "stat"]
//! ```
//!
//! ```toml
//! # Case B: verification failed before execution.
//! [error]
//! kind = "NoTrustedSignature"
//! reason = "signer principal not in trust store"
//! ```

#![deny(missing_docs)]
#![forbid(unsafe_code)]

pub mod categories;

pub mod expected;
pub mod observed;

mod diff;
mod error;
mod loader;
mod runner;
mod trust_store;

pub use error::ConformanceError;
pub use expected::{
    ExpectedAttribute, ExpectedConstraint, ExpectedDelegation, ExpectedError, ExpectedExplanation,
    ExpectedGrant, ExpectedOutcome, ExpectedSignature, ExpectedVerification,
};
pub use loader::{load_fixtures, Fixture};
pub use observed::{
    AttributeObservation, AttributeValueObservation, ConformanceOutcome, ConstraintObservation,
    ConstraintValueObservation, DelegationObservation, ExplanationObservation, GrantObservation,
    OutcomeKind, SignatureObservation,
};
pub use runner::{run_suite, SuiteReport};
pub use trust_store::{TrustStoreEntry, TrustStoreSnapshot};

/// The seam a conformance-tested runtime implements.
///
/// The runner hands a runtime the envelope bytes, the `now` timestamp
/// the fixture was authored against, and the trust-store snapshot the
/// fixture asserts as ambient policy. The runtime returns a
/// [`ConformanceOutcome`] describing what it observed. The runner
/// compares that against the fixture's `<name>.expected.toml` and
/// records a pass or fail on the [`SuiteReport`].
///
/// Implementations MUST be side-effect-free — the runner may invoke
/// `verify` more than once for the same fixture (e.g. during
/// diagnostic re-runs).
///
/// Implementations MUST NOT panic on invalid input. Any envelope the
/// runtime rejects should surface as
/// [`OutcomeKind::Error`](observed::OutcomeKind::Error) with a stable
/// `kind` string (variant name of the runtime's error enum) plus a
/// human-readable `reason`.
pub trait ConformanceRuntime: Send + Sync {
    /// Verify `envelope` at wall-clock `now`, using `trust_store` as the
    /// ambient trust anchor set.
    fn verify(
        &self,
        envelope: &[u8],
        now: i64,
        trust_store: &TrustStoreSnapshot,
    ) -> ConformanceOutcome;
}
