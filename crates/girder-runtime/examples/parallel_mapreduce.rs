//! M1 acceptance artifact (DESIGN.md §2.1, §17, §18): parallel map/reduce.
//!
//! Runs the *same* workload on a 1-worker and a P-worker Tokio runtime, with
//! one isolated Wasm instance per actor (§3.1). Verifies the reduced result
//! matches a serial reference (correctness under concurrency), then reports
//! the speedup. This is the project's go/no-go measurement.
//!
//! Run: `cargo run --release -p girder-runtime --example parallel_mapreduce`
//! (build the fixture first:
//!  `cargo component build --manifest-path fixtures/compute-actor/Cargo.toml \
//!   --target wasm32-unknown-unknown`)

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec};
use girder_runtime::Runtime;
use std::time::Instant;
use tokio::task::JoinSet;

const WASM: &str = "fixtures/compute-actor/target/wasm32-unknown-unknown/debug/compute_actor.wasm";
const TASKS: usize = 2048;

/// Must match `fixtures/compute-actor`'s `work` exactly so the parallel result
/// can be checked against this serial reference.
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

fn iters_for(task: usize) -> u64 {
    // Per-task work varies slightly so results differ (XOR can't trivially
    // cancel), while staying balanced across actors.
    300_000 + (task as u64 % 13)
}

fn serial_reference() -> u64 {
    (0..TASKS).fold(0u64, |acc, i| acc ^ work(iters_for(i)))
}

/// One workload run on a Tokio runtime with `workers` threads. Returns
/// (elapsed_secs, xor_reduced_result).
fn run(workers: usize, actors: usize, wasm: &str) -> (f64, u64) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("tokio runtime");

    rt.block_on(async move {
        let g = Runtime::new().expect("girder runtime");
        let names: Vec<ActorName> = (0..actors)
            .map(|i| ActorName::new(format!("compute-{i}")))
            .collect();
        for name in &names {
            g.spawn(SpawnSpec {
                module: ModuleRef::Path(wasm.to_string()),
                name: name.clone(),
                flavor: ActorFlavor::Component,
                exec_mode: ExecMode::Turn,
                init_args: Vec::new(),
                budgets: Budgets::default(),
                capability_grants: Vec::new(),
            })
            .expect("spawn");
        }

        let start = Instant::now();
        let mut set: JoinSet<(usize, Result<Vec<u8>, girder_core::CallError>)> = JoinSet::new();
        for i in 0..TASKS {
            let g = g.clone();
            let name = names[i % actors].clone();
            let payload = iters_for(i).to_le_bytes().to_vec();
            set.spawn(async move { (i, g.call(&name, "compute", payload).await) });
        }
        let mut acc = 0u64;
        while let Some(joined) = set.join_next().await {
            let (i, res) = joined.expect("task panicked");
            let bytes = res.unwrap_or_else(|e| panic!("call {i} failed: {e}"));
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes);
            acc ^= u64::from_le_bytes(b);
        }
        (start.elapsed().as_secs_f64(), acc)
    })
}

fn main() {
    let wasm = std::env::args().nth(1).unwrap_or_else(|| WASM.to_string());
    if !std::path::Path::new(&wasm).exists() {
        eprintln!("fixture not found: {wasm}\nbuild it first (see file header).");
        std::process::exit(2);
    }

    let p = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let actors = (2 * p).max(2);
    let expected = serial_reference();
    println!("cores={p}  actors={actors}  tasks={TASKS}  (one Wasm instance per actor)");

    let (t1, r1) = run(1, actors, &wasm);
    assert_eq!(r1, expected, "1-worker result must match serial reference");
    println!(
        "  1 worker : {t1:8.3}s  ({:>8.0} tasks/s)",
        TASKS as f64 / t1
    );

    if p == 1 {
        println!("single core: speedup not measurable here; correctness OK.");
        return;
    }

    let (tp, rp) = run(p, actors, &wasm);
    assert_eq!(rp, expected, "P-worker result must match serial reference");
    assert_eq!(rp, r1, "parallel result must equal serial-order result");
    let speedup = t1 / tp;
    println!(
        "  {p} workers: {tp:8.3}s  ({:>8.0} tasks/s)",
        TASKS as f64 / tp
    );
    println!("  speedup  : {speedup:.2}x  (ideal ≈ {p}x; Amdahl + spawn/instantiate overhead)");
    println!(
        "  verdict  : {}",
        if speedup >= 1.5 {
            "PASS — throughput scales with cores (§2.1 / §18)"
        } else {
            "INVESTIGATE — expected scaling not observed"
        }
    );
}
