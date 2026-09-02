//! Integration regression suite (DESIGN.md §18). Promotes every gate
//! `examples/*` from "run once, grep stdout" to deterministic `cargo test`
//! assertions. Correctness is asserted here; the `examples/` keep the
//! human-readable demos and the (environment-dependent) perf numbers.
//!
//! Fixtures are built once, on demand, by `ensure_fixtures()` — so
//! `cargo test` is self-contained wherever `cargo-component` is installed.

use girder_core::{
    ActorFlavor, ActorName, Budgets, CallError, CapabilityGrant, ExecMode, FailureClass, ModuleRef,
    MonitorEvent, SpawnSpec,
};
use girder_runtime::Runtime;
use girder_wasmtime::{ControlActorInstance, ControlDecision, GirderEngine};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::timeout;

/// Generous ceiling for "must eventually happen" waits. The success paths
/// return in milliseconds, so a large value is free — it only bounds a true
/// hang and keeps the suite robust on slow / shared CI runners (the M2 Max
/// dev box is far faster than a 2-vCPU runner; absolute ms must not be
/// baked into assertions).
const SLOW: Duration = Duration::from_secs(15);

// --- fixture build harness ------------------------------------------------

fn workspace_root() -> PathBuf {
    // CARGO_MANIFEST_DIR = crates/girder-runtime → workspace root is ../..
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

/// Build the six component fixtures once (idempotent; incremental rebuilds are
/// near-instant). The `.wat` SIR fixture needs no build.
fn ensure_fixtures() {
    static DONE: OnceLock<()> = OnceLock::new();
    DONE.get_or_init(|| {
        let root = workspace_root();
        for f in [
            "echo-actor",
            "compute-actor",
            "faulty-actor",
            "reduce-actor",
            "caller-actor",
            "caps-actor",
            "loop-echo",
            "tvm-actor",
            "control-actor",
            "spin-actor",
        ] {
            let status = Command::new("cargo")
                .current_dir(&root)
                .args([
                    "component",
                    "build",
                    "--manifest-path",
                    &format!("fixtures/{f}/Cargo.toml"),
                    "--target",
                    "wasm32-unknown-unknown",
                ])
                .status()
                .unwrap_or_else(|e| {
                    panic!("spawn `cargo component` for {f}: {e} (is cargo-component installed?)")
                });
            assert!(status.success(), "cargo component build failed: {f}");
        }
    });
}

fn wasm(fixture: &str, file: &str) -> String {
    workspace_root()
        .join(format!(
            "fixtures/{fixture}/target/wasm32-unknown-unknown/debug/{file}.wasm"
        ))
        .to_string_lossy()
        .into_owned()
}

fn sir_wat() -> String {
    workspace_root()
        .join("fixtures/sir-actor/sir_actor.wat")
        .to_string_lossy()
        .into_owned()
}

fn sir_mem_wat() -> String {
    workspace_root()
        .join("fixtures/sir-mem-actor/sir_mem_actor.wat")
        .to_string_lossy()
        .into_owned()
}

fn tvm_raw_wat() -> String {
    workspace_root()
        .join("fixtures/tvm-raw-actor/tvm_raw_actor.wat")
        .to_string_lossy()
        .into_owned()
}

fn tvm_imported_wat() -> String {
    workspace_root()
        .join("fixtures/tvm-imported-actor/tvm_imported_actor.wat")
        .to_string_lossy()
        .into_owned()
}

fn tvm_raw_shared_wat() -> String {
    workspace_root()
        .join("fixtures/tvm-raw-shared-actor/tvm_raw_shared_actor.wat")
        .to_string_lossy()
        .into_owned()
}

fn spec(module: String, name: &str, grants: &[&str]) -> SpawnSpec {
    SpawnSpec {
        module: ModuleRef::Path(module),
        name: ActorName::new(name),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: vec![],
        budgets: Budgets::default(),
        capability_grants: grants
            .iter()
            .map(|g| CapabilityGrant {
                kind: g.to_string(),
            })
            .collect(),
        capability_mode: None,
    }
}

/// Identical to `fixtures/compute-actor`'s `work` — the serial reference.
fn work(n: u64) -> u64 {
    let mut acc: u64 = 0xcbf2_9ce4_8422_2325;
    let mut i: u64 = 0;
    while i < n {
        acc = acc.wrapping_mul(0x0100_0000_01b3).wrapping_add(i);
        acc ^= acc >> 33;
        i += 1;
    }
    acc
}

async fn ask(rt: &Runtime, who: &str, cmd: &str) -> String {
    let r = rt
        .call(&ActorName::new(who), "go", cmd.as_bytes().to_vec())
        .await
        .expect("call");
    String::from_utf8_lossy(&r).into_owned()
}

// --- M0: round-trip + addressing -----------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn m0_round_trip_and_missing_actor() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.spawn(spec(wasm("echo-actor", "echo_actor"), "echo", &[]))
        .unwrap();

    let reply = rt
        .call(&ActorName::new("echo"), "m", b"hello".to_vec())
        .await
        .unwrap();
    assert_eq!(reply, b"hello", "echo must round-trip the payload");

    let miss = rt.call(&ActorName::new("nope"), "m", b"x".to_vec()).await;
    assert!(
        matches!(miss, Err(CallError::NoSuchActor)),
        "unknown actor → NoSuchActor, got {miss:?}"
    );
}

// --- M1: parallel correctness (not speedup — that's the example) ----------

#[tokio::test(flavor = "multi_thread")]
async fn m1_parallel_mapreduce_is_correct() {
    ensure_fixtures();
    const TASKS: usize = 128;
    let rt = Runtime::new().unwrap();
    let actors = 8;
    for i in 0..actors {
        rt.spawn(spec(
            wasm("compute-actor", "compute_actor"),
            &format!("c{i}"),
            &[],
        ))
        .unwrap();
    }
    let mut set: JoinSet<(usize, Vec<u8>)> = JoinSet::new();
    for i in 0..TASKS {
        let rt = rt.clone();
        let name = ActorName::new(format!("c{}", i % actors));
        let n = 20_000 + (i as u64 % 7);
        set.spawn(async move {
            (
                i,
                rt.call(&name, "c", n.to_le_bytes().to_vec())
                    .await
                    .expect("compute call"),
            )
        });
    }
    let mut got = 0u64;
    while let Some(j) = set.join_next().await {
        let (_, b) = j.unwrap();
        got ^= u64::from_le_bytes(b.try_into().unwrap());
    }
    let expected = (0..TASKS).fold(0u64, |a, i| a ^ work(20_000 + (i as u64 % 7)));
    assert_eq!(got, expected, "parallel reduce must equal serial reference");
}

// --- M2: epoch preemption prevents worker starvation ---------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn m2_preemption_prevents_starvation() {
    ensure_fixtures();
    // SINGLE worker. Design notes (deterministic + slow-runner-safe + not
    // vacuous):
    //  * Warm-up calls pay cold instantiation/init OUTSIDE the measured
    //    window, so the timed call measures only the preemption property,
    //    not first-call latency (which could exceed a tight ms budget on a
    //    slow runner — the old flakiness vector).
    //  * The hog runs an *effectively unbounded* iteration count: it cannot
    //    finish within `SLOW` on ANY machine speed. So the logic no longer
    //    depends on absolute timings — "the tiny call returned at all while
    //    the only worker is held by an unfinishable hog" is *itself* the
    //    proof of §7.4 preemption (without it, on one worker, the tiny call
    //    could never return).
    //  * The 250 ms settle ensures the hog is firmly mid-fiber before the
    //    timed call, so the test cannot pass vacuously (tiny finishing
    //    before the hog starts).
    let rt = Runtime::new().unwrap();
    rt.spawn(spec(wasm("compute-actor", "compute_actor"), "hog", &[]))
        .unwrap();
    rt.spawn(spec(wasm("echo-actor", "echo_actor"), "tiny", &[]))
        .unwrap();

    // Warm both actors (instantiate + init) before timing anything.
    timeout(
        SLOW,
        rt.call(&ActorName::new("tiny"), "m", b"warm".to_vec()),
    )
    .await
    .expect("warm tiny: timed out")
    .expect("warm tiny");
    timeout(
        SLOW,
        rt.call(&ActorName::new("hog"), "c", 1u64.to_le_bytes().to_vec()),
    )
    .await
    .expect("warm hog: timed out")
    .expect("warm hog");

    // Unbounded hog (~minutes even at full M2-Max speed; never awaited).
    let rt2 = rt.clone();
    tokio::spawn(async move {
        let _ = rt2
            .call(
                &ActorName::new("hog"),
                "c",
                50_000_000_000u64.to_le_bytes().to_vec(),
            )
            .await;
    });
    // The hog now grinds on the only worker; it only relinquishes it via
    // §7.4 epoch yields. (This sleep returning at all already exercises that
    // — without preemption a 1-worker runtime couldn't service the timer.)
    tokio::time::sleep(Duration::from_millis(250)).await;

    let r = timeout(
        SLOW,
        rt.call(&ActorName::new("tiny"), "m", b"ping".to_vec()),
    )
    .await;
    assert!(
        matches!(&r, Ok(Ok(p)) if p == b"ping"),
        "tiny call must complete while an unfinishable CPU hog holds the \
         only worker — proves §7.4 preemption; got {r:?}"
    );
}

// --- M2: ONE_FOR_ONE supervision -----------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn m2_supervision_restart_recovery_and_cascade() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    let mut s = spec(wasm("faulty-actor", "faulty_actor"), "f", &[]);
    s.budgets.restart_limit = 2;
    rt.spawn(s).unwrap();
    let mut mon = rt.monitor(&ActorName::new("f")).unwrap();

    // Alive, capture the pre-crash ref.
    assert_eq!(ask(&rt, "f", "ok").await.as_bytes(), b"ok");
    let old = rt.actor_ref(&ActorName::new("f")).unwrap();

    // Trap → fatal → restart as a new incarnation.
    let _ = rt.call(&ActorName::new("f"), "x", b"trap".to_vec()).await;
    let (o, n) = match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { old, new, .. } => (old, new),
        e => panic!("expected Restarted, got {e:?}"),
    };
    assert_ne!(o, n, "restart must mint a new incarnation");

    // Restarted incarnation serves (recovery from persisted SpawnSpec).
    assert_eq!(
        timeout(SLOW, rt.call(&ActorName::new("f"), "m", b"ok".to_vec()))
            .await
            .unwrap()
            .unwrap(),
        b"ok"
    );

    // The pre-crash ref is stale, not retargeted (§5.3).
    assert!(matches!(
        rt.call_ref(&old, "m", b"ok".to_vec()).await,
        Err(CallError::StaleReference)
    ));

    // Exceed the restart limit → terminal Down.
    let down = loop {
        let _ = rt.call(&ActorName::new("f"), "x", b"trap".to_vec()).await;
        match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => continue,
            MonitorEvent::Down { reason, .. } => break reason,
        }
    };
    assert!(matches!(down, girder_core::Termination::Failed(_)));
}

// --- M3: SIR zero-copy correctness ---------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn m3_sir_reduction_matches_serial_reference() {
    ensure_fixtures();
    const N: usize = 262_144; // 2 MiB of u64
    const TASKS: usize = 64;
    let mut data = Vec::with_capacity(N * 8);
    let mut expected = 0u64;
    for i in 0..N as u64 {
        let v = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        expected ^= v;
        data.extend_from_slice(&v.to_le_bytes());
    }
    let rt = Runtime::new().unwrap();
    let region = rt.create_region(&data).unwrap();
    let actors = 6;
    for i in 0..actors {
        rt.spawn_sir(
            ActorName::new(format!("s{i}")),
            &sir_wat(),
            region,
            Budgets::default(),
        )
        .unwrap();
    }
    let chunk = N / TASKS;
    let mut set: JoinSet<Vec<u8>> = JoinSet::new();
    for i in 0..TASKS {
        let rt = rt.clone();
        let name = ActorName::new(format!("s{}", i % actors));
        let mut req = ((i * chunk * 8) as u64).to_le_bytes().to_vec();
        req.extend_from_slice(&(chunk as u64).to_le_bytes());
        set.spawn(async move { rt.call(&name, "sir", req).await.expect("sir call") });
    }
    let mut got = 0u64;
    while let Some(j) = set.join_next().await {
        got ^= u64::from_le_bytes(j.unwrap().try_into().unwrap());
    }
    assert_eq!(
        got, expected,
        "SIR in-place reduce must equal serial reference"
    );
}

