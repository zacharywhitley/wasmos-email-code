//! Phase-4 finale: end-to-end cross-runtime freeze / restore handoff.
//!
//! Same counter component runs in Node.js/V8 (source) and Wasmtime/
//! Cranelift (destination). The source drives the counter to a known
//! value, freezes into a `wasm_continuity::ContinuityEnvelope`, POSTs
//! it over HTTP, the destination integrity-verifies + restores into a
//! fresh Wasmtime instance, and the value survives — proving the
//! workload's logical identity survives an execution-substrate change.
//!
//! # Fixture
//!
//! The Node.js side lives in `tests/fixtures/e2e-node-to-wasmtime/`.
//! It boots the raw `wasmcm_runtime_guest.wasm` core module via Node's
//! built-in `WebAssembly.instantiate` (same pattern as
//! `~/git/wit-js-bindgen/examples/wasmos-embedder/`) and drives the
//! counter component through the runtime-guest's raw C-ABI. jco is
//! deliberately NOT used — under ADR-009 the runtime-guest IS the
//! portable executor; jco's per-component transpile is the anti-
//! pattern WasmCM replaces on the JS side. The fixture depends only
//! on `@tegmentum/wasmos-host-js` (for the in-memory
//! `wasmos:continuity/{substrate,kv}` implementations).
//!
//! Because the source is a Node subprocess, `cargo test` needs the
//! fixture's `node_modules/` populated. This file runs `npm install`
//! in the fixture dir on demand — a fresh machine goes from clone to
//! green with a single `cargo test` invocation, provided the sibling
//! `wasm-cm` checkout has been built (produces the raw runtime-guest
//! blob at
//! `wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`).
//!
//! # Guest .wasm resolution
//!
//! Mirrors the pattern used in `tests/e2e_continuity_wasmtime.rs`:
//! `GUEST_CONTINUITY_COUNTER_WASM` env override → the scratchpad
//! artefact the sibling guest agent produced → cargo-component build
//! at test time. Duplicated (rather than extracted) because tests are
//! separate crates and Cargo has no clean shared-module story for
//! integration tests.

#![allow(deprecated)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use uuid::Uuid;

use wasm_continuity::{
    CapabilityRequirement as WcCapabilityRequirement,
    CompatibilityRequirement as WcCompatibilityRequirement,
    ComponentDigest as WcComponentDigest, ComponentIdentity as WcComponentIdentity,
    ContinuityEnvelope as WcContinuityEnvelope, Disposition as WcDisposition,
    EffectState as WcEffectState, EffectStatus as WcEffectStatus, EnvelopeBody as WcEnvelopeBody,
    Generation as WcGeneration, Integrity as WcIntegrity, LogicalEncoding as WcLogicalEncoding,
    LogicalState as WcLogicalState, ReplayPolicy as WcReplayPolicy,
    ResourceState as WcResourceState, WorkloadId as WcWorkloadId,
};

use wasm_continuity_transport_http::{HandoffAck, HttpServer};

use wasmtime::component::{Component, Linker};
use wasmtime::{Engine, Store};

use wasmos_runtime::continuity::ContinuityCtx;
use wasmos_runtime::internal::HostState;

// Bindgen for the guest-facing world — same shape the sibling
// wasmtime-only test uses. Gives typed helpers for calling the guest's
// `restore` + `counter.value` exports.
wasmtime::component::bindgen!({
    path: "wit",
    world: "wasmos:continuity/counter-workload",
});

use wasmos::continuity::types as counter_types;

// ---------------------------------------------------------------------------
// Guest .wasm resolution (duplicated from e2e_continuity_wasmtime.rs).
// ---------------------------------------------------------------------------

const SCRATCHPAD_WASM: &str = "/private/tmp/claude-501/\
-Users-zacharywhitley-git-wasm-continuity/\
cfc16cbb-d91b-4986-8925-3acafe10fc5a/scratchpad/target-guest-counter/\
wasm32-unknown-unknown/release/guest_continuity_counter.wasm";

