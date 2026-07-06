//! Phase 2 integration tests — 8 new tests + 2 ported Phase 1 tests.
//!
//! The Phase 1 tests (`hello_broker_reaches_host_stub`,
//! `broker_error_returns_nonzero_exit`) are preserved but their
//! broker fakes are updated to the async `HostWebauthnBroker` trait
//! and their invocations to the new `Runtime::run_batch`.
//!
//! The 8 new tests each prove a distinct property called out in the
//! Phase 2 design.  Each is documented above its test fn with the
//! property it pins.  The load-bearing one is
//! `pathfinder_devicekey_signature_verifies_through_wasm` — if the
//! ed25519 signature produced by the DeviceKey broker does not
//! verify after making a round trip through the wasm guest, Phase 2
//! is not shipped.
//!
//! Every test builds its own `Runtime` (they're cheap — an Engine +
//! Linker) rather than sharing one, so a panic in the panic-test
//! doesn't corrupt state a later test observes.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use async_trait::async_trait;
use base64::Engine as _;
use ed25519_dalek::Verifier;
use sha2::{Digest, Sha256};

use webmachine_runtime::{BatchInvocation, HostWebauthnBroker, Runtime};
use webmachine_types::capability::{
    CapabilityManifest, CredentialSource, WebauthnGrant, WebauthnMode,
};
use webmachine_webauthn::broker::{AssertRequest, DelegatedAssertion, WebauthnError};
use webmachine_webauthn::user_consent::DenyingUserConsentClient;
use webmachine_webauthn::{DeviceKeyBroker, MachineWebauthnBroker};

/// Absolute path is stamped in by `build.rs` after it rebuilds the
/// wasm32-wasip2 guest.  If build.rs failed, this `env!` fails at
/// compile time with a clear message from cargo.
const WASM: &[u8] = include_bytes!(env!("WEBAUTHN_HELLO_BROKER_WASM"));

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

fn manifest_with_devicekey(rp: &str, origin: &str) -> CapabilityManifest {
    let mut m = CapabilityManifest::default();
    m.webauthn.push(WebauthnGrant {
        relying_party: rp.into(),
        allowed_origins: vec![origin.into()],
        mode: WebauthnMode::DeviceKey,
        credential_source: CredentialSource::HostKeyFile { path: String::new() },
        requires_approval: false,
    });
    m
}

fn manifest_with_userconsent(rp: &str, origin: &str) -> CapabilityManifest {
    let mut m = CapabilityManifest::default();
    m.webauthn.push(WebauthnGrant {
        relying_party: rp.into(),
        allowed_origins: vec![origin.into()],
        mode: WebauthnMode::UserConsent,
        credential_source: CredentialSource::UserAuthenticator,
        requires_approval: true,
    });
    m
}

fn base64_no_pad_decode(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s.as_bytes())
        .expect("base64 decode")
}

// ---------------------------------------------------------------------------
// Phase 1 tests, ported to the async runtime + real broker trait
// ---------------------------------------------------------------------------

/// A test-only `HostWebauthnBroker` that always returns a fixed
/// canned assertion.  The Phase 1 "happy path" test uses this to
/// exercise the WIT record encoding without pulling in real crypto —
/// the load-bearing crypto flow is proved separately by
/// `pathfinder_devicekey_signature_verifies_through_wasm`.
struct HardcodedBroker;

#[async_trait]
impl HostWebauthnBroker for HardcodedBroker {
    async fn assert(
        &self,
        _req: &AssertRequest,
        _now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        Ok(DelegatedAssertion {
            credential_id: "hello".into(),
            signature: "AAAA".into(),
            client_data_json: "e30".into(),
            authenticator_data: "AAAA".into(),
            issued_at_ms: 42,
        })
    }
}