// --- M4: capability modes ------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn m4_capability_modes() {
    ensure_fixtures();
    let echo = wasm("echo-actor", "echo_actor");
    let caller = wasm("caller-actor", "caller_actor");

    // Unmanaged: routed freely.
    let u = Runtime::new().unwrap();
    u.spawn(spec(echo.clone(), "target", &[])).unwrap();
    u.spawn(spec(caller.clone(), "c", &[])).unwrap();
    assert!(ask(&u, "c", "target").await.starts_with("OK:"));

    // Managed: enforced against per-actor grants.
    let m = Runtime::new_managed().unwrap();
    m.spawn(spec(echo.clone(), "target", &[])).unwrap();
    m.spawn(spec(echo, "secret", &[])).unwrap();
    m.spawn(spec(caller.clone(), "good", &["call:target"]))
        .unwrap();
    m.spawn(spec(caller, "bad", &[])).unwrap();
    assert!(ask(&m, "good", "target").await.starts_with("OK:"));
    let denied = ask(&m, "bad", "secret").await;
    assert!(
        denied.starts_with("ERR:") && denied.to_lowercase().contains("unauthorized"),
        "ungranted call must be denied host-side (typed Unauthorized, A3), got {denied}"
    );
}

// --- E4: per-actor CapabilityMode overrides the runtime default ----------
//
// CapabilityMode was runtime-global (Runtime::new() → Unmanaged,
// Runtime::new_managed() → Managed). E4 moves it onto SpawnSpec so a single
// Runtime can host both modes: typical use is a Managed runtime carving out
// an Unmanaged subtree for an operator-trusted control plane (or the
// opposite — a Managed test cell inside an Unmanaged dev runtime).
#[tokio::test(flavor = "multi_thread")]
async fn e4_per_actor_capability_mode_overrides_runtime_default() {
    ensure_fixtures();
    let echo = wasm("echo-actor", "echo_actor");
    let caller = wasm("caller-actor", "caller_actor");

    let rt = Runtime::new_managed().unwrap();
    rt.spawn(spec(echo.clone(), "target", &[])).unwrap();
    rt.spawn(spec(echo, "secret", &[])).unwrap();

    // Caller A: inherits the Managed default; no grant for "secret" → denied.
    rt.spawn(spec(caller.clone(), "managed_caller", &[]))
        .unwrap();
    let denied = ask(&rt, "managed_caller", "secret").await;
    assert!(
        denied.starts_with("ERR:") && denied.to_lowercase().contains("unauthorized"),
        "Managed inheritance must deny ungranted call (control), got {denied}"
    );

    // Caller B: same Runtime, same binary, but spec carves out Unmanaged.
    // No grant needed; the call to "secret" should succeed.
    let mut unmanaged_spec = spec(caller, "unmanaged_caller", &[]);
    unmanaged_spec.capability_mode = Some(girder_core::CapabilityMode::Unmanaged);
    rt.spawn(unmanaged_spec).unwrap();
    let reply = ask(&rt, "unmanaged_caller", "secret").await;
    assert!(
        reply.starts_with("OK:"),
        "per-spec Unmanaged override must bypass grants on a Managed runtime, got {reply}"
    );
}

// --- D4: §9.3 source-portability — same binary runs both modes -----------
//
// The §9.3 "shim" in earlier notes was an aspirational guest-side library to
// make actor *source* identical across Unmanaged and Managed mode. The
// honest finding (now formalised by this gate): for the simple case — plain
// `host.call` against a target — the additive WIT means `Unmanaged` actors
// simply don't import the cap funcs, and the *same wasm binary* loads and
// runs under either mode (the host enforces against `SpawnSpec` grants in
// Managed mode, ignores caps in Unmanaged). No shim, no recompile.
//
// What the original deferral excluded — single-source actors that *use* the
// full Managed model (`call-cap`/`delegate`/`revoke`) — stays declined:
// those are Managed-only concepts, and a Rust helper "hiding the difference"
// would just stub them in Unmanaged mode (call→call_cap noop), which is the
// same property this gate already proves for plain `call`. Worth declining
// rather than building token sugar (ergonomics-only, lowest value, per the
// C2 backlog note).
#[tokio::test(flavor = "multi_thread")]
async fn d4_same_binary_runs_both_modes_byte_identical() {
    ensure_fixtures();
    let caller = wasm("caller-actor", "caller_actor");
    let echo = wasm("echo-actor", "echo_actor");

    // §9.3 invariant: ONE binary, both modes. Compute and compare hashes so
    // a future refactor that accidentally rebuilds with a mode-specific
    // suffix is caught.
    let caller_bytes = std::fs::read(&caller).expect("caller wasm read");
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    caller_bytes.hash(&mut h);
    let caller_hash = h.finish();
    assert!(!caller_bytes.is_empty(), "caller wasm must exist");

    // Unmanaged: plain `host.call` reaches `target` unguarded.
    let u = Runtime::new().unwrap();
    u.spawn(spec(echo.clone(), "target", &[])).unwrap();
    u.spawn(spec(caller.clone(), "c", &[])).unwrap();
    assert!(
        ask(&u, "c", "target").await.starts_with("OK:"),
        "same source under Unmanaged must succeed"
    );

    // Managed: same wasm binary, with a grant — plain `host.call` is
    // host-enforced against SpawnSpec.capability_grants and reaches target.
    let m = Runtime::new_managed().unwrap();
    m.spawn(spec(echo, "target", &[])).unwrap();
    m.spawn(spec(caller.clone(), "g", &["call:target"]))
        .unwrap();
    assert!(
        ask(&m, "g", "target").await.starts_with("OK:"),
        "same source under Managed (with grant) must succeed"
    );

    // The same .wasm file was used for both (path identical, contents
    // unchanged — the hash check above defends against a sneaky rebuild).
    let mut h2 = DefaultHasher::new();
    std::fs::read(&caller)
        .expect("caller wasm re-read")
        .hash(&mut h2);
    assert_eq!(
        h2.finish(),
        caller_hash,
        "same .wasm bytes across modes (§9.3 source-portability)"
    );
}

// --- Full Managed model: delegation + transitive revocation --------------

#[tokio::test(flavor = "multi_thread")]
async fn full_managed_caps_delegate_and_revoke_cascade() {
    ensure_fixtures();
    let rt = Runtime::new_managed().unwrap();
    rt.spawn(spec(wasm("echo-actor", "echo_actor"), "service", &[]))
        .unwrap();
    rt.spawn(spec(
        wasm("caps-actor", "caps_actor"),
        "alice",
        &["call:service"],
    ))
    .unwrap();
    rt.spawn(spec(wasm("caps-actor", "caps_actor"), "bob", &[]))
        .unwrap();

    let root: u64 = ask(&rt, "alice", "whoami").await.trim().parse().unwrap();

    // Cap confers authority; a non-owner cannot use the handle (unforgeable).
    assert!(ask(&rt, "alice", &format!("call {root} service"))
        .await
        .starts_with("OK:"));
    let forged = ask(&rt, "bob", &format!("call {root} service")).await;
    assert!(
        forged.starts_with("ERR:") && forged.to_lowercase().contains("unauthorized"),
        "non-owner must not use the handle, got {forged}"
    );

    // Delegate → scoped child; delegated authority works.
    let deleg = ask(&rt, "alice", &format!("delegate {root} bob")).await;
    let child: u64 = deleg.strip_prefix("CAP:").unwrap().trim().parse().unwrap();
    assert!(ask(&rt, "bob", &format!("call {child} service"))
        .await
        .starts_with("OK:"));

    // Revoke root → cascade to the delegated child.
    assert_eq!(
        ask(&rt, "alice", &format!("revoke {root}")).await,
        "REVOKED"
    );
    let after = ask(&rt, "bob", &format!("call {child} service")).await;
    assert!(
        after.starts_with("ERR:") && after.to_lowercase().contains("revoked"),
        "revocation must cascade to delegated child, got {after}"
    );
}

// --- A2: capabilities are incarnation-scoped (die on restart) ------------

#[tokio::test(flavor = "multi_thread")]
async fn a2_capabilities_are_incarnation_scoped() {
    ensure_fixtures();
    let rt = Runtime::new_managed().unwrap();
    rt.spawn(spec(wasm("echo-actor", "echo_actor"), "service", &[]))
        .unwrap();
    rt.spawn(spec(
        wasm("caps-actor", "caps_actor"),
        "alice",
        &["call:service"],
    ))
    .unwrap();
    rt.spawn(spec(wasm("caps-actor", "caps_actor"), "bob", &[]))
        .unwrap();
    let mut amon = rt.monitor(&ActorName::new("alice")).unwrap();
    let mut bmon = rt.monitor(&ActorName::new("bob")).unwrap();

    let root: u64 = ask(&rt, "alice", "whoami").await.trim().parse().unwrap();
    assert!(ask(&rt, "alice", &format!("call {root} service"))
        .await
        .starts_with("OK:"));
    let child: u64 = ask(&rt, "alice", &format!("delegate {root} bob"))
        .await
        .strip_prefix("CAP:")
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(ask(&rt, "bob", &format!("call {child} service"))
        .await
        .starts_with("OK:"));

    // Restart the *delegate holder* (bob): its delegated cap is bound to the
    // dead incarnation, so it must stop verifying (§5.2/§8.5).
    let _ = rt.call(&ActorName::new("bob"), "x", b"trap".to_vec()).await;
    match timeout(SLOW, bmon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { old, new, .. } => assert_ne!(old, new),
        e => panic!("expected bob Restarted, got {e:?}"),
    }
    let after = ask(&rt, "bob", &format!("call {child} service")).await;
    assert!(
        after.starts_with("ERR:") && after.to_lowercase().contains("unauthorized"),
        "delegated cap must die when its holder restarts; got {after}"
    );

    // Restart the *root owner* (alice): the old root dies, but the grant is
    // re-minted for the new incarnation from the persisted SpawnSpec (§8.5).
    let _ = rt
        .call(&ActorName::new("alice"), "x", b"trap".to_vec())
        .await;
    match timeout(SLOW, amon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { old, new, .. } => assert_ne!(old, new),
        e => panic!("expected alice Restarted, got {e:?}"),
    }
    let stale = ask(&rt, "alice", &format!("call {root} service")).await;
    assert!(
        stale.starts_with("ERR:") && stale.to_lowercase().contains("unauthorized"),
        "the pre-restart root must not work for the new incarnation; got {stale}"
    );
    let root2: u64 = ask(&rt, "alice", "whoami").await.trim().parse().unwrap();
    assert_ne!(root, root2, "restart must re-mint a fresh root id");
    assert!(
        ask(&rt, "alice", &format!("call {root2} service"))
            .await
            .starts_with("OK:"),
        "the re-granted root must work for the restarted incarnation"
    );
}

// --- A4: thousands of actors within pooling budgets (§18) ----------------

