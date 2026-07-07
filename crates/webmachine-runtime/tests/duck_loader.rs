//! Phase 4 Option B / Phase 2 integration tests — the end-to-end
//! proof that a guest can `LOAD` an extension through the embedded
//! runtime's `webmachine:duckdb/extension-loader@0.1.0` interface.
//!
//! Both tests spin up a `Runtime`, inject an `ExtensionCatalog` +
//! `ContentStore`, and drive the `duck-loader-hello` toy guest
//! (whose wasm is stamped in by `build.rs` under the
//! `DUCK_LOADER_HELLO_WASM` env var).  The tests observe the exit
//! code + stdout:
//!
//! * `exit_code == 0` — happy path; guest observed the audit-trail
//!   fields on the resource handle and the dispatch echo.  stdout
//!   carries `loaded-name=`, `loaded-digest=`, `dispatch-result=`.
//! * `exit_code == 1` — an error branch (load OR dispatch).  The
//!   test uses the stdout tag (`loader-error-kind=` for load-error,
//!   `dispatch-error-kind=` for dispatch-error) to disambiguate.
//!   Non-zero exit codes collapse to `1` in wasip2 std — see the
//!   guest's module doc-comment for the pinning.
//!
//! # Test 1: `happy_load_and_dispatch_reaches_extension`
//!
//! Injects a one-entry catalog (`aba` → sha256 of a hello-world
//! dummy component) and a matching content store.  The guest calls
//! `load("aba")` → succeeds; `dispatch("hello", b"world")` → echo
//! returns `b"world"`.  Test asserts exit 0 and stdout carries the
//! expected `loaded-name`, `loaded-digest`, `dispatch-result`
//! lines.
//!
//! # Test 2: `unknown_extension_returns_typed_error`
//!
//! Injects the SAME shape (catalog + store both wired) but the
//! guest asks for `EXT_NAME=nonexistent`.  The host returns
//! `LoaderError::UnknownExtension` which the guest reports as
//! `loader-error-kind=unknown-extension` and exits with `3`.  Test
//! asserts the exit code AND the stdout tag — the exit code alone
//! could be triggered by any load-error path; the tag confirms it
//! was specifically `unknown-extension`.

#![allow(clippy::unwrap_used, clippy::expect_used)] // ok in tests

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;

use webmachine_duck_extensions::{
    catalog::{ContractDecl, ExtensionEntry},
    ContentDigest, ContentStore, ExtensionCatalog, StoreError,
};
use webmachine_runtime::{
    BatchInvocation, HostWebauthnBroker, MachineWebauthnBroker, Runtime,
};
use webmachine_types::capability::CapabilityManifest;
use webmachine_webauthn::broker::{AssertRequest, DelegatedAssertion, WebauthnError};
use webmachine_webauthn::user_consent::DenyingUserConsentClient;
use webmachine_webauthn::DeviceKeyBroker;

/// Absolute path is stamped in by `build.rs` after it rebuilds the
/// wasm32-wasip2 guest.  If build.rs failed, this `env!` fails at
/// compile time with a clear message from cargo.
const WASM: &[u8] = include_bytes!(env!("DUCK_LOADER_HELLO_WASM"));

// ---------------------------------------------------------------------------
// Test helpers
// ---------------------------------------------------------------------------

fn parse_kv(stdout: &str) -> HashMap<String, String> {
    stdout
        .lines()
        .filter_map(|line| line.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// A `HostWebauthnBroker` stub — the extension-loader tests don't
/// exercise the broker, but `BatchInvocation::new` requires one.  We
/// build a real `MachineWebauthnBroker` off an empty manifest +
/// tempdir'd DeviceKey store; the guest never calls it, so nothing
/// touches the disk.
fn null_broker() -> (Arc<dyn HostWebauthnBroker>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let device_key = Arc::new(DeviceKeyBroker::new(dir.path()));
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
        Arc::new(CapabilityManifest::default()),
        device_key,
        Arc::new(DenyingUserConsentClient),
    ));
    // Silence a dead-code warning on the never-used variant below.
    let _ = std::marker::PhantomData::<PanickyBroker>;
    (broker, dir)
}