fn guest_wasm_path() -> &'static PathBuf {
    static CACHED: OnceLock<PathBuf> = OnceLock::new();
    CACHED.get_or_init(resolve_guest_wasm)
}

fn resolve_guest_wasm() -> PathBuf {
    if let Ok(p) = std::env::var("GUEST_CONTINUITY_COUNTER_WASM") {
        let path = PathBuf::from(p);
        assert!(
            path.exists(),
            "GUEST_CONTINUITY_COUNTER_WASM={} does not exist",
            path.display()
        );
        return path;
    }

    let scratchpad = PathBuf::from(SCRATCHPAD_WASM);
    if scratchpad.exists() {
        return scratchpad;
    }

    let workspace_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let guest_dir = workspace_root.join("examples/guest-continuity-counter");
    assert!(
        guest_dir.exists(),
        "guest crate directory missing: {}",
        guest_dir.display()
    );

    let status = Command::new("cargo")
        .args(["component", "build", "--profile", "wasm-release"])
        .current_dir(&guest_dir)
        .status()
        .unwrap_or_else(|e| {
            panic!(
                "failed to spawn `cargo component build`: {e}. \
                 Is cargo-component installed? Try `cargo install cargo-component`."
            )
        });
    assert!(
        status.success(),
        "`cargo component build` failed for guest-continuity-counter"
    );

    let mut candidates: Vec<PathBuf> = Vec::new();
    // The recipe (`just build-continuity-counter`) builds under the
    // workspace `[profile.wasm-release]`, so `wasm-release/` is the
    // canonical output dir. The `release/` fallback covers users with
    // a stale pre-profile build still on disk.
    if let Some(t) = std::env::var_os("CARGO_TARGET_DIR") {
        candidates.push(
            PathBuf::from(&t)
                .join("wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"),
        );
        candidates.push(
            PathBuf::from(t)
                .join("wasm32-unknown-unknown/release/guest_continuity_counter.wasm"),
        );
    }
    candidates.push(
        guest_dir.join("target/wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"),
    );
    candidates.push(
        guest_dir.join("target/wasm32-unknown-unknown/release/guest_continuity_counter.wasm"),
    );
    candidates.push(
        workspace_root
            .join("target/wasm32-unknown-unknown/wasm-release/guest_continuity_counter.wasm"),
    );
    candidates.push(
        workspace_root.join("target/wasm32-unknown-unknown/release/guest_continuity_counter.wasm"),
    );

    for c in &candidates {
        if c.exists() {
            return c.clone();
        }
    }
    panic!("built guest but couldn't find output in any of these candidates: {candidates:#?}");
}

// ---------------------------------------------------------------------------
// wasm_continuity::ContinuityEnvelope -> WIT `continuity-envelope`
//
// The inverse of the converter in `tests/e2e_continuity_wasmtime.rs`.
// The destination handler needs it because
// `wasm_continuity_transport_http::HttpServer` hands the handler a
// native envelope, but wasmtime's WIT restore export takes the
// bindgen-generated record shape.
// ---------------------------------------------------------------------------

fn wc_generation_to_wit(g: WcGeneration) -> counter_types::Generation {
    counter_types::Generation { value: g.get() }
}

fn wc_workload_id_to_wit(w: &WcWorkloadId) -> counter_types::WorkloadId {
    let bytes = *w.as_uuid().as_bytes();
    let mut high = [0u8; 8];
    let mut low = [0u8; 8];
    high.copy_from_slice(&bytes[..8]);
    low.copy_from_slice(&bytes[8..]);
    counter_types::WorkloadId {
        high: u64::from_be_bytes(high),
        low: u64::from_be_bytes(low),
    }
}

fn wc_component_digest_to_wit(d: &WcComponentDigest) -> counter_types::ComponentDigest {
    match d {
        WcComponentDigest::Blake3(bytes) => counter_types::ComponentDigest::Blake3(bytes.to_vec()),
    }
}

