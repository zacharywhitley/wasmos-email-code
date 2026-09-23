//! FC-0015 § Migration path — integration test.
//!
//! Wave 5 shipped `Broker` impls on
//! [`fc_broker_fs::RestrictedDirectory`],
//! [`fc_broker_http::RestrictedOutgoingHandler`], and
//! [`fc_broker_attenuation::AttenuationBroker`], plus the
//! [`fc_broker_registry::BrokerRegistry`] index itself. This test wires
//! all three into a single registry, threads the registry into a
//! [`WasmtimeExecutor`], and asserts:
//!
//! 1. [`WasmtimeExecutor::broker_registry`] returns the exact
//!    [`Arc<BrokerRegistry>`] the executor was configured with — the
//!    executor stores the registry, it does not clone or rebuild it.
//! 2. Every interface-id the wave-5 broker crates advertise resolves
//!    through [`BrokerRegistry::get_or_error`] to the concrete broker
//!    registered under it. The resolved brokers are pointer-identical
//!    to the ones we registered; the registry does not clone the
//!    underlying broker value.
//! 3. `known_interfaces()` matches the canonically-sorted vector of the
//!    three interfaces, so a runtime-start-up log line naming every
//!    registered interface (FC-0015 § Migration step 4) has a stable
//!    ordering.
//! 4. An unknown interface-id surfaces as
//!    [`RegistryError::UnknownInterface`] with the sorted `known` list
//!    embedded — the diagnostic FC-0015 promises for "unknown broker"
//!    lookups.
//!
//! The test lives in `tests/` so it compiles against
//! [`fc_runtime_wasmtime`] and the three broker crates *from the
//! outside*, the same way a real embedder pulls them in. That catches
//! Cargo dependency-graph regressions the crate's internal tests
//! cannot see.
//!
//! Rationale for keeping the check to lookup identity (no guest
//! invocation): FC-0015 explicitly leaves guest-visible
//! `known_interfaces()` reflection out of scope for this wave. The
//! executor's job right now is to *thread* the registry through; a
//! future wave will route dynamic-acquisition Host impls through it.
//! Asserting the round-trip here — construct → register → executor →
//! host state → lookup — is the load-bearing invariant embedders need
//! today.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use fc_artifact::component_id;
use fc_broker::{
    Constraint, EffectiveGrant, GrantProvenance, InterfaceId, SignerRef, COOKIE_ID_LEN,
};
use fc_broker_attenuation::{
    AttenuationBroker, GrantSpec, ATTENUATION_BROKER_INTERFACE, GRANT_METADATA_KEY,
};
use fc_broker_fs::{
    RestrictedDirectory, CONSTRAINT_ROOT, DESCRIPTOR_RESOURCE, WASI_FILESYSTEM_TYPES,
};
use fc_broker_http::{
    RestrictedOutgoingHandler, CONSTRAINT_AUTHORITIES, CONSTRAINT_METHODS,
    OUTGOING_HANDLER_RESOURCE, WASI_HTTP_TYPES,
};
use fc_broker_registry::{Broker, BrokerRegistry, RegistryError};
use fc_manifest::{ComponentRole, Manifest, Principal, MANIFEST_VERSION};
use fc_runtime_wasmtime_v48::WasmtimeExecutor;
use fc_signer_software::Ed25519Signer;
use fc_testing::{build_signed_envelope, ManifestBuilder, StubSigner};
use fc_verify::{MemoryParentSource, Verification, Verifier};
use tracing::field::{Field, Visit};
use tracing::Level;
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::Layer;

// ---------------------------------------------------------------------------
// Constants — pinned so the test is deterministic across runs.
// ---------------------------------------------------------------------------

const NOW: i64 = 1_800_000_000;
const YEAR_2100: i64 = 4_102_444_800;
const PARENT_SIGNER_SEED: [u8; 32] = [0xAA; 32];
const CHILD_SIGNER_SEED: [u8; 32] = [0xBB; 32];

// ---------------------------------------------------------------------------
// Canonical interface-ids each concrete broker owns. These MUST render
// as the `&str` constants each broker crate publishes; the assertion
// inside the main test double-checks the round-trip.
// ---------------------------------------------------------------------------

fn iface_fs() -> InterfaceId {
    InterfaceId::new("wasi", "filesystem", "types", "0.2.6")
}

fn iface_http() -> InterfaceId {
    InterfaceId::new("wasi", "http", "types", "0.2.6")
}

fn iface_attenuation() -> InterfaceId {
    InterfaceId::new("fortunecookie", "broker", "attenuation-broker", "0.1.0")
}