#[tokio::test(flavor = "multi_thread")]
async fn a4_pooled_thousands_of_actors() {
    ensure_fixtures();
    const N: usize = 10_000;
    let rt = Runtime::new_pooled().unwrap();
    let w = wasm("echo-actor", "echo_actor");
    for i in 0..N {
        rt.spawn(spec(w.clone(), &format!("e{i}"), &[])).unwrap();
    }
    // Sample across the whole range; each must round-trip — proving the
    // instances are live within the pooling budgets (the §18 "thousands of
    // isolated actors" criterion, never exercised before A4: M1 used 24).
    for i in (0..N).step_by(1250).chain(std::iter::once(N - 1)) {
        let r = timeout(
            SLOW,
            rt.call(&ActorName::new(format!("e{i}")), "m", b"ping".to_vec()),
        )
        .await
        .expect("call timed out")
        .expect("call");
        assert_eq!(r, b"ping", "actor e{i} must be live under pooling");
    }
}

// --- B1: loop-actor mode (the unbuilt half of the §5.4 hybrid model) -----

#[tokio::test(flavor = "multi_thread")]
async fn b1_loop_actor_request_reply_and_restart() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    let mut s = spec(wasm("loop-echo", "loop_echo"), "lp", &[]);
    s.exec_mode = ExecMode::Loop;
    s.budgets.restart_limit = 2;
    rt.spawn(s).unwrap();
    let mut mon = rt.monitor(&ActorName::new("lp")).unwrap();

    // run() + recv() + reply() + the guest's own loop: two request/replies.
    assert_eq!(
        rt.call(&ActorName::new("lp"), "m", b"a".to_vec())
            .await
            .unwrap(),
        b"a"
    );
    assert_eq!(
        rt.call(&ActorName::new("lp"), "m", b"bb".to_vec())
            .await
            .unwrap(),
        b"bb"
    );

    // A loop actor traps too → fatal → supervised restart (new incarnation)
    // → the restarted loop serves again.
    let _ = rt.call(&ActorName::new("lp"), "x", b"trap".to_vec()).await;
    match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { old, new, .. } => assert_ne!(old, new),
        e => panic!("expected loop Restarted, got {e:?}"),
    }
    assert_eq!(
        timeout(SLOW, rt.call(&ActorName::new("lp"), "m", b"after".to_vec()))
            .await
            .expect("post-restart call timed out")
            .expect("post-restart call"),
        b"after"
    );
}

// --- D2: loop-actor tight-loop-no-recv is killed by the liveness budget ---
//
// Previously the loop driver's epoch callback only yielded for fairness, so a
// guest that wedged in `loop { /* compute */ }` (no `recv`/await) was a real
// hang — documented in `LoopActorInstance` as deferred. The fix promotes the
// turn-actor's per-slice budget to the loop driver, but as a *liveness*
// budget: every visit through `recv`/`reply` resets `turn_slices` (the
// canonical loop-actor progress signal), and the callback traps when too
// many slices elapse without progress → `DeadlineExceeded`, supervised like
// any other fatal failure.
#[tokio::test(flavor = "multi_thread")]
async fn d2_loop_actor_tight_loop_killed_by_liveness_deadline() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    let mut s = spec(wasm("loop-echo", "loop_echo"), "wedged", &[]);
    s.exec_mode = ExecMode::Loop;
    // A loop actor doing the canonical recv/reply pattern resets the
    // counter every iteration — these budgets only bite a true tight-loop
    // hang. Small budget so the test is fast under release.
    s.budgets.max_turn_slices = 64;
    s.budgets.restart_limit = 0; // go Down on the first failure for cleaner assertion
    rt.spawn(s).unwrap();
    let mut mon = rt.monitor(&ActorName::new("wedged")).unwrap();

    // First, prove the actor is healthy: a normal echo round-trips, the
    // liveness counter resets on each `recv`/`reply` (so a real loop doesn't
    // false-positive).
    assert_eq!(
        rt.call(&ActorName::new("wedged"), "m", b"ok".to_vec())
            .await
            .unwrap(),
        b"ok"
    );

    // Send "spin" — the guest enters a tight loop with NO recv/reply. The
    // epoch callback should trap it within bounded time.
    let rt2 = rt.clone();
    let _wedge = tokio::spawn(async move {
        let _ = rt2
            .call(&ActorName::new("wedged"), "x", b"spin".to_vec())
            .await;
    });

    let evt = timeout(SLOW, mon.recv())
        .await
        .expect("monitor recv timed out — the liveness budget did not trap")
        .expect("monitor channel closed");
    match evt {
        MonitorEvent::Down {
            reason: girder_core::Termination::Failed(girder_core::FailureClass::DeadlineExceeded),
            ..
        } => {}
        other => panic!("expected Down{{Failed(DeadlineExceeded)}}, got {other:?}"),
    }
}

// --- B2: SIR actors are supervised (restart on trap) ---------------------

#[tokio::test(flavor = "multi_thread")]
async fn b2_sir_actor_is_supervised() {
    ensure_fixtures();
    const N: usize = 4096;
    let mut data = Vec::with_capacity(N * 8);
    for i in 0..N as u64 {
        data.extend_from_slice(&i.wrapping_mul(0x9E37_79B9_7F4A_7C15).to_le_bytes());
    }
    let rt = Runtime::new().unwrap();
    let region = rt.create_region(&data).unwrap();
    let budgets = Budgets {
        restart_limit: 2,
        ..Budgets::default()
    };
    rt.spawn_sir(ActorName::new("s"), &sir_wat(), region, budgets)
        .unwrap();
    let mut mon = rt.monitor(&ActorName::new("s")).unwrap();

    let k = 1000u64;
    let expected = (0..k).fold(0u64, |a, i| a ^ i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let mut req = 0u64.to_le_bytes().to_vec();
    req.extend_from_slice(&k.to_le_bytes());
    let r = rt
        .call(&ActorName::new("s"), "sir", req.clone())
        .await
        .unwrap();
    assert_eq!(u64::from_le_bytes(r.try_into().unwrap()), expected);

    // Out-of-bounds offset → wasm trap → classified → supervised restart.
    let mut bad = 4_000_000_000u64.to_le_bytes().to_vec();
    bad.extend_from_slice(&1u64.to_le_bytes());
    let _ = rt.call(&ActorName::new("s"), "sir", bad).await;
    match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { old, new, .. } => assert_ne!(old, new),
        e => panic!("expected SIR Restarted, got {e:?}"),
    }

    // The restarted SIR incarnation serves a valid call again.
    let r2 = timeout(SLOW, rt.call(&ActorName::new("s"), "sir", req))
        .await
        .expect("post-restart SIR call timed out")
        .expect("post-restart SIR call");
    assert_eq!(u64::from_le_bytes(r2.try_into().unwrap()), expected);
}

// --- B2 refinement: SIR linear-memory budget → ResourceExhausted ---------
//
// The original B2 ticket left "SIR `ResourceExhausted` accounting" as a
// minor refinement. The plumbing was actually already wired
// (`Store::limiter` set in `SirActorInstance::spawn`); the gap was a
// hard-coded `false` in `sir.rs`'s classify call, which masked any
// memory-budget overrun as a plain `Trap`. This gate proves the fix.
#[tokio::test(flavor = "multi_thread")]
async fn b2_sir_memory_overrun_classifies_resource_exhausted() {
    ensure_fixtures();
    // The fixture imports the standard SIR shared region but only uses a
    // *private* growable memory in `handle` — the shared bytes don't matter.
    let rt = Runtime::new().unwrap();
    let region = rt.create_region(&[0u8; 64]).unwrap();
    // Tight budget: 64 KiB (one wasm page). The fixture's private memory
    // initialises at exactly 1 page (allowed); any `memory.grow` request
    // pushes desired past the budget → `ResourceLimiter` denies → grow
    // returns -1 → guest hits `unreachable` → fatal trap with
    // `mem_tripped=true`.
    let budgets = Budgets {
        max_linear_memory_bytes: 64 * 1024,
        restart_limit: 0, // go Down on the first failure — easier to assert
        ..Budgets::default()
    };
    rt.spawn_sir(ActorName::new("m"), &sir_mem_wat(), region, budgets)
        .unwrap();
    let mut mon = rt.monitor(&ActorName::new("m")).unwrap();

    // 10 pages > 1-page budget → grow denied → unreachable → ResourceExhausted.
    let mut req = 0u64.to_le_bytes().to_vec();
    req.extend_from_slice(&10u64.to_le_bytes());
    let _ = rt.call(&ActorName::new("m"), "grow", req).await;

    let evt = timeout(SLOW, mon.recv())
        .await
        .expect("monitor recv timed out")
        .expect("monitor channel closed");
    match evt {
        MonitorEvent::Down {
            reason: girder_core::Termination::Failed(class),
            ..
        } => match class {
            girder_core::FailureClass::ResourceExhausted(_) => {}
            other => panic!(
                "expected ResourceExhausted (the limiter must classify the \
                 memory overrun, not surface a plain Trap), got {other:?}"
            ),
        },
        other => panic!("expected Down{{Failed(ResourceExhausted)}}, got {other:?}"),
    }
}

// --- B3: precompiled CompiledId + opaque non-sequential incarnations -----

#[tokio::test(flavor = "multi_thread")]
async fn b3_precompiled_module_and_opaque_incarnations() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    let m = rt.precompile(&wasm("echo-actor", "echo_actor")).unwrap();
    let mk = |module: ModuleRef, name: &str| SpawnSpec {
        module,
        name: ActorName::new(name),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: vec![],
        budgets: Budgets::default(),
        capability_grants: vec![],
        capability_mode: None,
    };

    // Spawn two actors from the *same* compiled id (compile once, spawn many).
    rt.spawn(mk(m.clone(), "p1")).unwrap();
    rt.spawn(mk(m, "p2")).unwrap();
    let r1 = rt.actor_ref(&ActorName::new("p1")).unwrap();
    let r2 = rt.actor_ref(&ActorName::new("p2")).unwrap();
    assert_eq!(
        rt.call(&ActorName::new("p1"), "m", b"x".to_vec())
            .await
            .unwrap(),
        b"x"
    );
    assert_eq!(
        rt.call(&ActorName::new("p2"), "m", b"y".to_vec())
            .await
            .unwrap(),
        b"y"
    );

    // §5.2/B3: incarnation ids are opaque + non-sequential (not 1,2,…) yet
    // unique (splitmix64 is a bijection over the counter).
    assert_ne!(r1.incarnation, r2.incarnation);
    assert!(
        r1.incarnation.0 > u64::MAX as u128 || r2.incarnation.0 > u64::MAX as u128,
        "ids must be scrambled across the full u128, not a small counter: {:?} {:?}",
        r1.incarnation,
        r2.incarnation
    );

    // An unknown CompiledId is a fail-fast error.
    assert!(rt.spawn(mk(ModuleRef::CompiledId(999_999), "p3")).is_err());
}

// --- C1: two nodes, request/reply over the loopback transport ------------

#[tokio::test(flavor = "multi_thread")]
async fn c1_two_nodes_request_reply_over_loopback() {
    ensure_fixtures();
    // Node B hosts an echo actor; node A does not have it locally.
    let b = Runtime::new().unwrap();
    b.spawn(spec(wasm("echo-actor", "echo_actor"), "svc", &[]))
        .unwrap();
    let a = Runtime::new().unwrap();
    assert_ne!(a.node_id(), b.node_id(), "nodes have distinct ids");

    // Link them; each end serves the peer's inbound requests.
    let (ea, eb) = girder_runtime::loopback();
    a.connect(b.node_id(), ea);
    b.connect(a.node_id(), eb);

    // A → B by (NodeId, ActorName). B resolves "svc" through its *ordinary*
    // local registry (§5.3 unchanged); the WireMsg is really serialized.
    let r = a
        .call_remote(b.node_id(), "svc", "m", b"ping".to_vec())
        .await
        .expect("remote call");
    assert_eq!(r, b"ping", "cross-node request/reply must round-trip");

    // A remote error (no such actor on B) propagates to the caller.
    assert!(
        a.call_remote(b.node_id(), "nope", "m", b"x".to_vec())
            .await
            .is_err(),
        "unknown remote actor must surface as an error"
    );

    // An unknown peer is a fail-fast error (not a hang).
    assert!(
        a.call_remote(girder_runtime::NodeId(0xDEAD), "svc", "m", b"x".to_vec())
            .await
            .is_err(),
        "unknown peer must error"
    );
}