fn wc_component_identity_to_wit(c: &WcComponentIdentity) -> counter_types::ComponentIdentity {
    counter_types::ComponentIdentity {
        name: c.name.clone(),
        version: c.version.clone(),
        digest: wc_component_digest_to_wit(&c.digest),
    }
}

fn wc_logical_encoding_to_wit(e: &WcLogicalEncoding) -> counter_types::LogicalEncoding {
    match e {
        WcLogicalEncoding::Opaque => counter_types::LogicalEncoding::Opaque,
        WcLogicalEncoding::Json => counter_types::LogicalEncoding::Json,
        WcLogicalEncoding::Postcard => counter_types::LogicalEncoding::Postcard,
        WcLogicalEncoding::Bincode => counter_types::LogicalEncoding::Bincode,
        WcLogicalEncoding::Cbor => counter_types::LogicalEncoding::Cbor,
        WcLogicalEncoding::Custom(s) => counter_types::LogicalEncoding::Custom(s.clone()),
    }
}

fn wc_logical_state_to_wit(s: &WcLogicalState) -> counter_types::LogicalState {
    counter_types::LogicalState {
        encoding: wc_logical_encoding_to_wit(&s.encoding),
        bytes: s.bytes.clone(),
    }
}

fn wc_disposition_to_wit(d: WcDisposition) -> counter_types::Disposition {
    match d {
        WcDisposition::Revalidate => counter_types::Disposition::Revalidate,
        WcDisposition::Recreate => counter_types::Disposition::Recreate,
        WcDisposition::Reconnect => counter_types::Disposition::Reconnect,
        WcDisposition::Reject => counter_types::Disposition::Reject,
        WcDisposition::Reauthorize => counter_types::Disposition::Reauthorize,
    }
}

fn wc_resource_state_to_wit(r: &WcResourceState) -> counter_types::ResourceState {
    counter_types::ResourceState {
        profile: r.profile.clone(),
        logical_id: r.logical_id.clone(),
        disposition: wc_disposition_to_wit(r.disposition),
        profile_state: r.profile_state.clone(),
    }
}

fn wc_effect_status_to_wit(s: WcEffectStatus) -> counter_types::EffectStatus {
    match s {
        WcEffectStatus::NotStarted => counter_types::EffectStatus::NotStarted,
        WcEffectStatus::InFlight => counter_types::EffectStatus::InFlight,
        WcEffectStatus::Completed => counter_types::EffectStatus::Completed,
        WcEffectStatus::Failed => counter_types::EffectStatus::Failed,
        WcEffectStatus::Indeterminate => counter_types::EffectStatus::Indeterminate,
    }
}

fn wc_replay_policy_to_wit(p: WcReplayPolicy) -> counter_types::ReplayPolicy {
    match p {
        WcReplayPolicy::Idempotent => counter_types::ReplayPolicy::Idempotent,
        WcReplayPolicy::Query => counter_types::ReplayPolicy::Query,
        WcReplayPolicy::Compensate => counter_types::ReplayPolicy::Compensate,
        WcReplayPolicy::Never => counter_types::ReplayPolicy::Never,
    }
}

fn wc_effect_state_to_wit(e: &WcEffectState) -> counter_types::EffectState {
    counter_types::EffectState {
        operation_id: e.operation_id.clone(),
        profile: e.profile.clone(),
        // WIT side uses `resource-id` because `resource` is a keyword.
        resource_id: e.resource.clone(),
        status: wc_effect_status_to_wit(e.status),
        idempotency_key: e.idempotency_key.clone(),
        replay_policy: wc_replay_policy_to_wit(e.replay_policy),
        payload: e.payload.clone(),
    }
}

fn wc_capability_to_wit(c: &WcCapabilityRequirement) -> counter_types::CapabilityRequirement {
    // WIT contract passes claims as caller-serialised JSON; the native
    // side holds them as an already-parsed value. Mirror the direction
    // used by the sibling WIT->WC converter.
    let claims_json = if c.claims.is_null() {
        String::new()
    } else {
        serde_json::to_string(&c.claims).expect("claims value serialisable as JSON")
    };
    counter_types::CapabilityRequirement {
        name: c.name.clone(),
        scope: c.scope.clone(),
        claims_json,
    }
}