fn provenance() -> GrantProvenance {
    GrantProvenance {
        cookie_id: [0x21; COOKIE_ID_LEN],
        signers: vec![SignerRef::new("did:web", "auth.example.com")],
        delegation_chain: None,
        issued_at: 1_700_000_000,
    }
}

// ---------------------------------------------------------------------------
// Fixture builders — one per broker crate, mirroring the shape
// `fc-broker-registry`'s own concrete-broker integration test uses.
// ---------------------------------------------------------------------------

/// Materialise a real [`RestrictedDirectory`] against a tempdir grant.
///
/// The tempdir handle is returned alongside the broker so the caller
/// keeps it alive for the duration of the test — dropping it would
/// invalidate the canonicalised root the broker holds.
fn make_fs_broker() -> (Arc<RestrictedDirectory>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir for fs broker");
    let grant = EffectiveGrant {
        interface: iface_fs(),
        resource: Some(DESCRIPTOR_RESOURCE.into()),
        operations: vec!["read".into(), "stat".into()],
        constraints: vec![Constraint::StringValue(
            CONSTRAINT_ROOT.into(),
            dir.path().to_string_lossy().into_owned(),
        )],
        expires_at: None,
        provenance: provenance(),
        capability_ref: None,
    };
    let broker = RestrictedDirectory::materialise(&grant, 0).expect("fs broker materialise");
    (Arc::new(broker), dir)
}

/// Materialise a real [`RestrictedOutgoingHandler`] against a minimal
/// authority + method allowlist. No transport is ever invoked because
/// the test only exercises registry lookup.
fn make_http_broker() -> Arc<RestrictedOutgoingHandler> {
    let grant = EffectiveGrant {
        interface: iface_http(),
        resource: Some(OUTGOING_HANDLER_RESOURCE.into()),
        operations: vec!["send".into()],
        constraints: vec![
            Constraint::ListStringValue(
                CONSTRAINT_AUTHORITIES.into(),
                vec!["api.example.com:443".into()],
            ),
            Constraint::ListStringValue(CONSTRAINT_METHODS.into(), vec!["GET".into()]),
        ],
        expires_at: None,
        provenance: provenance(),
        capability_ref: None,
    };
    let handler =
        RestrictedOutgoingHandler::materialise(&grant, 0).expect("http broker materialise");
    Arc::new(handler)
}