// --- E3 (S12-net D3): per-peer ACL gates inbound calls -------------------
//
// The cross-node-authorization story S12-net resolved: caps don't cross
// the wire; the runtime applies a per-peer allow-list before an inbound
// request reaches the local registry. Mechanism, not identity — keyed by
// NodeId today; mTLS-derived cert-CN is a follow-up that swaps the key
// type without touching this enforcement path.
#[tokio::test(flavor = "multi_thread")]
async fn c1_remote_call_authorized_by_acl() {
    ensure_fixtures();
    // B hosts both "allowed" and "blocked"; A's ACL only permits "allowed".
    let b = Runtime::new().unwrap();
    b.spawn(spec(wasm("echo-actor", "echo_actor"), "allowed", &[]))
        .unwrap();
    b.spawn(spec(wasm("echo-actor", "echo_actor"), "blocked", &[]))
        .unwrap();
    let a = Runtime::new().unwrap();
    let (ea, eb) = girder_runtime::loopback();
    a.connect(b.node_id(), ea);
    b.connect(a.node_id(), eb);
    // The ACL is set on B for A — B controls which of *its* actors A may
    // reach. (Set on A for B would gate inbound from B → A; we test B's
    // direction here because A is the one calling.)
    b.set_peer_acl(
        a.node_id(),
        girder_runtime::PeerAcl::allow_only(["allowed"]),
    );

    // "allowed" is on the list → succeeds.
    let r = a
        .call_remote(b.node_id(), "allowed", "m", b"ping".to_vec())
        .await
        .expect("ACL must let 'allowed' through");
    assert_eq!(r, b"ping");
}

#[tokio::test(flavor = "multi_thread")]
async fn c1_remote_call_denied_by_acl() {
    ensure_fixtures();
    let b = Runtime::new().unwrap();
    b.spawn(spec(wasm("echo-actor", "echo_actor"), "allowed", &[]))
        .unwrap();
    b.spawn(spec(wasm("echo-actor", "echo_actor"), "blocked", &[]))
        .unwrap();
    let a = Runtime::new().unwrap();
    let (ea, eb) = girder_runtime::loopback();
    a.connect(b.node_id(), ea);
    b.connect(a.node_id(), eb);
    b.set_peer_acl(
        a.node_id(),
        girder_runtime::PeerAcl::allow_only(["allowed"]),
    );

    // "blocked" is not on the list → denied. The error shape matches an
    // unknown-actor reply so the peer cannot probe the ACL's contents.
    let denied = a
        .call_remote(b.node_id(), "blocked", "m", b"x".to_vec())
        .await;
    assert!(
        denied.is_err(),
        "ACL must deny inbound call to 'blocked', got {denied:?}"
    );
}

// --- C1 phase 2: the SAME two-node gate, now over a real TCP socket -------

#[tokio::test(flavor = "multi_thread")]
async fn c1_two_nodes_request_reply_over_tcp() {
    ensure_fixtures();
    // Node B hosts an echo actor; node A does not have it locally.
    let b = Runtime::new().unwrap();
    b.spawn(spec(wasm("echo-actor", "echo_actor"), "svc", &[]))
        .unwrap();
    let a = Runtime::new().unwrap();
    assert_ne!(a.node_id(), b.node_id(), "nodes have distinct ids");

    // A real loopback-interface TCP connection (ephemeral port). One
    // full-duplex socket; `TcpEnd` is symmetric, so a single connection
    // serves both directions — the runtime seam is unchanged from phase 1.
    let listener = girder_runtime::TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let a_end = girder_runtime::tcp_connect(addr).await.unwrap();
    let b_end = listener.accept().await.unwrap();
    a.connect(b.node_id(), a_end);
    b.connect(a.node_id(), b_end);

    // A → B by (NodeId, ActorName), really serialized over the socket and
    // length-framed; B resolves "svc" through its ordinary local registry.
    let r = a
        .call_remote(b.node_id(), "svc", "m", b"ping".to_vec())
        .await
        .expect("remote call over tcp");
    assert_eq!(
        r, b"ping",
        "cross-node request/reply must round-trip over TCP"
    );

    // A remote error (no such actor on B) propagates back through the frame.
    assert!(
        a.call_remote(b.node_id(), "nope", "m", b"x".to_vec())
            .await
            .is_err(),
        "unknown remote actor must surface as an error over TCP"
    );

    // An unknown peer is a fail-fast error, never a hang.
    assert!(
        a.call_remote(girder_runtime::NodeId(0xDEAD), "svc", "m", b"x".to_vec())
            .await
            .is_err(),
        "unknown peer must error"
    );
}

// --- C1 phase 3 (spike S7): the SAME two-node gate, now over real QUIC ----
// Off by default; runs only under `--features quic` (S7 D5).

#[cfg(feature = "quic")]
#[tokio::test(flavor = "multi_thread")]
async fn c1_two_nodes_request_reply_over_quic() {
    ensure_fixtures();
    // Node B hosts an echo actor; node A does not have it locally.
    let b = Runtime::new().unwrap();
    b.spawn(spec(wasm("echo-actor", "echo_actor"), "svc", &[]))
        .unwrap();
    let a = Runtime::new().unwrap();
    assert_ne!(a.node_id(), b.node_id(), "nodes have distinct ids");

    // A real QUIC connection on the loopback interface (ephemeral port,
    // throwaway self-signed cert — S7 D3). One client-opened bi-stream
    // carries the same Envelope framing as TCP; the runtime seam (connect /
    // call_remote / PeerLink) is byte-for-byte the phases 1-2 code.
    let listener = girder_runtime::QuicListener::bind("127.0.0.1:0".parse().unwrap())
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    // The server must drive accept() for the client handshake to complete.
    let accept = tokio::spawn(async move { listener.accept().await.unwrap() });
    let a_end = girder_runtime::quic_connect(addr).await.unwrap();
    let b_end = accept.await.unwrap();
    a.connect(b.node_id(), a_end);
    b.connect(a.node_id(), b_end);

    // A → B by (NodeId, ActorName), really serialized over QUIC; B resolves
    // "svc" through its ordinary local registry.
    let r = a
        .call_remote(b.node_id(), "svc", "m", b"ping".to_vec())
        .await
        .expect("remote call over quic");
    assert_eq!(
        r, b"ping",
        "cross-node request/reply must round-trip over QUIC"
    );

    // A remote error (no such actor on B) propagates back through the frame.
    assert!(
        a.call_remote(b.node_id(), "nope", "m", b"x".to_vec())
            .await
            .is_err(),
        "unknown remote actor must surface as an error over QUIC"
    );

    // An unknown peer is a fail-fast error, never a hang.
    assert!(
        a.call_remote(girder_runtime::NodeId(0xDEAD), "svc", "m", b"x".to_vec())
            .await
            .is_err(),
        "unknown peer must error"
    );
}

// --- S8: cross-node failure detection v1 (peer-down, observation-only) ----
// Deterministic over loopback; PeerDown is emitted purely from
// `serve_next() → None`, which is transport-agnostic — the TCP/QUIC
// link-death → None path is already gated by the transport unit tests
// `{tcp,quic}_connection_drop_fails_fast` (S8 D2/D5).

#[tokio::test(flavor = "multi_thread")]
async fn c1_peer_down_observed() {
    let a = Runtime::new().unwrap();
    let b_id = girder_runtime::NodeId(0xB);

    let (ea, eb) = girder_runtime::loopback();
    // Subscribe BEFORE the link dies (node-scoped, observation-only — §2.3:
    // no remote restart; this is not the local MonitorEvent path).
    let mut down = a.monitor_peer(b_id);
    a.connect(b_id, ea);

    // Kill the peer end → A's serve loop sees `serve_next() → None`.
    drop(eb);

    let evt = timeout(SLOW, down.recv())
        .await
        .expect("PeerDown must arrive, not hang")
        .expect("monitor channel live");
    assert_eq!(
        evt,
        girder_runtime::PeerDown { node: b_id },
        "a dead peer link must surface as a node-scoped PeerDown"
    );

    // The peer is dropped from the table → a fresh remote call fails fast.
    assert!(
        a.call_remote(b_id, "svc", "m", b"x".to_vec())
            .await
            .is_err(),
        "after PeerDown a remote call must fail fast, never hang"
    );
}

// --- S9: cross-node actor monitor — a remote actor's Down is observed ----
// BEAM `monitor` subset (§2.3): B's *own* supervisor owns restart; A only
// observes. Mirrors the local supervision Down test, but the Down crosses
// the link via the `@sub`/`@evt` runtime control vocabulary.

#[tokio::test(flavor = "multi_thread")]
async fn c1_remote_actor_down_observed() {
    ensure_fixtures();
    let a = Runtime::new().unwrap();
    let b = Runtime::new().unwrap();
    let (a_id, b_id) = (a.node_id(), b.node_id());

    // B hosts a faulty "svc"; its local supervisor bounds restarts at 2.
    let mut s = spec(wasm("faulty-actor", "faulty_actor"), "svc", &[]);
    s.budgets.restart_limit = 2;
    b.spawn(s).unwrap();

    // One loopback pair: A→B carries @sub + the trap calls; B→A carries @evt.
    let (ea, eb) = girder_runtime::loopback();
    a.connect(b_id, ea);
    b.connect(a_id, eb);

    // Subscribe across the node boundary. The await returns only after B's
    // forwarder is subscribed to its local supervisor (no early-event race).
    let mut rx = a
        .monitor_remote(b_id, ActorName::new("svc"))
        .await
        .expect("remote subscribe");

    // Drive crashes from A; B's local supervisor restarts then (past the
    // limit) declares Down — which must arrive on A as a real Trap failure.
    let down = loop {
        let _ = a.call_remote(b_id, "svc", "x", b"trap".to_vec()).await;
        match timeout(SLOW, rx.recv())
            .await
            .expect("a remote MonitorEvent must arrive, not hang")
            .expect("remote-monitor channel live")
        {
            MonitorEvent::Restarted { name, .. } => {
                assert_eq!(name.0, "svc", "restart event must be for svc");
                continue;
            }
            MonitorEvent::Down { name, reason, .. } => {
                assert_eq!(name.0, "svc", "down event must be for svc");
                break reason;
            }
        }
    };
    assert!(
        matches!(
            down,
            girder_core::Termination::Failed(girder_core::FailureClass::Trap(_))
        ),
        "the remote actor's real fault class must cross the node boundary, got {down:?}"
    );
}

// --- S10: supervised relocation — respawn the SpawnSpec on a new node ----
// NOT transparent migration (§2.3): no state transfer, new incarnation,
// addressing stays explicit. §8.5 restart across the node boundary,
// failure-driven via the S9 detector.