fn wc_compatibility_to_wit(
    c: &WcCompatibilityRequirement,
) -> counter_types::CompatibilityRequirement {
    counter_types::CompatibilityRequirement {
        feature: c.feature.clone(),
        minimum_version: c.minimum_version.clone(),
        reason: c.reason.clone(),
    }
}

fn wc_integrity_to_wit(i: &WcIntegrity) -> counter_types::Integrity {
    match i {
        WcIntegrity::Blake3(bytes) => counter_types::Integrity::Blake3(bytes.to_vec()),
    }
}

fn wc_envelope_body_to_wit(b: &WcEnvelopeBody) -> counter_types::EnvelopeBody {
    counter_types::EnvelopeBody {
        envelope_version: b.envelope_version,
        profile_version: counter_types::ProfileVersion {
            value: b.profile_version.0,
        },
        workload_id: wc_workload_id_to_wit(&b.workload_id),
        source_generation: wc_generation_to_wit(b.source_generation),
        component: wc_component_identity_to_wit(&b.component),
        graph_id: b.graph_id.clone(),
        logical_state: wc_logical_state_to_wit(&b.logical_state),
        resource_state: b.resource_state.iter().map(wc_resource_state_to_wit).collect(),
        effect_state: b.effect_state.iter().map(wc_effect_state_to_wit).collect(),
        capability_requirements: b
            .capability_requirements
            .iter()
            .map(wc_capability_to_wit)
            .collect(),
        compatibility_requirements: b
            .compatibility_requirements
            .iter()
            .map(wc_compatibility_to_wit)
            .collect(),
    }
}

fn wc_envelope_to_wit(e: &WcContinuityEnvelope) -> counter_types::ContinuityEnvelope {
    counter_types::ContinuityEnvelope {
        body: wc_envelope_body_to_wit(&e.body),
        integrity: wc_integrity_to_wit(&e.integrity),
    }
}

// ---------------------------------------------------------------------------
// Fixture-side npm install preflight
// ---------------------------------------------------------------------------

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/e2e-node-to-wasmtime")
}

fn ensure_node_modules_installed(fixture: &Path) {
    let node_modules = fixture.join("node_modules");
    // Sentinel: the wasmos-host-js file: dep — present iff `npm install`
    // finished. jco is gone from this fixture (see the ADR-009 note on
    // the module comment), so we no longer probe `.bin/jco`.
    let sentinel = node_modules
        .join("@tegmentum")
        .join("wasmos-host-js")
        .join("package.json");
    if sentinel.exists() {
        return;
    }
    eprintln!(
        "[e2e_node_to_wasmtime] installing Node dependencies in {}...",
        fixture.display()
    );
    let status = Command::new("npm")
        .arg("install")
        .arg("--no-audit")
        .arg("--no-fund")
        .arg("--silent")
        .current_dir(fixture)
        .status()
        .unwrap_or_else(|e| panic!("failed to spawn `npm install`: {e}"));
    assert!(
        status.success(),
        "`npm install` failed in fixture dir {} — see stderr above",
        fixture.display()
    );
    assert!(
        sentinel.exists(),
        "after `npm install`, expected {} to exist",
        sentinel.display()
    );
}

/// Preflight the raw `wasmcm_runtime_guest.wasm` blob the fixture's
/// `source.mjs` loads via Node's built-in `WebAssembly.instantiate`.
/// Missing here means the sibling wasm-cm checkout has never been
/// built for the wasm32 target — the fix is a one-liner in that repo,
/// which we surface verbatim rather than trying to run for the user
/// (adjacent-repo builds are outside this crate's build graph).
fn ensure_runtime_guest_present() {
    // Same path source.mjs resolves. Adjacent-repo layout: wasm-cm is
    // a sibling of wasmos.
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm");
    if path.exists() {
        return;
    }
    panic!(
        "missing raw wasmcm_runtime_guest.wasm at {}. \
         Build the sibling wasm-cm checkout with:\n  \
         cargo build -p wasmcm-runtime-guest --release --target wasm32-unknown-unknown \
         --manifest-path /Users/zacharywhitley/git/wasm-cm/Cargo.toml",
        path.display()
    );
}