/// Construct a real [`AttenuationBroker`] with a `MemoryParentSource`-
/// backed verifier and a software-backed child signer.
///
/// The broker is registered by identity; the test never invokes
/// `attenuate`, but a real broker instance is essential so a future
/// change to the trait's `Send + Sync + 'static` bound trips a compile
/// error here instead of at the runtime call site.
fn make_attenuation_broker() -> Arc<AttenuationBroker> {
    let parent_signer_principal = Principal::did_web("parent.signer.example.com");
    let child_signer_principal = Principal::did_web("child.signer.example.com");
    let parent_signer =
        Ed25519Signer::from_seed(PARENT_SIGNER_SEED, parent_signer_principal.clone());
    let child_signer = Ed25519Signer::from_seed(CHILD_SIGNER_SEED, child_signer_principal.clone());

    // Mint a parent envelope carrying a well-formed grant surface so a
    // future `attenuate` call would have something to narrow. Nothing
    // in this test signs or verifies through the broker — this is
    // scaffolding so a real `AttenuationBroker` can be constructed at
    // all.
    let parent_grant = GrantSpec {
        interface: iface_fs(),
        resource: Some("descriptor".into()),
        operations: vec!["read".into(), "stat".into()],
        constraints: vec![Constraint::StringValue(
            fc_broker_attenuation::ROOT_KEY.into(),
            "/allowed".into(),
        )],
        expires_at: Some(YEAR_2100),
        capability_binding: None,
        evidence_bounds: fc_broker_attenuation::EvidenceBoundsSet::empty(),
    };
    let parent_manifest = ManifestBuilder::new(Principal::did_web("parent.issuer.example.com"))
        .issued(0)
        .expires(YEAR_2100)
        .embed(
            "scope",
            ComponentRole::Verify,
            b"parent-scope-marker".to_vec(),
        )
        .verify_order(vec!["scope".into()])
        .metadata(GRANT_METADATA_KEY, parent_grant.to_metadata())
        .build();
    let mut bag: BTreeMap<[u8; 32], Vec<u8>> = BTreeMap::new();
    bag.insert(
        component_id(b"parent-scope-marker"),
        b"parent-scope-marker".to_vec(),
    );
    let parent_env =
        fc_issuer::issue(&parent_manifest, &bag, &parent_signer).expect("parent issue");

    let mut source = MemoryParentSource::new();
    source.insert(parent_env);
    let verifier = Verifier::builder()
        .trusted_signer_key(parent_signer_principal, parent_signer.public_key())
        .parent_source(Arc::new(source))
        .now(NOW)
        .build()
        .expect("verifier build");
    Arc::new(AttenuationBroker::new(
        verifier,
        Box::new(child_signer),
        child_signer_principal,
        NOW,
    ))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn wasmtime_executor_threads_broker_registry_into_store_host_state() {
    // Sanity: the string constants each crate exports round-trip
    // through `InterfaceId::canonical`, matching the keys the registry
    // stores under. If either side drifts the lookups below would fail
    // for the wrong reason.
    assert_eq!(iface_fs().canonical(), WASI_FILESYSTEM_TYPES);
    assert_eq!(iface_http().canonical(), WASI_HTTP_TYPES);
    assert_eq!(
        iface_attenuation().canonical(),
        ATTENUATION_BROKER_INTERFACE
    );

    let (fs, _tempdir) = make_fs_broker();
    let http = make_http_broker();
    let attenuation = make_attenuation_broker();

    // Build the registry the same way FC-0015 § Migration step 1
    // describes — one registration per broker under its declared
    // `interface_id()`.
    let mut registry = BrokerRegistry::new();
    registry
        .register(fs.clone())
        .expect("register RestrictedDirectory under wasi:filesystem/types@0.2.6");
    registry
        .register(http.clone())
        .expect("register RestrictedOutgoingHandler under wasi:http/types@0.2.6");
    registry
        .register(attenuation.clone())
        .expect("register AttenuationBroker under fortunecookie:broker/attenuation-broker@0.1.0");

    // Wrap in Arc per FC-0015 § Migration step 2 and thread through
    // the executor.
    let registry: Arc<BrokerRegistry> = Arc::new(registry);
    let executor = WasmtimeExecutor::new()
        .expect("engine")
        .with_broker_registry(Arc::clone(&registry));

    // The executor stores the exact Arc we handed it — no defensive
    // clone, no rebuild. Pointer equality is load-bearing here: it
    // proves a future embedder can share ONE registry across many
    // executors and observe it consistently through
    // `WasmtimeExecutor::broker_registry`.
    assert!(
        Arc::ptr_eq(executor.broker_registry(), &registry),
        "executor must retain the exact Arc<BrokerRegistry> handed to \
         with_broker_registry — pointer equality broke, meaning the \
         executor rebuilt or cloned the registry somewhere",
    );

    // FC-0015 § Migration step 3 — every registered interface must
    // resolve through get_or_error to the concrete broker we
    // registered. Pointer equality proves the registry hands back
    // the concrete broker we handed in and does not clone the
    // underlying value.
    let fs_looked_up = registry
        .get_or_error(&iface_fs())
        .expect("fs broker registered");
    assert_eq!(fs_looked_up.interface_id(), &iface_fs());
    let fs_dyn: Arc<dyn Broker> = fs.clone();
    assert!(
        Arc::ptr_eq(&fs_looked_up, &fs_dyn),
        "get_or_error must return the same Arc that was registered",
    );

    let http_looked_up = registry
        .get_or_error(&iface_http())
        .expect("http broker registered");
    assert_eq!(http_looked_up.interface_id(), &iface_http());
    let http_dyn: Arc<dyn Broker> = http.clone();
    assert!(
        Arc::ptr_eq(&http_looked_up, &http_dyn),
        "get_or_error must return the same Arc that was registered",
    );

    let att_looked_up = registry
        .get_or_error(&iface_attenuation())
        .expect("attenuation broker registered");
    assert_eq!(att_looked_up.interface_id(), &iface_attenuation());
    let att_dyn: Arc<dyn Broker> = attenuation.clone();
    assert!(
        Arc::ptr_eq(&att_looked_up, &att_dyn),
        "get_or_error must return the same Arc that was registered",
    );

    // known_interfaces is sorted by canonical form (FC-0015 § Migration
    // step 4). Canonical strings sort in this order:
    //   "fortunecookie:broker/attenuation-broker@0.1.0"
    //   "wasi:filesystem/types@0.2.6"
    //   "wasi:http/types@0.2.6"
    // ('f' < 'w', and within 'wasi:' 'filesystem' < 'http').
    let known = executor.broker_registry().known_interfaces();
    assert_eq!(
        known,
        vec![iface_attenuation(), iface_fs(), iface_http()],
        "executor.broker_registry().known_interfaces() must be sorted \
         by canonical form so a runtime start-up log line naming every \
         wired-up interface has a stable ordering",
    );

    // Unknown lookups surface as UnknownInterface with the sorted
    // `known` list embedded — the diagnostic FC-0015 promises for
    // "unknown broker" lookups. `wasi:clocks/wall-clock@0.2.6` was
    // never registered.
    let missing = InterfaceId::new("wasi", "clocks", "wall-clock", "0.2.6");
    // `Arc<dyn Broker>` does not implement `Debug`, so we cannot use
    // `expect_err` (it would print the `Ok` value on failure). Match
    // directly on the `Result` instead.
    let result = executor.broker_registry().get_or_error(&missing);
    match result {
        Ok(_) => panic!(
            "wasi:clocks/wall-clock was never registered but get_or_error \
             succeeded — the executor's registry must NOT invent brokers",
        ),
        Err(RegistryError::UnknownInterface { requested, known }) => {
            assert_eq!(requested, missing);
            assert_eq!(
                known,
                vec![iface_attenuation(), iface_fs(), iface_http()],
                "UnknownInterface.known must list every registered \
                 interface in canonical sort order",
            );
        }
        Err(other) => panic!("expected UnknownInterface, got {other:?}"),
    }
}

#[test]
fn wasmtime_executor_defaults_to_empty_broker_registry() {
    // FC-0015 § Migration path is opt-in: an executor built without
    // `with_broker_registry` still exposes a valid registry handle —
    // an empty one. This guards against a future refactor accidentally
    // leaving `broker_registry` uninitialised or Option-wrapped.
    let executor = WasmtimeExecutor::new().expect("engine");
    assert!(
        executor.broker_registry().known_interfaces().is_empty(),
        "a fresh executor MUST expose an empty BrokerRegistry, not None",
    );

    // And an empty registry surfaces every lookup as UnknownInterface
    // with an empty `known` list — the diagnostic FC-0015 promises
    // even when no broker has been wired up yet.
    let iface = iface_fs();
    match executor.broker_registry().get_or_error(&iface) {
        Ok(_) => panic!("empty registry must not return a broker"),
        Err(RegistryError::UnknownInterface { requested, known }) => {
            assert_eq!(requested, iface);
            assert!(known.is_empty());
        }
        Err(other) => panic!("expected UnknownInterface, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// FC-0015 § Migration path step 4 — start-up log line.
//
// The executor emits exactly one `tracing::info!` event on the
// `fc.registry` target at the top of each `execute()` when the
// configured `BrokerRegistry` is non-empty. The message names every
// registered interface-id in canonical sort order so operators wiring
// this into their own subscriber see a deterministic roster line.
// These two tests capture events into a shared `Vec<String>` via a
// custom `tracing_subscriber::Layer` and assert:
//
//   * With brokers registered, exactly one captured line matches the
//     expected canonical rendering (interfaces sorted, count matching
//     the registry size).
//   * With no brokers registered, no such line appears. The
//     non-empty-registry branch is intentionally gated so runs that
//     never wired a broker up stay quiet.
// ---------------------------------------------------------------------------

/// Custom `tracing_subscriber::Layer` that stashes every info-level
/// event on the `fc.registry` target into a shared `Vec<String>`.
///
/// The layer records only the event's `message` field — the fully
/// formatted string produced by the `tracing::info!("...{}...", ...)`
/// invocation. Other structured fields (`count = ...`,
/// `interfaces = ...`) are ignored so the assertion tests the exact
/// text an operator would see through a `fmt::Layer` or any
/// upstream log sink.
struct CaptureLayer {
    lines: Arc<Mutex<Vec<String>>>,
}

impl<S: tracing::Subscriber> Layer<S> for CaptureLayer {
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        // Only capture info-level `fc.registry`-target events. Any
        // other event (from unrelated crates or trace-level bring-up
        // noise) is ignored so the captured list is a straight
        // record of what FC-0015 § Migration step 4 promised.
        let meta = event.metadata();
        if meta.target() != "fc.registry" || *meta.level() != Level::INFO {
            return;
        }
        let mut visitor = MessageVisitor::default();
        event.record(&mut visitor);
        if let Some(message) = visitor.message {
            self.lines.lock().expect("mutex poisoned").push(message);
        }
    }
}

/// Field visitor that extracts the `message` field's rendered text.
///
/// `tracing::info!("literal {}", x)` records the formatted message as
/// a field named `"message"` whose value is captured by
/// [`Visit::record_debug`] against the `Arguments` result. The debug
/// form of `Arguments` writes the display form (i.e. the formatted
/// message text), so `format!("{:?}", value)` recovers the exact
/// message an `fmt::Layer` would print.
#[derive(Default)]
struct MessageVisitor {
    message: Option<String>,
}

impl Visit for MessageVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = Some(format!("{value:?}"));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = Some(value.to_string());
        }
    }
}