/// Ported from Phase 1 — proves the guest reaches the host, the
/// stubbed reply survives the WIT round-trip, and both a string and
/// a u64 field are intact.  Trivial adaptation to the async trait.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hello_broker_reaches_host_stub() {
    let rt = Runtime::new().expect("build runtime");
    let broker = Arc::new(HardcodedBroker);
    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1").with_caller_session_id("sess-1"),
        )
        .await
        .expect("run toy guest against hardcoded broker");

    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(
        run.exit_code, 0,
        "exit_code=={} — guest hit its Err branch; stdout={:?} stderr={:?}",
        run.exit_code, stdout, stderr
    );
    let kv = parse_kv(&stdout);
    assert_eq!(kv.get("credential-id").map(|s| s.as_str()), Some("hello"));
    assert_eq!(kv.get("issued-at-ms").map(|s| s.as_str()), Some("42"));
}

/// Ported from Phase 1 — a broker that always errors returns
/// exit_code == 1 through the guest, and the error tag reaches the
/// guest (checked via stdout because Phase 2's guest prints the tag
/// there rather than stderr).
struct DecliningBroker;

#[async_trait]
impl HostWebauthnBroker for DecliningBroker {
    async fn assert(
        &self,
        _req: &AssertRequest,
        _now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        Err(WebauthnError::UserDeclined)
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broker_error_returns_nonzero_exit() {
    let rt = Runtime::new().expect("build runtime");
    let broker = Arc::new(DecliningBroker);
    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1").with_caller_session_id("sess-1"),
        )
        .await
        .expect("run toy guest against declining broker");

    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(run.exit_code, 1, "expected 1, got {} (stdout={:?})", run.exit_code, stdout);
    assert!(!stdout.contains("credential-id="));
    let kv = parse_kv(&stdout);
    assert_eq!(
        kv.get("broker-error-kind").map(|s| s.as_str()),
        Some("user-declined"),
        "expected the WebauthnError::UserDeclined variant to reach the guest as `user-declined`"
    );
}

// ---------------------------------------------------------------------------
// Phase 2 new test 1: DeviceKey signature verifies through wasm.
// ---------------------------------------------------------------------------
//
// The load-bearing test.  Builds a real MachineWebauthnBroker with
// a DeviceKey grant for example.com.  The guest calls
// `broker.assert()`; the host stamps m-1/sess-1 into the request,
// dispatches through MachineWebauthnBroker -> DeviceKeyBroker, which
// signs (authenticatorData || SHA-256(clientDataJSON)) with an
// ed25519 key.  The assertion's base64url-encoded fields cross back
// through the WIT boundary and land in the guest, which prints them
// to stdout.  The test decodes them and re-runs the ed25519
// verifier.  If the signature doesn't verify, the wasm round-trip
// corrupted at least one of {signature, authenticator_data,
// client_data_json}.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pathfinder_devicekey_signature_verifies_through_wasm() {
    let rt = Runtime::new().expect("build runtime");
    let dir = tempfile::tempdir().expect("tempdir");
    let device_key = Arc::new(DeviceKeyBroker::new(dir.path()));
    let manifest = manifest_with_devicekey("example.com", "https://example.com");
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
        Arc::new(manifest),
        device_key.clone(),
        Arc::new(DenyingUserConsentClient),
    ));

    let now_ms = Arc::new(|| 1_720_000_000_000_u64);
    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_env("PATHFINDER_RELYING_PARTY", "example.com")
                .with_env("PATHFINDER_ORIGIN", "https://example.com")
                .with_env("PATHFINDER_CHALLENGE", "Y2hhbGxlbmdlLTMy")
                .with_now_ms(now_ms),
        )
        .await
        .expect("run devicekey pathfinder");

    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(
        run.exit_code, 0,
        "guest exited {}; stdout={:?} stderr={:?}",
        run.exit_code, stdout, stderr
    );
    let kv = parse_kv(&stdout);
    let signature_b64 = kv.get("signature").expect("signature field on stdout");
    let authenticator_data_b64 = kv
        .get("authenticator-data")
        .expect("authenticator-data field on stdout");
    let client_data_json_b64 = kv
        .get("client-data-json")
        .expect("client-data-json field on stdout");

    // Reconstruct the signed bytes exactly as a verifier would.
    let auth_data = base64_no_pad_decode(authenticator_data_b64);
    let client_data_json = base64_no_pad_decode(client_data_json_b64);
    let sig_bytes = base64_no_pad_decode(signature_b64);
    let mut to_verify = auth_data.clone();
    to_verify.extend_from_slice(&Sha256::digest(&client_data_json));

    let vk = device_key
        .verifying_key("m-1", "example.com")
        .expect("verifying key");
    let sig = ed25519_dalek::Signature::from_slice(&sig_bytes).expect("sig slice");
    vk.verify(&to_verify, &sig).expect(
        "ed25519 signature MUST verify after wasm round trip — this is the load-bearing property Phase 2 ships",
    );

    // Also confirm the injected clock made it through.
    assert_eq!(
        kv.get("issued-at-ms").map(|s| s.as_str()),
        Some("1720000000000")
    );
}

