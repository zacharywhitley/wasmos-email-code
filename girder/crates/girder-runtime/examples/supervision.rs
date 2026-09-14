//! M2 Stage B acceptance artifact (DESIGN.md §8, §8.4, §8.5, §5.3): minimal
//! `ONE_FOR_ONE` supervision.
//!
//! Drives a fixture that traps on `b"trap"` and echoes otherwise, and checks:
//!   1. a trap is classified fatal and the actor restarts as a *new*
//!      incarnation (monitor `Restarted`),
//!   2. the restarted incarnation serves normally (recovery from the
//!      persisted `SpawnSpec`),
//!   3. a reference to the dead incarnation is rejected `StaleReference`,
//!   4. exceeding the restart limit yields a terminal `Down`.
//!
//! Run: `cargo run -p girder-runtime --example supervision`
//! (build the fixture: `cargo component build --manifest-path \
//!  fixtures/faulty-actor/Cargo.toml --target wasm32-unknown-unknown`)

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, MonitorEvent, SpawnSpec};
use girder_runtime::Runtime;
use std::time::Duration;
use tokio::time::timeout;

const WASM: &str = "fixtures/faulty-actor/target/wasm32-unknown-unknown/debug/faulty_actor.wasm";
const RESTART_LIMIT: u32 = 2;

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let wasm = std::env::args().nth(1).unwrap_or_else(|| WASM.to_string());
    if !std::path::Path::new(&wasm).exists() {
        eprintln!("fixture not found: {wasm}\nbuild it first (see header).");
        std::process::exit(2);
    }

    let rt = Runtime::new().expect("runtime");
    let name = ActorName::new("faulty");
    let budgets = Budgets {
        restart_limit: RESTART_LIMIT,
        ..Budgets::default()
    };
    rt.spawn(SpawnSpec {
        module: ModuleRef::Path(wasm),
        name: name.clone(),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: Vec::new(),
        budgets,
        capability_grants: Vec::new(),
        capability_mode: None,
    })
    .expect("spawn");
    let mut mon = rt.monitor(&name).expect("monitor");

    // 1. Alive initially.
    let r = timeout(
        Duration::from_secs(5),
        rt.call(&name, "echo", b"ok".to_vec()),
    )
    .await
    .expect("call timed out")
    .expect("initial call");
    assert_eq!(r, b"ok", "actor should echo before any crash");
    let old_ref = rt.actor_ref(&name).expect("ref");
    println!(
        "1. alive: echo ok   (incarnation {:?})",
        old_ref.incarnation
    );

    // 2. Crash → fatal → restart as a new incarnation.
    let _ = rt.call(&name, "x", b"trap".to_vec()).await; // returns Err (died)
    let ev = timeout(Duration::from_secs(5), mon.recv())
        .await
        .expect("monitor timed out")
        .expect("monitor recv");
    let (old, new) = match ev {
        MonitorEvent::Restarted { old, new, .. } => (old, new),
        other => panic!("expected Restarted, got {other:?}"),
    };
    assert_ne!(old, new, "restart must mint a new incarnation");
    assert_eq!(
        old, old_ref.incarnation,
        "old incarnation should match pre-crash ref"
    );
    println!("2. trap → Restarted: {old:?} → {new:?}");

    // 3. Restarted incarnation serves (recovery from persisted SpawnSpec).
    let r = timeout(
        Duration::from_secs(5),
        rt.call(&name, "echo", b"alive".to_vec()),
    )
    .await
    .expect("post-restart call timed out")
    .expect("post-restart call");
    assert_eq!(r, b"alive");
    println!("3. recovered: restarted incarnation echoes ok");

    // 4. The pre-crash reference is stale, not retargeted (§5.3).
    let stale = rt.call_ref(&old_ref, "echo", b"ok".to_vec()).await;
    assert!(
        matches!(stale, Err(girder_core::CallError::StaleReference)),
        "stale ref must be rejected, got {stale:?}"
    );
    println!("4. pre-crash ref → StaleReference (not retargeted)");

    // 5. Exceed the restart limit → terminal Down.
    let mut restarts_seen = 1; // the one from step 2
    let down_reason = loop {
        let _ = rt.call(&name, "x", b"trap".to_vec()).await;
        match timeout(Duration::from_secs(5), mon.recv()).await {
            Ok(Ok(MonitorEvent::Restarted { .. })) => {
                restarts_seen += 1;
            }
            Ok(Ok(MonitorEvent::Down { reason, .. })) => break reason,
            other => panic!("expected Restarted/Down, got {other:?}"),
        }
    };
    println!(
        "5. restart limit ({RESTART_LIMIT}) exceeded after {restarts_seen} restarts → Down({down_reason:?})"
    );

    println!("verdict : PASS — ONE_FOR_ONE supervision recovers and bounds restarts (§8 / §18)");
}