/// Test-signer identity — matches the FC-0004 verifier fixture the
/// crate's own `src/tests.rs` uses so this file can build minimal
/// `Verification`s without duplicating any manifest plumbing.
fn empty_manifest_verification() -> Verification {
    let signer = StubSigner::ed25519(Principal::did_web("signer.example.com"));
    let manifest = Manifest {
        version: MANIFEST_VERSION,
        issuer: Principal::did_web("auth.example.com"),
        issued: NOW,
        not_before: None,
        expires: Some(NOW + 3600),
        nonce: None,
        components: Vec::new(),
        graph: None,
        delegation: None,
        metadata: BTreeMap::new(),
        delegation_constraints: BTreeMap::new(),
        static_grants: None,
        security_model_id: None,
    };
    let (envelope_bytes, _) =
        build_signed_envelope(&manifest, BTreeMap::new(), &signer).expect("issue");
    let verifier = Verifier::builder()
        .trusted_signer(Principal::did_web("signer.example.com"))
        .now(NOW + 100)
        .build()
        .expect("verifier build");
    verifier.verify(&envelope_bytes).expect("verify")
}

/// Install a fresh [`CaptureLayer`]-backed subscriber for the current
/// thread, call `f`, and return every captured `fc.registry` message
/// in the order it was emitted.
///
/// The subscriber is set via [`tracing::subscriber::with_default`] so
/// it's scoped to `f` and its child calls on this thread; parallel
/// tests are isolated even if they run concurrently under the default
/// cargo-test harness.
fn capture_registry_events(f: impl FnOnce()) -> Vec<String> {
    let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let layer = CaptureLayer {
        lines: Arc::clone(&lines),
    };
    let subscriber = tracing_subscriber::registry().with(layer);
    tracing::subscriber::with_default(subscriber, f);
    let captured = lines.lock().expect("mutex poisoned").clone();
    captured
}

