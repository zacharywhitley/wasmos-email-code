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
/// Workload is env-tunable so the work-vs-coordination ratio can be probed:
/// `GIRDER_BENCH_TASKS` (default 2048), `GIRDER_BENCH_ITERS` (default 300_000
/// iterations of `work` per task). Larger iters / fewer tasks isolates the
/// runtime's scaling from the harness's single-task fan-in.
fn tasks() -> usize {
    std::env::var("GIRDER_BENCH_TASKS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2048)
}

fn base_iters() -> u64 {
    std::env::var("GIRDER_BENCH_ITERS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(300_000)
}

/// `GIRDER_BENCH_COOP=1` runs with §7.4 epoch preemption OFF — a diagnostic
/// to isolate preemption's scaling cost (never use cooperative in prod).
fn coop() -> bool {
    std::env::var("GIRDER_BENCH_COOP").is_ok()
}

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
    base_iters() + (task as u64 % 13)
}

fn serial_reference() -> u64 {
    (0..tasks()).fold(0u64, |acc, i| acc ^ work(iters_for(i)))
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
        let g = if coop() {
            Runtime::new_cooperative()
        } else {
            Runtime::new()
        }
        .expect("girder runtime");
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
                capability_mode: None,
            })
            .expect("spawn");
        }

        let start = Instant::now();
        let mut set: JoinSet<(usize, Result<Vec<u8>, girder_core::CallError>)> = JoinSet::new();
        for i in 0..tasks() {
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
    println!(
        "logical={p}  actors={actors}  tasks={}  iters={}{}",
        tasks(),
        base_iters(),
        if coop() { "  [cooperative]" } else { "" }
    );

    // A scaling *sweep*, not a single 1-vs-P number. On a heterogeneous SoC
    // (e.g. Apple P+E cores) `available_parallelism()` over-counts usable
    // CPU-bound throughput, so a flat "ideal = logical" target is
    // misleading. The curve shows where it actually saturates — the honest
    // §2.1 presentation.
    let mut sweep: Vec<usize> = [1usize, 2, 4, 8, p]
        .into_iter()
        .filter(|&w| w <= p)
        .collect();
    sweep.sort_unstable();
    sweep.dedup();

    let mut base = 0.0_f64;
    let mut best = 1.0_f64;
    println!("  workers   time(s)   tasks/s   speedup");
    for w in sweep {
        let (t, r) = run(w, actors, &wasm);
        assert_eq!(r, expected, "{w}-worker result must match serial reference");
        if w == 1 {
            base = t;
        }
        let sp = base / t;
        best = best.max(sp);
        println!(
            "  {w:>7}   {t:7.3}   {:>7.0}   {sp:5.2}x",
            tasks() as f64 / t
        );
    }
    // D3: regression gate, not just a print. Threshold tunable via
    // `GIRDER_BENCH_MIN_SPEEDUP` for a deliberate one-off measurement under
    // adversarial load; default 4x is conservative enough to survive CI
    // noise but strict enough to catch a real regression (typical observed
    // numbers on M2 Max are ~8x across 8 P-cores).
    let min_speedup = std::env::var("GIRDER_BENCH_MIN_SPEEDUP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4.0_f64);
    let pass = p == 1 || best >= min_speedup;
    println!(
        "  verdict  : {}",
        if pass {
            "PASS — throughput scales with cores (§2.1 / §18)"
        } else {
            "FAIL — expected scaling not observed"
        }
    );
    if !pass {
        eprintln!(
            "parallel_mapreduce regression: best={best:.2}x < required {min_speedup:.2}x (§18 gate)"
        );
        std::process::exit(1);
    }
}