// ---------------------------------------------------------------------------
// Phase 2 new test 2: RP not in manifest -> error tag reaches guest.
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pathfinder_denies_relying_party_without_grant_through_wasm() {
    let rt = Runtime::new().expect("build runtime");
    let dir = tempfile::tempdir().expect("tempdir");
    let device_key = Arc::new(DeviceKeyBroker::new(dir.path()));
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
        // Empty manifest - no grants at all.
        Arc::new(CapabilityManifest::default()),
        device_key,
        Arc::new(DenyingUserConsentClient),
    ));

    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_env("PATHFINDER_RELYING_PARTY", "evil.example.com")
                .with_env("PATHFINDER_ORIGIN", "https://evil.example.com"),
        )
        .await
        .expect("run guest against empty-manifest broker");

    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(run.exit_code, 1, "expected exit 1, got {} (stdout={:?})", run.exit_code, stdout);
    let kv = parse_kv(&stdout);
    assert_eq!(
        kv.get("broker-error-kind").map(|s| s.as_str()),
        Some("relying-party-not-allowed"),
        "expected the WIT `relying-party-not-allowed` tag to reach the guest"
    );
    assert!(
        !stdout.contains("credential-id="),
        "no credential-id line on the error path"
    );
}

// ---------------------------------------------------------------------------
// Phase 2 new test 3: host stamps session-id and machine-id.
// ---------------------------------------------------------------------------
//
// A guest supplies "hostile" for both fields.  The Host impl on
// HostCtx OVERWRITES them with the caller-configured "sess-real" /
// "m-real" before dispatching to the broker.  We prove the
// overwrite happened by:
//   (a) inspecting the AssertRequest the recording broker actually
//       saw (session_id + machine_id fields), and
//   (b) confirming the DeviceKey credential ends up under
//       `store_root/m-real/...` — the DeviceKeyBroker keys by
//       machine_id, so a wrong stamping would create the credential
//       under `store_root/hostile/...` instead.

struct RecordingBroker {
    inner: Arc<dyn HostWebauthnBroker>,
    seen: Arc<std::sync::Mutex<Option<AssertRequest>>>,
}

