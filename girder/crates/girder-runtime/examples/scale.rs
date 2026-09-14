//! A4 acceptance artifact (DESIGN.md §18): **thousands of isolated actors**
//! under the pooling allocator. Spawns N isolated component instances (one Wasm
//! instance per actor, §3.1), round-trips every one, and reports spawn + call
//! throughput across a sweep of N. M1 exercised 24 actors; the
//! `a4_pooled_thousands_of_actors` gate asserts correctness at 10k — this is the
//! human-readable perf sweep (the "honest sweep" the §18 scale claim needs).
//!
//! Run: `cargo run --release -p girder-runtime --example scale`
//! (build the fixture first:
//!  `cargo component build --manifest-path fixtures/echo-actor/Cargo.toml \
//!   --target wasm32-unknown-unknown`)
//!
//! `GIRDER_SCALE_NS=1000,5000,10000` overrides the swept actor counts (the pool
//! is sized for ≥10k, see `GirderEngine::new_pooled`).

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec};
use girder_runtime::Runtime;
use std::time::Instant;
use tokio::task::JoinSet;

const WASM: &str = "fixtures/echo-actor/target/wasm32-unknown-unknown/debug/echo_actor.wasm";

fn sweep_ns() -> Vec<usize> {
    std::env::var("GIRDER_SCALE_NS")
        .ok()
        .map(|s| s.split(',').filter_map(|x| x.trim().parse().ok()).collect())
        .unwrap_or_else(|| vec![1_000, 4_000])
}

/// Spawn `n` isolated actors under the pooling allocator, then round-trip every
/// one concurrently. Returns (spawn_secs, roundtrip_secs); panics if any actor
/// is not live (the scale correctness criterion).
fn run(n: usize, wasm: &str) -> (f64, f64) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async move {
        let g = Runtime::new_pooled().expect("pooled girder runtime");

        let t0 = Instant::now();
        for i in 0..n {
            g.spawn(SpawnSpec {
                module: ModuleRef::Path(wasm.to_string()),
                name: ActorName::new(format!("e{i}")),
                flavor: ActorFlavor::Component,
                exec_mode: ExecMode::Turn,
                init_args: Vec::new(),
                budgets: Budgets::default(),
                capability_grants: Vec::new(),
                capability_mode: None,
            })
            .expect("spawn");
        }
        let spawn_s = t0.elapsed().as_secs_f64();

        let t1 = Instant::now();
        let mut set: JoinSet<bool> = JoinSet::new();
        for i in 0..n {
            let g = g.clone();
            set.spawn(async move {
                g.call(&ActorName::new(format!("e{i}")), "m", b"ping".to_vec())
                    .await
                    .map(|r| r == b"ping")
                    .unwrap_or(false)
            });
        }
        let mut live = 0usize;
        while let Some(j) = set.join_next().await {
            if j.expect("task panicked") {
                live += 1;
            }
        }
        assert_eq!(live, n, "all {n} actors must round-trip under pooling");
        (spawn_s, t1.elapsed().as_secs_f64())
    })
}

fn main() {
    let wasm = std::env::args().nth(1).unwrap_or_else(|| WASM.to_string());
    if !std::path::Path::new(&wasm).exists() {
        eprintln!(
            "fixture not found: {wasm}\nbuild it: cargo component build \
             --manifest-path fixtures/echo-actor/Cargo.toml --target wasm32-unknown-unknown"
        );
        std::process::exit(2);
    }

    println!("pooled allocator — thousands of isolated actors (§18)");
    println!("        N   spawn(s)  spawn/s   calls(s)  calls/s");
    for n in sweep_ns() {
        let (sp, rt) = run(n, &wasm);
        println!(
            "  {n:>7}   {sp:8.3}  {:>7.0}   {rt:7.3}  {:>7.0}",
            n as f64 / sp,
            n as f64 / rt
        );
    }
    // run() asserts every actor round-trips, so reaching here means the swept
    // counts were all served — thousands of isolated instances, live at once.
    println!("  verdict  : PASS — thousands of isolated actors live under pooling (§18)");
}