// ---------------------------------------------------------------------------
// The test
// ---------------------------------------------------------------------------

#[test]
fn cross_runtime_handoff_node_to_wasmtime() {
    let expected_value: u64 = 5;

    // Preflight the Node-side dependencies before touching anything
    // else — a fresh checkout must be able to `cargo test` this file
    // without a manual `npm install` step.
    let fixture = fixture_dir();
    let source_script = fixture.join("src").join("source.mjs");
    assert!(
        source_script.exists(),
        "missing source script at {}",
        source_script.display()
    );
    ensure_node_modules_installed(&fixture);
    ensure_runtime_guest_present();

    // Shared slot the destination handler drops the post-restore
    // counter value into so the outer test can assert on it.
    let observed_after_restore: Arc<Mutex<Option<u64>>> = Arc::new(Mutex::new(None));
    let observed_slot = Arc::clone(&observed_after_restore);

    let guest_wasm = guest_wasm_path().clone();

    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let (bound, server_join) = HttpServer::serve_one(addr, move |envelope| {
        // Everything inside this closure runs on the transport's
        // private single-threaded tokio runtime. Any panic here is
        // turned into `HandoffAck::Rejected { reason: "destination
        // handler panicked" }` by the transport, but the panic itself
        // is swallowed — so we build an explicit ack for the failure
        // paths instead of using panic-based flow control.
        match run_destination(&guest_wasm, envelope) {
            Ok(value_after_restore) => {
                *observed_slot.lock().unwrap() = Some(value_after_restore);
                // Successful restore activates source_generation + 1;
                // `next()` only returns None on u64 overflow.
                let activated = envelope
                    .body
                    .source_generation
                    .next()
                    .expect("source generation overflowed u64");
                HandoffAck::Activated {
                    activated_generation: activated,
                }
            }
            Err(reason) => HandoffAck::Rejected { reason },
        }
    })
    .expect("bind HttpServer");

    // Kick off the Node source subprocess.
    let handoff_url = format!("http://{bound}/handoff");
    let started = Instant::now();
    let output = Command::new("node")
        .arg(&source_script)
        .env("HANDOFF_URL", &handoff_url)
        .env("GUEST_WASM", guest_wasm_path())
        .env("EXPECTED_VALUE", expected_value.to_string())
        .output()
        .expect("spawn `node source.mjs`");

    // If the Node subprocess died without POSTing (e.g. runtime-guest
    // failure at parseComponent / instantiateWithImports before the
    // fetch site is reached), the server thread has no ack to write
    // and blocks forever waiting for a connection. Dump + panic
    // BEFORE the join in that case so the test fails loud instead
    // of hanging — the browser follow-up agent must see the failure
    // shape without a wall-clock timeout.
    if !output.status.success() {
        eprintln!("---- node stdout ----");
        eprintln!("{}", String::from_utf8_lossy(&output.stdout));
        eprintln!("---- node stderr ----");
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        panic!(
            "node subprocess exited with status {:?} without POSTing the handoff — see dumps above",
            output.status
        );
    }

    // Join the server task before asserting so we get its outcome
    // even if the Node side blew up post-POST.
    let server_outcome = server_join.join().expect("server thread panicked");
    let elapsed = started.elapsed();

    // Loud diagnostic dump when anything is off — dumps happen before
    // the assertion panic so the diagnostic actually reaches the
    // caller (test harness eats stderr from panic messages otherwise).
    let dump = || {
        eprintln!("---- node stdout ----");
        eprintln!("{}", String::from_utf8_lossy(&output.stdout));
        eprintln!("---- node stderr ----");
        eprintln!("{}", String::from_utf8_lossy(&output.stderr));
        eprintln!("---- server outcome ----");
        eprintln!("{server_outcome:?}");
    };

    match &server_outcome {
        Ok(HandoffAck::Activated {
            activated_generation,
        }) => {
            assert_eq!(
                *activated_generation,
                WcGeneration::new(1),
                "unexpected activated generation on the ack"
            );
        }
        Ok(HandoffAck::Rejected { reason }) => {
            dump();
            panic!("destination rejected the envelope: {reason}");
        }
        Err(e) => {
            dump();
            panic!("server task returned an error: {e}");
        }
    }

    let observed = observed_after_restore
        .lock()
        .unwrap()
        .expect("destination handler never recorded a post-restore counter value");
    assert_eq!(
        observed, expected_value,
        "counter value after restore does not match what the source froze"
    );

    // Not an assertion — just surfaced in --nocapture output for the
    // next agent (browser demo) to reason about handoff timing budget.
    eprintln!(
        "[e2e_node_to_wasmtime] node->wasmtime handoff completed in {:?} (observed={observed})",
        elapsed
    );
}