#[async_trait]
impl HostWebauthnBroker for RecordingBroker {
    async fn assert(
        &self,
        req: &AssertRequest,
        now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        *self.seen.lock().unwrap() = Some(req.clone());
        self.inner.assert(req, now_ms).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pathfinder_host_stamps_session_and_machine_ids() {
    let rt = Runtime::new().expect("build runtime");
    let dir = tempfile::tempdir().expect("tempdir");
    let device_key = Arc::new(DeviceKeyBroker::new(dir.path()));
    let inner: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
        Arc::new(manifest_with_devicekey("example.com", "https://example.com")),
        device_key.clone(),
        Arc::new(DenyingUserConsentClient),
    ));
    let seen = Arc::new(std::sync::Mutex::new(None));
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(RecordingBroker {
        inner,
        seen: seen.clone(),
    });

    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-real")
                .with_caller_session_id("sess-real")
                .with_env("PATHFINDER_RELYING_PARTY", "example.com")
                .with_env("PATHFINDER_ORIGIN", "https://example.com")
                .with_env("PATHFINDER_CHALLENGE", "Y2hhbGxlbmdlLTMy")
                // Guest attempts to impersonate — host MUST discard.
                .with_env("PATHFINDER_SESSION_ID", "hostile")
                .with_env("PATHFINDER_MACHINE_ID", "hostile"),
        )
        .await
        .expect("run host-stamp pathfinder");

    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(
        run.exit_code, 0,
        "exit_code=={} (stdout={:?} stderr={:?})",
        run.exit_code, stdout, stderr
    );

    // (a) The AssertRequest the broker actually SAW has the
    // host-stamped values, not the guest-supplied "hostile" ones.
    let seen_req = seen.lock().unwrap().clone().expect("broker saw a request");
    assert_eq!(seen_req.session_id, "sess-real", "session_id was not host-stamped");
    assert_eq!(seen_req.machine_id, "m-real", "machine_id was not host-stamped");

    // (b) DeviceKey credential ends up under m-real, not hostile.
    let m_real_dir = dir.path().join("m-real");
    let hostile_dir = dir.path().join("hostile");
    assert!(m_real_dir.exists(), "expected credential under m-real");
    assert!(
        !hostile_dir.exists(),
        "credential must NOT be created under the guest-supplied `hostile` machine id"
    );
}

// ---------------------------------------------------------------------------
// Phase 2 new test 4: UserConsent + DenyingUserConsentClient -> NoLiveBrowser.
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pathfinder_userconsent_denying_stub_returns_no_live_browser() {
    let rt = Runtime::new().expect("build runtime");
    let dir = tempfile::tempdir().expect("tempdir");
    let device_key = Arc::new(DeviceKeyBroker::new(dir.path()));
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
        Arc::new(manifest_with_userconsent("example.com", "https://example.com")),
        device_key,
        Arc::new(DenyingUserConsentClient),
    ));

    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_env("PATHFINDER_RELYING_PARTY", "example.com")
                .with_env("PATHFINDER_ORIGIN", "https://example.com"),
        )
        .await
        .expect("run userconsent pathfinder");

    let stdout = String::from_utf8_lossy(&run.stdout);
    assert_eq!(run.exit_code, 1, "expected exit 1, got {}", run.exit_code);
    let kv = parse_kv(&stdout);
    assert_eq!(
        kv.get("broker-error-kind").map(|s| s.as_str()),
        Some("no-live-browser"),
        "UserConsent + DenyingUserConsentClient should surface as `no-live-browser` in the guest"
    );
}

// ---------------------------------------------------------------------------
// Phase 2 new test 5: async host actually yields.
// ---------------------------------------------------------------------------
//
// A broker whose `assert` sleeps for 100ms via `tokio::time::sleep`
// then returns a canned assertion.  Elapsed wall time on the outer
// call must be >= 100ms.  A misconfigured async: true bindgen would
// compile but block synchronously somewhere in the fiber stack and
// the sleep would still elapse (because the tokio runtime driving
// the outer test drives the whole future) — so this test also
// asserts that the run actually completes, which a fully-deadlocked
// mis-config would fail.

struct SleepyBroker(std::time::Duration);