#[tokio::test(flavor = "multi_thread")]
async fn c1_relocation_respawns_on_target() {
    ensure_fixtures();
    let a = Runtime::new().unwrap(); // observer
    let b = Runtime::new().unwrap(); // original host
    let c = Runtime::new().unwrap(); // relocation target (already resolves the module)
    let (a_id, b_id) = (a.node_id(), b.node_id());

    let mut svc = spec(wasm("faulty-actor", "faulty_actor"), "svc", &[]);
    svc.budgets.restart_limit = 2;
    b.spawn(svc.clone()).unwrap();
    // B's authoritative local supervisor stream — used only to *pace* the
    // crash driver deterministically (one trap per observed event), exactly
    // as `c1_remote_actor_down_observed` does.
    let mut bmon = b.monitor(&ActorName::new("svc")).unwrap();

    let (ea, eb) = girder_runtime::loopback();
    a.connect(b_id, ea);
    b.connect(a_id, eb);

    // S9: observe svc's lifecycle on B; S10: relocate it onto C on failure.
    let rx = a
        .monitor_remote(b_id, ActorName::new("svc"))
        .await
        .expect("remote subscribe");
    let reloc = Runtime::relocate_on_down(c.clone(), svc.clone(), rx);

    // Drive crashes, paced by B's local supervisor, until svc is Down on B.
    loop {
        let _ = a.call_remote(b_id, "svc", "x", b"trap".to_vec()).await;
        match timeout(SLOW, bmon.recv())
            .await
            .expect("a B supervisor event must arrive")
            .expect("B monitor live")
        {
            MonitorEvent::Restarted { .. } => continue,
            MonitorEvent::Down { .. } => break,
        }
    }

    // The relocation watcher must respawn svc on C (fresh incarnation).
    let relocated = timeout(SLOW, reloc)
        .await
        .expect("relocation must occur, not hang")
        .expect("relocation task joined")
        .expect("svc respawned on C");
    assert_eq!(relocated.name.0, "svc", "relocated actor keeps its name");

    // The relocated incarnation serves locally on C…
    assert_eq!(
        timeout(SLOW, c.call(&ActorName::new("svc"), "m", b"ok".to_vec()))
            .await
            .expect("call C svc")
            .expect("svc on C serves"),
        b"ok",
        "the relocated actor serves under a fresh incarnation on the target"
    );

    // …and addressing stays explicit (§5.3): B's name is NOT silently
    // rebound — svc is gone on B, not retargeted to C.
    assert!(
        a.call_remote(b_id, "svc", "m", b"ok".to_vec())
            .await
            .is_err(),
        "no silent cross-node rebinding — B's svc is down, not retargeted"
    );
}

// --- S11: the failure detector catches a WEDGED-but-connected peer ------
// The decisive new power over S8: the link is never closed (we hold the
// peer end), so `serve_next()→None` never fires — only the heartbeat can
// detect that nobody is answering. Drives the existing PeerDown path.

#[tokio::test(flavor = "multi_thread")]
async fn c1_membership_detects_wedged_peer() {
    let a = Runtime::new().unwrap();
    let b_id = girder_runtime::NodeId(0xB);

    // Connect A→B, then keep B's end alive but NEVER serve it: pings are
    // delivered into B's queue and never answered, yet the link stays open
    // (dropping `_wedged` would close it → that's the S8 path, not this).
    let (ea, eb) = girder_runtime::loopback();
    a.connect(b_id, ea);
    let _wedged = eb;

    let mut mem = a.monitor_membership();
    let mut pd = a.monitor_peer(b_id);

    a.join_membership(
        &[b_id],
        girder_runtime::MembershipConfig {
            interval: Duration::from_millis(50),
            suspect_after: 1,
            down_after: 2,
        },
    );

    // The view must pass through Suspect before the terminal Down.
    let mut saw_suspect = false;
    loop {
        let ev = timeout(SLOW, mem.recv())
            .await
            .expect("a membership transition must arrive, not hang")
            .expect("membership channel live");
        assert_eq!(ev.node, b_id, "event is for the wedged peer");
        match ev.state {
            girder_runtime::MembershipState::Suspect => saw_suspect = true,
            girder_runtime::MembershipState::Down => break,
            girder_runtime::MembershipState::Up => {}
        }
    }
    assert!(
        saw_suspect,
        "must transit Up→Suspect→Down, not jump to Down"
    );

    // …and the same Down funnels through the existing S8 PeerDown path
    // (so S10 relocation composes for free) — without any link close.
    let pdown = timeout(SLOW, pd.recv())
        .await
        .expect("PeerDown must fire from the heartbeat timeout")
        .expect("peer-monitor channel live");
    assert_eq!(
        pdown,
        girder_runtime::PeerDown { node: b_id },
        "heartbeat-detected down must drive the existing PeerDown"
    );

    // A fresh remote call now fails fast (peer dropped by the funnel).
    assert!(
        a.call_remote(b_id, "svc", "m", b"x".to_vec())
            .await
            .is_err(),
        "after membership Down a remote call must fail fast"
    );
}

// --- E1: tvm host-side enforcement for untrusted tvm actors --------------
//
// T1 ph.3 found that tvm faults *can't* be fatal-and-restartable as a class
// because `SharedTvmHost` outlives the incarnation — a restart can't free
// substrate-wide exhaustion. E1's finding (after the tvm-wasm
// `PerActorTvmHost` upstream change): the *per-actor* portion of the
// outstanding bytes CAN be freed by a restart (the new incarnation drops
// its own regions), so a per-actor budget overrun is genuinely
// fatal-and-restartable. This gate proves it: a tight 128-byte tvm budget
// rejects a 1 KiB write; the runtime reclassifies the host-import-level
// `AllocationFailed` as fatal `ResourceExhausted` and supervises.
#[tokio::test(flavor = "multi_thread")]
async fn e1_tvm_untrusted_budget_overrun_resource_exhausted() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    let mut s = spec(wasm("tvm-actor", "tvm_actor"), "untrusted", &[]);
    s.exec_mode = ExecMode::Tvm;
    s.budgets.max_tvm_outstanding_bytes = 128; // tight per-actor cap
    s.budgets.restart_limit = 0; // go Down on the first overrun
    rt.spawn(s).unwrap();
    let mut mon = rt.monitor(&ActorName::new("untrusted")).unwrap();

    // 1 KiB > 128 B → PerActorTvmHost denies the alloc → overrun=true.
    // Post-turn, TvmTurnActorInstance reclassifies as a fatal
    // `DeadlineExceededError("tvm budget")`, which `classify_failure`
    // maps to ResourceExhausted (since it's a memory budget, not a time
    // budget — same marker type, different classification arm).
    let payload = vec![b'x'; 1024];
    let _ = rt
        .call(&ActorName::new("untrusted"), "write", payload)
        .await;

    let evt = timeout(SLOW, mon.recv())
        .await
        .expect("monitor recv timed out")
        .expect("monitor channel closed");
    match evt {
        MonitorEvent::Down {
            reason:
                girder_core::Termination::Failed(girder_core::FailureClass::ResourceExhausted(_)),
            ..
        } => {}
        other => panic!("expected Down{{Failed(ResourceExhausted)}}, got {other:?}"),
    }
}

// --- T1: tvm-wasm memory substrate wired into a Girder actor (spike S5) ----