/// A broker whose `assert` panics if called — used to prove the
/// guest never triggers a webauthn broker call along the loader
/// path.  Not currently constructed; kept behind an unused import
/// so a future test can flip on the assertion without churn.
#[allow(dead_code)]
struct PanickyBroker;

#[async_trait]
impl HostWebauthnBroker for PanickyBroker {
    async fn assert(
        &self,
        _req: &AssertRequest,
        _now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        panic!(
            "PanickyBroker: the extension-loader tests should never reach a webauthn broker call"
        );
    }
}

/// A minimal wasm-component that imports `duckdb:extension/runtime
/// @2.0.0` and does nothing else.  Passes
/// `webmachine-duck-extensions::verify_contract` at host-major 2 /
/// host-minor 0.  The dispatch path echoes the guest's args back
/// verbatim (Phase 2's documented deviation), so no exports are
/// needed.
fn hello_extension_wasm() -> Vec<u8> {
    let wat_source = r#"
        (component
          (import "duckdb:extension/runtime@2.0.0" (instance
            (export "noop" (func))
          ))
        )
    "#;
    wat::parse_str(wat_source).expect("assemble hello-extension component from WAT")
}

/// Fake digest — we don't hash the wasm bytes; the store just needs
/// SOME digest string to key on, and the loader passes the catalog
/// entry's digest to `ContentStore::get_bytes` verbatim.  The
/// runtime does not itself re-verify the sha256 against the bytes
/// (that's a Phase 6 concern per the design source).
const FAKE_DIGEST: &str =
    "sha256:d3adbeefd3adbeefd3adbeefd3adbeefd3adbeefd3adbeefd3adbeefd3adbeef";

fn catalog_with_aba() -> ExtensionCatalog {
    let mut cat = ExtensionCatalog {
        version: None,
        contract: ContractDecl {
            package: Some("duckdb:extension".to_string()),
            major: Some(2),
            minor: None,
        },
        entries: HashMap::new(),
    };
    cat.entries.insert(
        "aba".to_string(),
        ExtensionEntry {
            digest: ContentDigest(FAKE_DIGEST.to_string()),
            contract_major: Some(2),
            kind: Some("scalar".to_string()),
            functions: vec![],
            proof: None,
        },
    );
    cat
}

/// In-memory `ContentStore` for tests — keyed by digest string.
#[derive(Default, Clone)]
struct MockStore(Arc<std::sync::Mutex<HashMap<String, Vec<u8>>>>);

impl MockStore {
    fn insert(&self, digest: &str, bytes: Vec<u8>) {
        self.0
            .lock()
            .expect("MockStore lock")
            .insert(digest.to_string(), bytes);
    }
}

#[async_trait]
impl ContentStore for MockStore {
    async fn get_bytes(&self, digest: &ContentDigest) -> Result<Vec<u8>, StoreError> {
        self.0
            .lock()
            .expect("MockStore lock")
            .get(digest.as_str())
            .cloned()
            .ok_or_else(|| StoreError::NotFound {
                digest: digest.as_str().to_owned(),
            })
    }
}

// ---------------------------------------------------------------------------
// Test 1: happy load + dispatch reaches through the WIT boundary.
// ---------------------------------------------------------------------------