#[async_trait]
impl HostWebauthnBroker for SleepyBroker {
    async fn assert(
        &self,
        _req: &AssertRequest,
        _now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        tokio::time::sleep(self.0).await;
        Ok(DelegatedAssertion {
            credential_id: "sleepy".into(),
            signature: "AAAA".into(),
            client_data_json: "e30".into(),
            authenticator_data: "AAAA".into(),
            issued_at_ms: 0,
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pathfinder_async_host_actually_yields() {
    let rt = Runtime::new().expect("build runtime");
    let broker: Arc<dyn HostWebauthnBroker> =
        Arc::new(SleepyBroker(std::time::Duration::from_millis(100)));

    let started = Instant::now();
    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1").with_caller_session_id("sess-1"),
        )
        .await
        .expect("sleepy broker call must resolve");
    let elapsed = started.elapsed();

    assert_eq!(run.exit_code, 0, "sleepy broker should still return Ok");
    assert!(
        elapsed >= std::time::Duration::from_millis(100),
        "expected the sleep to actually take >=100ms, got {:?}",
        elapsed
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    let kv = parse_kv(&stdout);
    assert_eq!(kv.get("credential-id").map(|s| s.as_str()), Some("sleepy"));
}

// ---------------------------------------------------------------------------
// Phase 2 new test 6: two concurrent calls share the engine.
// ---------------------------------------------------------------------------
//
// Spawn two tokio tasks calling `run_batch` on the SAME Runtime
// concurrently with different machine ids.  Both must complete and
// produce distinct DeviceKey credentials (different credential ids
// under their respective machine_id trees).  Proves the Send + Sync
// bounds on Runtime + broker Arc — a regression here breaks Phase
// 3's multi-cell execd.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pathfinder_two_concurrent_calls_share_engine() {
    let rt = Arc::new(Runtime::new().expect("build runtime"));
    let dir = tempfile::tempdir().expect("tempdir");
    let device_key = Arc::new(DeviceKeyBroker::new(dir.path()));
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
        Arc::new(manifest_with_devicekey("example.com", "https://example.com")),
        device_key,
        Arc::new(DenyingUserConsentClient),
    ));

    let call = |machine_id: String| {
        let rt = rt.clone();
        let broker = broker.clone();
        async move {
            rt.run_batch(
                WASM,
                BatchInvocation::new(broker, machine_id)
                    .with_caller_session_id("sess")
                    .with_env("PATHFINDER_RELYING_PARTY", "example.com")
                    .with_env("PATHFINDER_ORIGIN", "https://example.com")
                    .with_env("PATHFINDER_CHALLENGE", "Y2hhbGxlbmdlLTMy"),
            )
            .await
            .expect("run_batch")
        }
    };

    let (r1, r2) = tokio::join!(call("m-a".into()), call("m-b".into()));
    assert_eq!(r1.exit_code, 0);
    assert_eq!(r2.exit_code, 0);

    let s1 = String::from_utf8_lossy(&r1.stdout);
    let s2 = String::from_utf8_lossy(&r2.stdout);
    let kv1 = parse_kv(&s1);
    let kv2 = parse_kv(&s2);
    let c1 = kv1.get("credential-id").expect("cred1");
    let c2 = kv2.get("credential-id").expect("cred2");
    // Different machine_id -> different DeviceKey credential id.
    assert_ne!(
        c1, c2,
        "two concurrent runs with different machine_ids must yield distinct credentials"
    );
}

// ---------------------------------------------------------------------------
// Phase 2 new test 7: now_ms is injectable.
// ---------------------------------------------------------------------------
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pathfinder_now_ms_is_injectable() {
    let rt = Runtime::new().expect("build runtime");
    let dir = tempfile::tempdir().expect("tempdir");
    let device_key = Arc::new(DeviceKeyBroker::new(dir.path()));
    let broker: Arc<dyn HostWebauthnBroker> = Arc::new(MachineWebauthnBroker::new(
        Arc::new(manifest_with_devicekey("example.com", "https://example.com")),
        device_key,
        Arc::new(DenyingUserConsentClient),
    ));

    let calls = Arc::new(AtomicU64::new(0));
    let calls_clone = calls.clone();
    let now_ms = Arc::new(move || {
        calls_clone.fetch_add(1, Ordering::SeqCst);
        12345_u64
    });

    let run = rt
        .run_batch(
            WASM,
            BatchInvocation::new(broker, "m-1")
                .with_caller_session_id("sess-1")
                .with_env("PATHFINDER_RELYING_PARTY", "example.com")
                .with_env("PATHFINDER_ORIGIN", "https://example.com")
                .with_env("PATHFINDER_CHALLENGE", "Y2hhbGxlbmdlLTMy")
                .with_now_ms(now_ms),
        )
        .await
        .expect("run pathfinder with injected clock");

    assert_eq!(run.exit_code, 0);
    let kv = parse_kv(&String::from_utf8_lossy(&run.stdout));
    assert_eq!(
        kv.get("issued-at-ms").map(|s| s.as_str()),
        Some("12345"),
        "injected clock should determine issued_at_ms"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "clock closure should be invoked exactly once per broker.assert"
    );
}

// ---------------------------------------------------------------------------
// Phase 2 new test 8: broker panic traps the guest, engine survives.
// ---------------------------------------------------------------------------
//
// A broker whose assert() panics.  wasmtime 45's async execution
// wraps host futures in a fiber that turns panics into
// `wasmtime::Trap`s at the wasm boundary — the `run_batch` call
// returns an Err.  A subsequent `run_batch` on the SAME Runtime
// (same Engine + Linker) with a healthy broker must still succeed.
// This is groundwork for the Phase 3 isolation-policy discussion
// (memory: project_wasmtime_embedding_plan).

struct PanickingBroker;

#[async_trait]
impl HostWebauthnBroker for PanickingBroker {
    async fn assert(
        &self,
        _req: &AssertRequest,
        _now_ms: u64,
    ) -> Result<DelegatedAssertion, WebauthnError> {
        panic!("PanickingBroker: intentional panic to exercise wasmtime trap containment");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pathfinder_broker_panic_traps_but_engine_survives() {
    let rt = Runtime::new().expect("build runtime");
    let bad: Arc<dyn HostWebauthnBroker> = Arc::new(PanickingBroker);
    let panic_call = rt.run_batch(
        WASM,
        BatchInvocation::new(bad, "m-1").with_caller_session_id("sess-1"),
    );

    // We deliberately wrap the future in `catch_unwind` so a
    // panic that DOES propagate out of wasmtime (rather than being
    // trapped into an Err) doesn't tear down the whole test.  Either
    // outcome (Err(trap) OR caught panic) proves the isolation:
    // what MUST NOT happen is the second call below silently
    // succeeding because the panic went unnoticed.  Both branches
    // are load-bearing; we assert the good broker below to prove
    // survivability regardless of the trap flavor.
    let panic_result = futures::FutureExt::catch_unwind(
        std::panic::AssertUnwindSafe(panic_call),
    )
    .await;
    match panic_result {
        Ok(Ok(run)) => panic!(
            "panicking broker should NOT produce a successful run (got exit_code={})",
            run.exit_code
        ),
        Ok(Err(_wasmtime_err)) => {
            // wasmtime turned the host panic into a trap surfaced as
            // an Err — the well-behaved outcome.
        }
        Err(_panic_payload) => {
            // Panic bubbled out through the future; the outer
            // catch_unwind absorbed it.  Also fine — either flavor
            // proves the caller can recover.
        }
    }

    // Now: a healthy broker on the same Runtime must still work.
    let good: Arc<dyn HostWebauthnBroker> = Arc::new(HardcodedBroker);
    let ok = rt
        .run_batch(
            WASM,
            BatchInvocation::new(good, "m-2").with_caller_session_id("sess-2"),
        )
        .await
        .expect("healthy broker on the SAME engine must still work after a prior panic");
    assert_eq!(
        ok.exit_code, 0,
        "after a prior panic, a subsequent run_batch must still complete cleanly"
    );
    let kv = parse_kv(&String::from_utf8_lossy(&ok.stdout));
    assert_eq!(kv.get("credential-id").map(|s| s.as_str()), Some("hello"));
}