#[tokio::test(flavor = "multi_thread")]
async fn t1_tvm_actor_roundtrips_a_region() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    let mut s = spec(wasm("tvm-actor", "tvm_actor"), "tv", &[]);
    s.exec_mode = ExecMode::Tvm; // tvm-actor world; tvm:memory wired in
    rt.spawn(s).unwrap();

    // The payload round-trips create-region → alloc → write → read, entirely
    // through the tvm-wasm host, under the ordinary Girder runtime/scheduler/
    // supervisor and request/reply path (§5.4 contract unchanged).
    let r = timeout(
        SLOW,
        rt.call(&ActorName::new("tv"), "m", b"payload-through-tvm".to_vec()),
    )
    .await
    .expect("tvm call timed out")
    .expect("tvm actor reply");
    assert_eq!(
        r, b"payload-through-tvm",
        "payload must round-trip through a tvm-wasm region"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn t1_tvm_two_actors_share_one_substrate() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    // Two distinct tvm actors on the SAME runtime → same `SharedTvmHost`.
    for n in ["wr", "rd"] {
        let mut s = spec(wasm("tvm-actor", "tvm_actor"), n, &[]);
        s.exec_mode = ExecMode::Tvm;
        rt.spawn(s).unwrap();
    }

    // Actor "wr" writes a region and returns its handle.
    let handle = timeout(
        SLOW,
        rt.call(
            &ActorName::new("wr"),
            "write",
            b"cross-actor-region".to_vec(),
        ),
    )
    .await
    .expect("write timed out")
    .expect("write reply");
    assert_eq!(handle.len(), 12, "packed (region,gen,offset,len)");

    // A *different* actor reads that same region by handle — only possible
    // because both share the runtime's one tvm substrate (the point of
    // integrating tvm-wasm: the §19.2 data plane, cross-actor, no re-copy).
    let got = timeout(SLOW, rt.call(&ActorName::new("rd"), "read", handle))
        .await
        .expect("read timed out")
        .expect("read reply");
    assert_eq!(
        got, b"cross-actor-region",
        "a region written by one actor must be readable by another via the shared substrate"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn t1_tvm_region_survives_spill_and_load() {
    ensure_fixtures();
    // Unique disk-backed substrate (std only — no extra dep); pid+nanos so
    // parallel test binaries never collide.
    let dir = std::env::temp_dir().join(format!(
        "girder-tvm-spill-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let rt = Runtime::new_tvm_spill(&dir).unwrap();
    for n in ["wr", "rd"] {
        let mut s = spec(wasm("tvm-actor", "tvm_actor"), n, &[]);
        s.exec_mode = ExecMode::Tvm;
        rt.spawn(s).unwrap();
    }

    let payload = b"survives-a-spill-roundtrip".to_vec();
    // Spillable region kind (HotHeap is policy-pinned, see fixture).
    let handle = timeout(
        SLOW,
        rt.call(&ActorName::new("wr"), "write-spillable", payload.clone()),
    )
    .await
    .expect("write timed out")
    .expect("write");
    assert_eq!(handle.len(), 12);

    // Spill the region to the host backing store (memory freed), then load
    // it back — the tvm-wasm lifecycle SIR (§13.3) structurally cannot do.
    let sp = timeout(
        SLOW,
        rt.call(&ActorName::new("wr"), "spill", handle.clone()),
    )
    .await
    .expect("spill timed out")
    .expect("spill");
    assert_eq!(sp, b"spilled");
    let ld = timeout(SLOW, rt.call(&ActorName::new("wr"), "load", handle.clone()))
        .await
        .expect("load timed out")
        .expect("load");
    assert_eq!(ld, b"loaded");

    // A *different* actor reads the same region after the spill/load cycle:
    // the data survived a disk round-trip AND is still shared across actors
    // (the §19.2 data plane: lifecycle-managed, cross-actor, under Girder).
    let got = timeout(SLOW, rt.call(&ActorName::new("rd"), "read", handle))
        .await
        .expect("read timed out")
        .expect("read");
    assert_eq!(
        got, payload,
        "region data must survive spill->load and stay cross-actor visible"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test(flavor = "multi_thread")]
async fn t1_tvm_fault_is_graceful_and_typed() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    let mut s = spec(wasm("tvm-actor", "tvm_actor"), "fz", &[]);
    s.exec_mode = ExecMode::Tvm;
    rt.spawn(s).unwrap();

    // A 12-byte handle (region_id, generation, offset, len LE) pointing at a
    // region that does not exist → tvm rejects it. The fault must surface
    // cleanly and the actor must SURVIVE (a tvm fault is never
    // incarnation-fatal: SharedTvmHost outlives the incarnation, so a
    // restart cannot remediate it — §8.4 rationale, contrast §13.2).
    let bogus = vec![0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0];
    let e = timeout(SLOW, rt.call(&ActorName::new("fz"), "read", bogus))
        .await
        .expect("read timed out")
        .expect_err("a bad handle must be an error");
    match e {
        CallError::CalleeFailed(m) => {
            assert!(m.starts_with("tvm "), "taxonomy-prefixed, got: {m}");
            assert!(
                !m.contains("ActorError") && !m.contains("Internal("),
                "no nested Debug leak, got: {m}"
            );
        }
        other => panic!("expected CalleeFailed, got {other:?}"),
    }

    // The same incarnation still serves — the fault was graceful, not fatal.
    let ok = timeout(
        SLOW,
        rt.call(&ActorName::new("fz"), "m", b"still-alive".to_vec()),
    )
    .await
    .expect("post-fault call timed out")
    .expect("actor must survive a tvm fault");
    assert_eq!(ok, b"still-alive", "actor survives a tvm fault (graceful)");
}

#[tokio::test(flavor = "multi_thread")]
async fn t1_tvm_region_to_region_copy() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    let mut s = spec(wasm("tvm-actor", "tvm_actor"), "cp", &[]);
    s.exec_mode = ExecMode::Tvm;
    rt.spawn(s).unwrap();

    // The actor moves the payload region A -> region B via `copy-region`
    // (host scratch only, never through guest linear memory — the §19.2
    // bulk-movement path, spike S6 D1) and reads B back. Correctness of
    // that path under the runtime/supervisor is the gate; the copy-count
    // win is asserted by tvm-wasm's own benches (S6 D3 / §18).
    let payload = b"region-to-region-no-guest-roundtrip".to_vec();
    let got = timeout(
        SLOW,
        rt.call(&ActorName::new("cp"), "copy", payload.clone()),
    )
    .await
    .expect("copy timed out")
    .expect("copy reply");
    assert_eq!(
        got, payload,
        "copy-region must move bytes A->B intact, host-side"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn s6b_raw_tvm_round_trips_via_raw_imports() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    // Trusted core-module actor on the tvm-wasm RAW imports fast path
    // (module `tvm`, plain core-wasm calls, 1 host copy, no canonical ABI).
    // Host owns a per-actor 64 KiB region; the guest round-trips `n` bytes
    // through it via raw alloc/write/read and returns their checksum.
    rt.spawn_tvm_raw(
        ActorName::new("rawtvm"),
        &tvm_raw_wat(),
        1 << 16,
        Budgets::default(),
    )
    .unwrap();

    let n: u64 = 4096;
    let reply = timeout(
        SLOW,
        rt.call(&ActorName::new("rawtvm"), "go", n.to_le_bytes().to_vec()),
    )
    .await
    .expect("raw-tvm call timed out")
    .expect("raw-tvm reply");
    let got = u64::from_le_bytes(reply.try_into().expect("8-byte checksum"));
    // Reference: the guest writes byte i = i & 0xff, so the round-tripped
    // checksum is the sum of those — proving the bytes really traversed the
    // tvm region via the raw path (not a no-op).
    let expected: u64 = (0..n).map(|i| i & 0xff).sum();
    assert_eq!(
        got, expected,
        "bytes must round-trip through the tvm region via raw imports"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn s6c_imported_memory_zero_copy_reduce() {
    ensure_fixtures();
    // A dataset the host writes into a tvm ImportedRegion; the guest
    // XOR-reduces it IN PLACE via its directly-imported memory (true
    // zero-copy — no host call, no canonical ABI), like SIR but the region
    // is tvm-managed. Same reduce-vs-serial-reference shape as m3_sir.
    const N: usize = 4096; // u64s
    let mut data = Vec::with_capacity(N * 8);
    let mut expected = 0u64;
    for i in 0..N as u64 {
        let v = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        expected ^= v;
        data.extend_from_slice(&v.to_le_bytes());
    }
    let rt = Runtime::new().unwrap();
    rt.spawn_tvm_imported(
        ActorName::new("imp"),
        &tvm_imported_wat(),
        data,
        Budgets::default(),
    )
    .unwrap();

    // (offset_bytes=0, count=N) — reduce the whole host-filled region.
    let mut req = 0u64.to_le_bytes().to_vec();
    req.extend_from_slice(&(N as u64).to_le_bytes());
    let reply = timeout(SLOW, rt.call(&ActorName::new("imp"), "reduce", req))
        .await
        .expect("imported-tvm call timed out")
        .expect("imported-tvm reply");
    let got = u64::from_le_bytes(reply.try_into().expect("8-byte result"));
    assert_eq!(
        got, expected,
        "guest must XOR-reduce the host-filled tvm region in place (zero-copy)"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn s6b_raw_shared_cross_actor() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    // One region in the runtime's SHARED tvm substrate (the same
    // SharedTvmHost component tvm actors use). Raw imports expose no
    // `create` — the host pre-creates it.
    let region = rt.create_tvm_region(1 << 16).unwrap();
    for n in ["wA", "rB"] {
        rt.spawn_tvm_raw_shared(ActorName::new(n), &tvm_raw_shared_wat(), Budgets::default())
            .unwrap();
    }
    let n: u64 = 4096;

    // Actor A raw-allocs+writes the shared region; returns the packed handle.
    let mut wreq = (region as u64).to_le_bytes().to_vec();
    wreq.extend_from_slice(&n.to_le_bytes());
    let h = timeout(SLOW, rt.call(&ActorName::new("wA"), "write", wreq))
        .await
        .expect("write timed out")
        .expect("shared-raw write");
    let packed = u64::from_le_bytes(h.try_into().expect("8-byte handle"));
    assert_ne!(packed, 0, "alloc/write produced a handle");

    // A *different* raw actor reads that handle via the SAME shared
    // substrate (upstream add_raw_shared) — cross-actor raw visibility,
    // no per-store cached-memory corruption.
    let mut rreq = packed.to_le_bytes().to_vec();
    rreq.extend_from_slice(&n.to_le_bytes());
    let sum = timeout(SLOW, rt.call(&ActorName::new("rB"), "read", rreq))
        .await
        .expect("read timed out")
        .expect("shared-raw read");
    let got = u64::from_le_bytes(sum.try_into().expect("8-byte checksum"));
    let expected: u64 = (0..n).map(|i| i & 0xff).sum();
    assert_eq!(
        got, expected,
        "actor B must read exactly what actor A wrote, via the shared raw substrate"
    );
}

// --- S12: control plane as a wasm actor (spike S12 / D5) ------------------

/// A `girder:host/ctl` driver that does nothing — used where the gate exercises
/// `on_child_exit` directly and no group is configured, so no host call fires.
struct NoopDriver;
impl girder_wasmtime::ControlDriver for NoopDriver {
    fn restart(&self, _name: &str) {}
    fn stop(&self, _name: &str) {}
    fn is_up(&self, _name: &str) -> bool {
        true
    }
    fn deliver(&self, _to: &str, _message_type: &str, _payload: Vec<u8>) {}
    fn instantiate(&self, _template: &str, _name: &str) {}
}

/// D5a — the seam in isolation: a wasm **control-actor** (the `girder:control`
/// world) makes the supervisor's restart-vs-escalate decision. This proves the
/// S12 thesis at the smallest scope — *a wasm component returns a supervision
/// decision the host could execute* — before any supervisor wiring (D5b).
///
/// The policy limit is configured via `init` args (here 2). The control-actor
/// is a stateless policy function: the host passes the running restart count,
/// the wasm applies the rule (S12 D2). So the boundary the test drives is the
/// real one the supervisor will use in D5b.
#[tokio::test(flavor = "multi_thread")]
async fn c12_control_actor_decides() {
    ensure_fixtures();
    let engine = GirderEngine::new().unwrap();
    // Phase 6.5.e Session 4: control-actor runs on wasmos-native
    // path; load through load_component_wasmos.
    let compiled = engine
        .load_component_wasmos(&wasm("control-actor", "control_actor"))
        .await
        .unwrap();
    // Policy limit = 2 (set through `init`, not baked host-side).
    let mut ctrl = ControlActorInstance::spawn(
        &engine,
        &compiled,
        b"limit=2",
        std::sync::Arc::new(NoopDriver),
    )
    .await
    .unwrap();

    // restarts 1,2 → Restart (within the wasm policy limit).
    for r in 1..=2 {
        assert_eq!(
            ctrl.on_child_exit("svc", &FailureClass::Trap("x".into()), r)
                .await
                .unwrap(),
            ControlDecision::Restart,
            "restart #{r} is within the wasm policy limit (2)"
        );
    }
    // restart 3 → Escalate (the wasm policy, not the host, drew the line).
    assert_eq!(
        ctrl.on_child_exit("svc", &FailureClass::Trap("x".into()), 3)
            .await
            .unwrap(),
        ControlDecision::Escalate,
        "exceeding the wasm policy limit escalates"
    );
    // Class-aware policy — what a flat native limit cannot express. A resource
    // blowout or a blown deadline is non-retryable, and an operator kill is
    // policy, not a fault: all escalate immediately, regardless of count.
    assert_eq!(
        ctrl.on_child_exit("svc", &FailureClass::ResourceExhausted("mem".into()), 1)
            .await
            .unwrap(),
        ControlDecision::Escalate,
        "a resource blowout is non-retryable — escalate even at count 1"
    );
    assert_eq!(
        ctrl.on_child_exit("svc", &FailureClass::DeadlineExceeded, 1)
            .await
            .unwrap(),
        ControlDecision::Escalate,
        "a wedged (deadline) actor is non-retryable — escalate even at count 1"
    );
    assert_eq!(
        ctrl.on_child_exit("svc", &FailureClass::SupervisorKilled, 1)
            .await
            .unwrap(),
        ControlDecision::Escalate,
        "an operator kill is policy, not a fault — escalate"
    );
}

/// D5c — the *payoff*: a class-aware policy the native flat `restart_limit`
/// structurally cannot express. One control-actor governs two actors; traps
/// are retryable up to the wasm limit (2) while a resource blowout escalates
/// on the first failure — different outcomes for different `FailureClass`es,
/// from the same policy, with the native limit set high (50) so it cannot be
/// the thing drawing either line.
#[tokio::test(flavor = "multi_thread")]
async fn c12_class_aware_policy() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.set_control_actor(&wasm("control-actor", "control_actor"), &[2])
        .await
        .unwrap();
    // Native limit high for both actors — so any line drawn below is the wasm
    // policy's, not the native limit's.
    let native_limit = 50;

    // Actor A: repeated traps → restarted up to the wasm trap-limit (2).
    let mut a = spec(wasm("faulty-actor", "faulty_actor"), "svc-trap", &[]);
    a.budgets.restart_limit = native_limit;
    rt.spawn(a).unwrap();
    let mut amon = rt.monitor(&ActorName::new("svc-trap")).unwrap();
    let mut trap_restarts = 0u32;
    loop {
        let _ = rt
            .call(&ActorName::new("svc-trap"), "x", b"trap".to_vec())
            .await;
        match timeout(SLOW, amon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => {
                trap_restarts += 1;
                continue;
            }
            MonitorEvent::Down { .. } => break,
        }
    }
    assert_eq!(
        trap_restarts, 2,
        "traps are retryable up to the wasm policy limit (2)"
    );

    // Actor B: a single resource blowout → escalated immediately (0 restarts),
    // though both the native limit (50) and the trap policy (2) would allow more.
    let mut b = spec(wasm("faulty-actor", "faulty_actor"), "svc-oom", &[]);
    b.budgets.restart_limit = native_limit;
    b.budgets.max_linear_memory_bytes = 8 * 1024 * 1024; // 8 MiB; the 64 MiB alloc trips it
    rt.spawn(b).unwrap();
    let mut bmon = rt.monitor(&ActorName::new("svc-oom")).unwrap();
    let mut oom_restarts = 0u32;
    let down = loop {
        let _ = rt
            .call(&ActorName::new("svc-oom"), "x", b"oom".to_vec())
            .await;
        match timeout(SLOW, bmon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => {
                oom_restarts += 1;
                continue;
            }
            MonitorEvent::Down { reason, .. } => break reason,
        }
    };
    assert_eq!(
        oom_restarts, 0,
        "a resource blowout is non-retryable under the wasm policy — escalate at once"
    );
    assert!(
        matches!(
            down,
            girder_core::Termination::Failed(FailureClass::ResourceExhausted(_))
        ),
        "the terminal class is ResourceExhausted — the policy branched on the class"
    );
}

/// The control plane governs a *non-component* supervisor too. `set_control_actor`
/// is wired through every supervisor flavor via the shared `should_escalate`
/// helper; this proves it on the SIR (core-module) path, which has nothing to do
/// with the component world. Same proof shape as D5b: native limit high (50),
/// wasm policy limit 2 ⇒ Down after exactly 2 restarts.
#[tokio::test(flavor = "multi_thread")]
async fn c12_control_governs_sir_supervisor() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.set_control_actor(&wasm("control-actor", "control_actor"), &[2])
        .await
        .unwrap();

    // One page of region content; the trap fires before any read, so the
    // contents are irrelevant — only the region's existence matters.
    let region = rt.create_region(&[0u8; 65536]).unwrap();
    let budgets = Budgets {
        restart_limit: 50, // native limit high; the wasm policy must govern
        ..Budgets::default()
    };
    let name = ActorName::new("sir-svc");
    rt.spawn_sir(name.clone(), &sir_wat(), region, budgets)
        .unwrap();
    let mut mon = rt.monitor(&name).unwrap();

    // 16-byte SIR request (offset_le, count_le); count = u64::MAX is the WAT
    // trap sentinel.
    let mut trap = 0u64.to_le_bytes().to_vec();
    trap.extend_from_slice(&u64::MAX.to_le_bytes());

    let mut restarts = 0u32;
    let down = loop {
        let _ = rt.call(&name, "x", trap.clone()).await;
        match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => {
                restarts += 1;
                continue;
            }
            MonitorEvent::Down { reason, .. } => break reason,
        }
    };
    assert_eq!(
        restarts, 2,
        "the wasm control-actor governs the SIR supervisor too (policy limit 2, not native 50)"
    );
    assert!(
        matches!(
            down,
            girder_core::Termination::Failed(FailureClass::Trap(_))
        ),
        "terminal Down carries the real failure class"
    );
}

/// S12 #2a — the runtime's first external actor-control primitive, and the
/// foundation the *acting* control plane (one-for-all) will build on. A healthy
/// actor is stopped from outside its own supervisor; it ends terminally with
/// `SupervisorKilled` (never restarted — a stop is policy, not a fault) and its
/// name is gone. This finally produces the long-defined-but-unused
/// `SupervisorKilled`.
#[tokio::test(flavor = "multi_thread")]
async fn c12_stop_actor_supervisor_killed() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.spawn(spec(wasm("echo-actor", "echo_actor"), "svc", &[]))
        .unwrap();
    let mut mon = rt.monitor(&ActorName::new("svc")).unwrap();

    // Healthy and serving first.
    assert_eq!(
        rt.call(&ActorName::new("svc"), "m", b"ping".to_vec())
            .await
            .unwrap(),
        b"ping"
    );

    // External stop → terminal SupervisorKilled, never a restart.
    assert!(
        rt.stop_actor(&ActorName::new("svc")),
        "stop_actor finds the live actor"
    );
    // A stop closes the mailbox → terminal Down directly; no restart precedes it.
    let reason = match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { .. } => panic!("a stop must never restart the actor"),
        MonitorEvent::Down { reason, .. } => reason,
    };
    assert!(
        matches!(
            reason,
            girder_core::Termination::Failed(FailureClass::SupervisorKilled)
        ),
        "a stop yields a terminal SupervisorKilled, got {reason:?}"
    );

    // The name is gone — not restarted, not retargeted (§5.3).
    assert!(
        rt.actor_ref(&ActorName::new("svc")).is_none(),
        "a stopped actor is unregistered"
    );
    assert!(
        matches!(
            rt.call(&ActorName::new("svc"), "m", b"x".to_vec()).await,
            Err(CallError::NoSuchActor)
        ),
        "a stopped actor no longer resolves"
    );

    // Stopping an already-gone actor is a no-op.
    assert!(
        !rt.stop_actor(&ActorName::new("svc")),
        "stopping an absent actor returns false"
    );
}

/// S12 #2b — the restart counterpart to stop, and the second primitive the
/// `girder:host` pass-through will expose for one-for-all. An external restart
/// *cycles* the incarnation (a `Restarted` event, fresh `IncarnationId`) without
/// terminating the supervisor; it is a deliberate restart, not a fault.
#[tokio::test(flavor = "multi_thread")]
async fn c12_restart_actor_cycles_incarnation() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.spawn(spec(wasm("echo-actor", "echo_actor"), "svc", &[]))
        .unwrap();
    let mut mon = rt.monitor(&ActorName::new("svc")).unwrap();

    assert_eq!(
        rt.call(&ActorName::new("svc"), "m", b"ping".to_vec())
            .await
            .unwrap(),
        b"ping"
    );
    let old = rt.actor_ref(&ActorName::new("svc")).unwrap();

    // External restart → a cycle (Restarted), not a Down.
    assert!(
        rt.restart_actor(&ActorName::new("svc")),
        "restart_actor finds the live actor"
    );
    let (o, n) = match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { old, new, .. } => (old, new),
        e => panic!("expected Restarted, got {e:?}"),
    };
    assert_ne!(o, n, "a restart mints a new incarnation");
    assert_eq!(
        o, old.incarnation,
        "the cycle starts from the live incarnation"
    );

    // The fresh incarnation serves.
    assert_eq!(
        timeout(
            SLOW,
            rt.call(&ActorName::new("svc"), "m", b"again".to_vec())
        )
        .await
        .unwrap()
        .unwrap(),
        b"again"
    );
    // The pre-restart ref is stale, not retargeted (§5.3).
    assert!(matches!(
        rt.call_ref(&old, "m", b"x".to_vec()).await,
        Err(CallError::StaleReference)
    ));
}