/// The load-bearing test for Phase 4 Option B / Phase 2: proves the
/// guest calls `load("aba")`, gets a resource handle back, reads
/// `name()` + `digest()` off it, and observes the `dispatch()` echo.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn happy_load_and_dispatch_reaches_extension() {
    let rt = Runtime::new().expect("build runtime");
    let (broker, _dir) = null_broker();

    let catalog = Arc::new(catalog_with_aba());
    let store = Arc::new(MockStore::default());
    store.insert(FAKE_DIGEST, hello_extension_wasm());

    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_env("EXT_NAME", "aba")
                .with_env("EXT_ARGS", "world")
                .with_extension_loader(catalog, store),
        )
        .await
        .expect("run duck-loader-hello against wired loader");

    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(
        run.exit_code, 0,
        "exit_code=={} — happy path should exit 0; stdout={:?} stderr={:?}",
        run.exit_code, stdout, stderr
    );

    let kv = parse_kv(&stdout);
    assert_eq!(
        kv.get("loaded-name").map(String::as_str),
        Some("aba"),
        "loaded-name should carry the requested extension name; stdout={:?}",
        stdout
    );
    assert_eq!(
        kv.get("loaded-digest").map(String::as_str),
        Some(FAKE_DIGEST),
        "loaded-digest should carry the catalog digest verbatim; stdout={:?}",
        stdout
    );
    assert_eq!(
        kv.get("dispatch-result").map(String::as_str),
        Some("world"),
        "dispatch(hello, b\"world\") should echo `world` back; stdout={:?}",
        stdout
    );
}

// ---------------------------------------------------------------------------
// Test 2: unknown extension surfaces as a typed WIT loader-error.
// ---------------------------------------------------------------------------

/// A wired-up loader (catalog + store both `Some`) that just doesn't
/// know about `nonexistent`.  The host returns
/// `LoaderError::UnknownExtension`; the guest reports
/// `loader-error-kind=unknown-extension` and exits with `1`.
///
/// We assert BOTH the exit code AND the stdout tag: the exit code
/// tells us the guest took an error branch (rather than the happy
/// path); the tag confirms it was specifically `unknown-extension`
/// (not, e.g., `policy-denied`, which would fire if the catalog
/// were absent).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_extension_returns_typed_error() {
    let rt = Runtime::new().expect("build runtime");
    let (broker, _dir) = null_broker();

    let catalog = Arc::new(catalog_with_aba());
    let store = Arc::new(MockStore::default());
    store.insert(FAKE_DIGEST, hello_extension_wasm());

    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_env("EXT_NAME", "nonexistent")
                .with_env("EXT_ARGS", "world")
                .with_extension_loader(catalog, store),
        )
        .await
        .expect("run duck-loader-hello with unknown extension name");

    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(
        run.exit_code, 1,
        "unknown extension should exit 1 (any non-zero exit(n) \
         collapses to 1 under wasip2 std); stdout={:?} stderr={:?}",
        stdout, stderr
    );

    let kv = parse_kv(&stdout);
    assert_eq!(
        kv.get("loader-error-kind").map(String::as_str),
        Some("unknown-extension"),
        "expected LoaderError::UnknownExtension to reach the guest as \
         `unknown-extension`; stdout={:?}",
        stdout
    );
    // Belt-and-suspenders: the loader should NOT have handed back a
    // resource handle, so the guest should NOT have printed
    // loaded-name / loaded-digest / dispatch-result.
    assert!(
        !stdout.contains("loaded-name="),
        "no resource-side fields should be printed on the load-error \
         path; stdout={:?}",
        stdout
    );
}

// ---------------------------------------------------------------------------
// Belt-and-suspenders test 3 (not counted in the two required tests but
// covers the PolicyDenied fallback): a Runtime whose BatchInvocation
// does NOT wire an extension_catalog / content_store returns
// PolicyDenied for every load, per the task-brief default.
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unwired_loader_returns_policy_denied() {
    let rt = Runtime::new().expect("build runtime");
    let (broker, _dir) = null_broker();

    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_env("EXT_NAME", "aba")
                // Deliberately NO with_extension_loader().
                .with_env("EXT_ARGS", "world"),
        )
        .await
        .expect("run duck-loader-hello against unwired loader");

    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(
        run.exit_code, 1,
        "unwired loader should exit 1 (LoaderError from load(), \
         wasip2 std collapses to 1); stdout={:?}",
        stdout
    );
    let kv = parse_kv(&stdout);
    assert_eq!(
        kv.get("loader-error-kind").map(String::as_str),
        Some("policy-denied"),
        "unwired loader should surface as `policy-denied`; stdout={:?}",
        stdout
    );
}