// ---------------------------------------------------------------------------
// Destination logic — pulled into its own function so the failure paths
// can return an error string rather than panic through the transport.
// ---------------------------------------------------------------------------

fn run_destination(guest_wasm: &Path, envelope: &WcContinuityEnvelope) -> Result<u64, String> {
    // Diagnostic: dump source_generation post-deserialize so a future
    // failure where the JS side silently rounded a >2^53 u64 down to
    // Number-precision is visible even without --nocapture. See task
    // #2 in the finale rework doc — the permanent fix is a serde-with
    // adapter on wasm-continuity's Generation to encode u64 as a JSON
    // string, at which point BOTH ends can carry the full range. The
    // JS side asserts `<= Number.MAX_SAFE_INTEGER` before serialising
    // to fail loud rather than silent; this eprintln is a belt-and-
    // braces companion.
    eprintln!(
        "[e2e_node_to_wasmtime] destination received source_generation={}",
        envelope.body.source_generation.get()
    );
    let engine = Engine::default();
    let component = Component::from_file(&engine, guest_wasm)
        .map_err(|e| format!("load guest component: {e}"))?;

    let mut linker: Linker<HostState> = Linker::new(&engine);
    wasmos_runtime::internal::caps::continuity(&mut linker, |s| s)
        .map_err(|e| format!("wire wasmos:continuity/*: {e}"))?;

    // Bootstrap a fresh continuity ctx at generation 0. The workload
    // id is chosen freshly here — the guest overwrites its own idea of
    // identity from `envelope.body.workload_id` inside `restore`, so
    // the destination-side fence guard's initial id is only relevant
    // for a `verify-active` call issued before restore, which the
    // counter's restore path does not do.
    let ctx = ContinuityCtx::bootstrap(WcWorkloadId::from_uuid(Uuid::nil()));
    let mut store = Store::new(&engine, HostState::new().with_continuity(ctx));

    let bindings = CounterWorkload::instantiate(&mut store, &component, &linker)
        .map_err(|e| format!("instantiate counter-workload: {e}"))?;

    let wit_envelope = wc_envelope_to_wit(envelope);
    let activated = counter_types::Generation {
        value: envelope
            .body
            .source_generation
            .next()
            .ok_or_else(|| "source generation overflowed u64".to_string())?
            .get(),
    };

    bindings
        .wasmos_continuity_restore()
        .call_restore(&mut store, &wit_envelope, activated)
        .map_err(|e| format!("host-side restore call failed: {e}"))?
        .map_err(|e| format!("guest-side restore returned err: {e:?}"))?;

    let value = bindings
        .wasmos_continuity_counter()
        .call_value(&mut store)
        .map_err(|e| format!("host-side counter.value failed: {e}"))?;
    Ok(value)
}