/// D5b — the seam end to end: a wasm control-actor governs a *real* component
/// supervisor's restart-vs-escalate decision. The proof is that the **native**
/// restart limit is set absurdly high (1000) while the **wasm** policy limit is
/// 2 — so the actor going `Down` after exactly two restarts can only mean the
/// wasm decision, not the native limit, was authoritative. This is S12 D5: a
/// wasm component made a supervision decision the native host executed, while
/// the data plane (message routing, scheduling) stayed entirely native.
#[tokio::test(flavor = "multi_thread")]
async fn c12_wasm_supervisor_restart_decision() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    // The wasm control plane sets the policy: restart-intensity limit = 2.
    rt.set_control_actor(&wasm("control-actor", "control_actor"), &[2])
        .await
        .unwrap();

    // Native limit set absurdly high: if the native path were governing, the
    // actor would restart ~1000 times. Down after 2 restarts ⇒ wasm governed.
    let mut s = spec(wasm("faulty-actor", "faulty_actor"), "svc", &[]);
    s.budgets.restart_limit = 1000;
    rt.spawn(s).unwrap();
    let mut mon = rt.monitor(&ActorName::new("svc")).unwrap();

    // Drive crashes paced by the supervisor's own stream (one trap per observed
    // event), counting restarts until the actor is Down for good.
    let mut restarts = 0u32;
    let down = loop {
        let _ = rt.call(&ActorName::new("svc"), "x", b"trap".to_vec()).await;
        match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => {
                restarts += 1;
                continue;
            }
            MonitorEvent::Down { reason, .. } => break reason,
        }
    };

    assert_eq!(
        restarts, 2,
        "the wasm control-actor's limit (2) governed, not the native limit (1000)"
    );
    assert!(
        matches!(
            down,
            girder_core::Termination::Failed(FailureClass::Trap(_))
        ),
        "terminal Down still carries the real failure class"
    );
}

/// S12 #2b — the culmination: the control plane *acts*, not just advises. A wasm
/// control-actor imports `girder:host/ctl` and, on a group member's failure,
/// calls `host.restart(sibling)` to drive **one-for-all** supervision. The
/// runtime stays flat one-for-one; the group topology lives entirely in the
/// wasm policy. Proof: only `a` is ever crashed, yet healthy `b` and `c` are
/// restarted — which can only happen if the control-actor drove the host.
#[tokio::test(flavor = "multi_thread")]
async fn c12_one_for_all_restarts_siblings() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    // The group membership is the control-actor's policy state, not the
    // runtime's — the runtime has no notion of supervisor groups.
    rt.set_control_actor(&wasm("control-actor", "control_actor"), b"group=a,b,c")
        .await
        .unwrap();

    for n in ["a", "b", "c"] {
        rt.spawn(spec(wasm("faulty-actor", "faulty_actor"), n, &[]))
            .unwrap();
    }
    let mut amon = rt.monitor(&ActorName::new("a")).unwrap();
    let mut bmon = rt.monitor(&ActorName::new("b")).unwrap();
    let mut cmon = rt.monitor(&ActorName::new("c")).unwrap();

    // All three serve.
    for n in ["a", "b", "c"] {
        assert_eq!(
            rt.call(&ActorName::new(n), "m", b"ok".to_vec())
                .await
                .unwrap(),
            b"ok"
        );
    }

    // Crash only `a`. Its on_child_exit drives host.restart("b") + host.restart("c")
    // and returns Restart for `a` → the whole group cycles.
    let _ = rt.call(&ActorName::new("a"), "x", b"trap".to_vec()).await;

    // The healthy siblings are restarted *because a died* — the one-for-all
    // property, driven by the wasm control-actor calling girder:host.
    for (who, mon) in [("b", &mut bmon), ("c", &mut cmon)] {
        match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => {}
            e => panic!("sibling {who} must be restarted by one-for-all, got {e:?}"),
        }
    }
    // `a` itself also restarts (from its own failure, within the limit).
    match timeout(SLOW, amon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { .. } => {}
        e => panic!("the failed member a must restart, got {e:?}"),
    }

    // The whole group serves again after the one-for-all restart.
    for n in ["a", "b", "c"] {
        assert_eq!(
            timeout(SLOW, rt.call(&ActorName::new(n), "m", b"ok".to_vec()))
                .await
                .unwrap()
                .unwrap(),
            b"ok"
        );
    }
}

/// #2c — the control plane *queries* the live topology (`host.is-up`,
/// runtime-info). A policy configured `requires=dep` escalates a child instead
/// of restarting it when its dependency is down — a decision impossible without
/// reading host state. The limits are set high, so the escalation can only come
/// from the `is-up` query, not from a restart-count threshold.
#[tokio::test(flavor = "multi_thread")]
async fn c12_policy_queries_liveness() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.set_control_actor(
        &wasm("control-actor", "control_actor"),
        b"limit=10;requires=dep",
    )
    .await
    .unwrap();

    rt.spawn(spec(wasm("echo-actor", "echo_actor"), "dep", &[]))
        .unwrap();
    let mut s = spec(wasm("faulty-actor", "faulty_actor"), "svc", &[]);
    s.budgets.restart_limit = 100;
    rt.spawn(s).unwrap();
    let mut mon = rt.monitor(&ActorName::new("svc")).unwrap();

    // dep is up → a trap restarts svc (within the high limit, dependency live).
    let _ = rt.call(&ActorName::new("svc"), "x", b"trap".to_vec()).await;
    match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { .. } => {}
        e => panic!("with dep up, svc must restart, got {e:?}"),
    }

    // Take the dependency down, then crash svc again: the policy reads
    // is-up(dep) == false and escalates, though neither limit (10 / 100) would.
    assert!(rt.stop_actor(&ActorName::new("dep")));
    let down = loop {
        let _ = rt.call(&ActorName::new("svc"), "x", b"trap".to_vec()).await;
        match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => continue,
            MonitorEvent::Down { reason, .. } => break reason,
        }
    };
    assert!(
        matches!(
            down,
            girder_core::Termination::Failed(FailureClass::Trap(_))
        ),
        "a down dependency makes the policy escalate, got {down:?}"
    );
}