#[test]
fn execute_emits_fc_registry_line_with_sorted_interfaces() {
    // Two concrete brokers register under distinct interface-ids —
    // matches the "or whatever the actual sorted set is" allowance in
    // the task description. The sort is canonical, so `wasi:filesystem`
    // sorts before `wasi:http` inside the `wasi:` namespace and the
    // resulting line lists them in that order.
    let (fs, _tempdir) = make_fs_broker();
    let http = make_http_broker();

    let mut registry = BrokerRegistry::new();
    registry.register(fs.clone()).expect("register fs broker");
    registry
        .register(http.clone())
        .expect("register http broker");
    let registry: Arc<BrokerRegistry> = Arc::new(registry);

    let expected = format!(
        "fc.registry: 2 broker(s) registered: [{}, {}]",
        WASI_FILESYSTEM_TYPES, WASI_HTTP_TYPES,
    );

    let captured = capture_registry_events(|| {
        let executor = WasmtimeExecutor::new()
            .expect("engine")
            .with_broker_registry(Arc::clone(&registry));
        let ver = empty_manifest_verification();
        let _ = executor.execute(&ver).expect("execute");
    });

    // The assertion checks BOTH conditions in one pass so a future
    // regression that emits the line twice, once per verify, or with a
    // different interface set surfaces cleanly.
    let hits: Vec<&String> = captured.iter().filter(|line| **line == expected).collect();
    assert_eq!(
        hits.len(),
        1,
        "expected exactly one `fc.registry:` line matching {expected:?}, \
         got captured events: {captured:?}",
    );
}

#[test]
fn execute_does_not_emit_fc_registry_line_for_empty_registry() {
    // No `with_broker_registry` call — the executor keeps its
    // default-empty registry, and the `fc.registry` gate stays quiet.
    // This guards the "runs that never wired a broker up stay quiet"
    // promise from FC-0015 § Migration step 4.
    let captured = capture_registry_events(|| {
        let executor = WasmtimeExecutor::new().expect("engine");
        let ver = empty_manifest_verification();
        let _ = executor.execute(&ver).expect("execute");
    });

    assert!(
        captured.is_empty(),
        "empty BrokerRegistry MUST NOT emit an `fc.registry:` event; \
         got captured events: {captured:?}",
    );
}
