//! Integration regression suite (DESIGN.md §18). Promotes every gate
//! `examples/*` from "run once, grep stdout" to deterministic `cargo test`
//! assertions. Correctness is asserted here; the `examples/` keep the
//! human-readable demos and the (environment-dependent) perf numbers.
//!
//! Fixtures are built once, on demand, by `ensure_fixtures()` — so
//! `cargo test` is self-contained wherever `cargo-component` is installed.

use girder_core::{
    ActorFlavor, ActorName, Budgets, CallError, CapabilityGrant, ExecMode, ModuleRef, MonitorEvent,
    SpawnSpec,
};
use girder_runtime::Runtime;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::timeout;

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
    // One worker. A multi-second CPU hog runs; a tiny call to another actor
    // must still return quickly. Without epoch preemption the single worker
    // is stuck in the hog and the tiny call cannot complete within the
    // timeout — so this is a deterministic regression catch.
    let rt = Runtime::new().unwrap();
    rt.spawn(spec(wasm("compute-actor", "compute_actor"), "hog", &[]))
        .unwrap();
    rt.spawn(spec(wasm("echo-actor", "echo_actor"), "tiny", &[]))
        .unwrap();

    let rt2 = rt.clone();
    tokio::spawn(async move {
        // ~ multiple seconds of guest compute.
        let _ = rt2
            .call(
                &ActorName::new("hog"),
                "c",
                800_000_000u64.to_le_bytes().to_vec(),
            )
            .await;
    });
    tokio::task::yield_now().await; // let the hog enter its fiber

    let r = timeout(
        Duration::from_millis(1500),
        rt.call(&ActorName::new("tiny"), "m", b"ping".to_vec()),
    )
    .await;
    assert!(
        matches!(&r, Ok(Ok(p)) if p == b"ping"),
        "tiny call must complete under a CPU hog (preemption); got {r:?}"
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
    let (o, n) = match timeout(Duration::from_secs(5), mon.recv())
        .await
        .unwrap()
        .unwrap()
    {
        MonitorEvent::Restarted { old, new, .. } => (old, new),
        e => panic!("expected Restarted, got {e:?}"),
    };
    assert_ne!(o, n, "restart must mint a new incarnation");

    // Restarted incarnation serves (recovery from persisted SpawnSpec).
    assert_eq!(
        timeout(
            Duration::from_secs(5),
            rt.call(&ActorName::new("f"), "m", b"ok".to_vec())
        )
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
        match timeout(Duration::from_secs(5), mon.recv())
            .await
            .unwrap()
            .unwrap()
        {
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
        denied.starts_with("ERR:") && denied.contains("capability denied"),
        "ungranted call must be denied host-side, got {denied}"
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