/// #2d — rest-for-one: a second supervision strategy on the same `girder:host`
/// seam, the group order living in the wasm policy. Group `[a,b,c]`; crashing
/// the middle member `b` restarts `b` and its successor `c`, but **not** its
/// predecessor `a`. Proof that the wasm policy chose *which* siblings to drive.
#[tokio::test(flavor = "multi_thread")]
async fn c12_rest_for_one_restarts_successors() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.set_control_actor(
        &wasm("control-actor", "control_actor"),
        b"group=a,b,c;strategy=rest-for-one",
    )
    .await
    .unwrap();

    for n in ["a", "b", "c"] {
        rt.spawn(spec(wasm("faulty-actor", "faulty_actor"), n, &[]))
            .unwrap();
    }
    let a_before = rt.actor_ref(&ActorName::new("a")).unwrap();
    let mut bmon = rt.monitor(&ActorName::new("b")).unwrap();
    let mut cmon = rt.monitor(&ActorName::new("c")).unwrap();

    // Crash the middle member. rest-for-one restarts b (own failure) and the
    // successor c; the predecessor a is left alone.
    let _ = rt.call(&ActorName::new("b"), "x", b"trap".to_vec()).await;
    for (who, mon) in [("b", &mut bmon), ("c", &mut cmon)] {
        match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => {}
            e => panic!("{who} must be restarted by rest-for-one, got {e:?}"),
        }
    }

    // The predecessor never restarts: its incarnation is unchanged (it is never
    // driven, and never fails), and it still serves.
    assert_eq!(
        rt.actor_ref(&ActorName::new("a")).unwrap().incarnation,
        a_before.incarnation,
        "rest-for-one must not restart a predecessor"
    );
    assert_eq!(
        timeout(SLOW, rt.call(&ActorName::new("a"), "m", b"ok".to_vec()))
            .await
            .unwrap()
            .unwrap(),
        b"ok"
    );
}

/// #2e — live policy hot-swap. Supervisors read the control *slot* per failure,
/// so calling `set_control_actor` again replaces the policy for an
/// already-running actor. Under `limit=10` svc keeps restarting; after swapping
/// to `limit=1` the next crash escalates — though under the old policy (and the
/// high native limit) it would have restarted. The swap took effect mid-flight.
#[tokio::test(flavor = "multi_thread")]
async fn c12_control_actor_hot_swap() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.set_control_actor(&wasm("control-actor", "control_actor"), b"limit=10")
        .await
        .unwrap();
    let mut s = spec(wasm("faulty-actor", "faulty_actor"), "svc", &[]);
    s.budgets.restart_limit = 100;
    rt.spawn(s).unwrap();
    let mut mon = rt.monitor(&ActorName::new("svc")).unwrap();

    // Under limit=10, two traps → two restarts.
    for _ in 0..2 {
        let _ = rt.call(&ActorName::new("svc"), "x", b"trap".to_vec()).await;
        match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => {}
            e => panic!("under limit=10 svc must restart, got {e:?}"),
        }
    }

    // Hot-swap the policy to limit=1 — the SAME running svc supervisor will read
    // the new control-actor on its next failure.
    rt.set_control_actor(&wasm("control-actor", "control_actor"), b"limit=1")
        .await
        .unwrap();

    // restarts is now 3 > the new limit 1 → escalate (Down), though the old
    // policy (limit 10) and native limit (100) would both have restarted.
    let down = loop {
        let _ = rt.call(&ActorName::new("svc"), "x", b"trap".to_vec()).await;
        match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => continue,
            MonitorEvent::Down { reason, .. } => break reason,
        }
    };
    assert!(
        matches!(
            down,
            girder_core::Termination::Failed(FailureClass::Trap(_))
        ),
        "the hot-swapped policy (limit 1) governs the running actor, got {down:?}"
    );
}

/// #2f — the *proactive* control plane. The control-actor requests a cadence via
/// `host.set-timer` and, on each host-driven `tick`, restarts a configured actor
/// — a scheduled restart with **no failure involved**. `svc` (a healthy echo
/// actor) is restarted purely by the timer; two tick-driven `Restarted` events
/// prove the non-reactive path (the only thing that can restart a never-failing
/// actor is the tick calling `host.restart`).
#[tokio::test(flavor = "multi_thread")]
async fn c12_proactive_tick_restart() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.set_control_actor(
        &wasm("control-actor", "control_actor"),
        b"tick=50;restart-on-tick=svc",
    )
    .await
    .unwrap();
    rt.spawn(spec(wasm("echo-actor", "echo_actor"), "svc", &[]))
        .unwrap();
    let mut mon = rt.monitor(&ActorName::new("svc")).unwrap();

    for i in 1..=2 {
        match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
            MonitorEvent::Restarted { .. } => {}
            e => panic!("tick {i} must restart svc with no failure, got {e:?}"),
        }
    }

    // Hot-swap to a no-timer policy: the proactive restarts stop (the timer is
    // aborted), and the now-settled actor serves.
    rt.set_control_actor(&wasm("control-actor", "control_actor"), b"")
        .await
        .unwrap();
    let mut served = false;
    for _ in 0..50 {
        if let Ok(r) = rt.call(&ActorName::new("svc"), "m", b"ok".to_vec()).await {
            assert_eq!(r, b"ok");
            served = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(served, "svc serves once the proactive timer is swapped off");
}

// --- B3: opaque incarnations on spawn *and* restart (§5.2) ----------------

/// B3 — every `IncarnationId` is opaque/non-sequential, not just the first.
/// `fresh_incarnation` always ran the counter through `splitmix64`, but the
/// restart path used a plain counter cast — so restarted actors got sequential
/// ids (high word zero). Both now share `mint_incarnation`. The high 64 bits
/// being non-zero is the tell: a plain `counter as u128` leaves them zero.
#[tokio::test(flavor = "multi_thread")]
async fn b3_restart_incarnation_is_opaque() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    let mut s = spec(wasm("faulty-actor", "faulty_actor"), "f", &[]);
    s.budgets.restart_limit = 2;
    rt.spawn(s).unwrap();
    let mut mon = rt.monitor(&ActorName::new("f")).unwrap();

    let spawned = rt.actor_ref(&ActorName::new("f")).unwrap().incarnation;
    assert_ne!(
        spawned.0 >> 64,
        0,
        "a spawned incarnation is opaque (splitmix64), not a bare counter"
    );

    // Crash once → restart mints a fresh incarnation.
    let _ = rt.call(&ActorName::new("f"), "x", b"trap".to_vec()).await;
    let (old, new) = match timeout(SLOW, mon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { old, new, .. } => (old, new),
        e => panic!("expected Restarted, got {e:?}"),
    };
    assert_eq!(
        old, spawned,
        "the restart starts from the spawned incarnation"
    );
    assert_ne!(old, new, "a restart mints a new incarnation");
    assert_ne!(
        new.0 >> 64,
        0,
        "the *restart* incarnation is opaque too (B3 fix; was a bare counter)"
    );
}

/// #2g — `girder:host/ctl.deliver`: the control plane *notifies* an actor. The
/// policy delivers a `trap` payload to `victim` whenever `trigger` fails. The
/// test crashes only `trigger`; `victim` then traps and restarts — provable
/// only if the control-actor delivered a message to it (the test never messages
/// `victim` directly).
#[tokio::test(flavor = "multi_thread")]
async fn c12_control_delivers_message() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.set_control_actor(
        &wasm("control-actor", "control_actor"),
        b"deliver=trigger,victim,trap",
    )
    .await
    .unwrap();
    rt.spawn(spec(wasm("faulty-actor", "faulty_actor"), "trigger", &[]))
        .unwrap();
    rt.spawn(spec(wasm("faulty-actor", "faulty_actor"), "victim", &[]))
        .unwrap();
    let mut vmon = rt.monitor(&ActorName::new("victim")).unwrap();

    // Crash only the trigger; its on_child_exit delivers "trap" to victim.
    let _ = rt
        .call(&ActorName::new("trigger"), "x", b"trap".to_vec())
        .await;

    // victim traps from the delivered message and restarts — it was never
    // directly messaged by the test.
    match timeout(SLOW, vmon.recv()).await.unwrap().unwrap() {
        MonitorEvent::Restarted { .. } => {}
        e => panic!("victim must restart from the delivered trap, got {e:?}"),
    }
}

/// #2g — `girder:host/ctl.instantiate`: the control plane *creates* an actor.
/// A "worker" template is registered; the policy instantiates a "standby" from
/// it when "trigger" fails. The test never spawns "standby" — its existence and
/// liveness prove the control-actor spawned it from the template.
#[tokio::test(flavor = "multi_thread")]
async fn c12_control_instantiates_from_template() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    // Blueprint: an echo actor (its template name is ignored — instantiate
    // supplies the instance name).
    rt.register_template(
        "worker",
        spec(wasm("echo-actor", "echo_actor"), "tmpl", &[]),
    );
    rt.set_control_actor(
        &wasm("control-actor", "control_actor"),
        b"instantiate=trigger,worker,standby",
    )
    .await
    .unwrap();
    rt.spawn(spec(wasm("faulty-actor", "faulty_actor"), "trigger", &[]))
        .unwrap();

    assert!(
        rt.actor_ref(&ActorName::new("standby")).is_none(),
        "standby does not exist before the trigger fails"
    );

    // Crash the trigger; its on_child_exit instantiates "standby" from "worker".
    let _ = rt
        .call(&ActorName::new("trigger"), "x", b"trap".to_vec())
        .await;

    // standby comes into being (spawned by the control plane) and serves.
    // The poll budget is scaled to SLOW so this is machine-speed-independent;
    // under heavy parallel test load the chain crash→on_child_exit→ctl.instantiate
    // →spawn_component→supervisor task ready→first turn can exceed a tight 1s
    // window. The poll itself returns as soon as standby answers, so the
    // generous ceiling never blows up a fast machine.
    let deadline = std::time::Instant::now() + SLOW;
    let mut served = false;
    while std::time::Instant::now() < deadline {
        if let Ok(r) = rt
            .call(&ActorName::new("standby"), "m", b"ok".to_vec())
            .await
        {
            assert_eq!(r, b"ok");
            served = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(
        served,
        "the control-actor instantiated 'standby' from the template"
    );
}

// --- WS3: forceful kill_actor frees a CPU-bound (un-cooperative) turn --------
// spin-actor loops forever on b"spin" with no recv/await, so the cooperative
// `stop_actor` can never stop it — only the epoch-trap `kill_actor` can.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kill_actor_frees_a_spinning_turn() {
    ensure_fixtures();
    let rt = Runtime::new().unwrap();
    rt.spawn(spec(wasm("spin-actor", "spin_actor"), "spinner", &[]))
        .unwrap();

    // Drive an endless turn in the background; without a kill it never returns.
    let rt2 = rt.clone();
    let spinning = tokio::spawn(async move {
        rt2.call(&ActorName::new("spinner"), "go", b"spin".to_vec())
            .await
    });

    // Let it enter the spin loop, then forcefully kill it.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        rt.kill_actor(&ActorName::new("spinner")),
        "spinner should be registered"
    );

    // The endless call must now return promptly — within well under the
    // ~10s per-turn deadline, proving the kill (not the deadline) freed it.
    let res = timeout(Duration::from_secs(3), spinning)
        .await
        .expect("kill must free the spinning turn quickly")
        .expect("join");
    assert!(res.is_err(), "a killed call must fail, got {res:?}");

    // Terminal: the actor is gone, not restarted.
    let after = rt
        .call(&ActorName::new("spinner"), "go", b"x".to_vec())
        .await;
    assert!(
        matches!(after, Err(CallError::NoSuchActor)),
        "killed actor must be gone, got {after:?}"
    );
}
