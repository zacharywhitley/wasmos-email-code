//! M2 acceptance artifact (DESIGN.md §7.4, §18): a CPU-bound actor must not
//! starve its worker.
//!
//! On a **single** Tokio worker: one "hog" actor runs a multi-second compute
//! while many "tiny" calls are dispatched. Each task records when it finishes
//! relative to a global start. Run twice — preemption OFF (the starvation
//! counterfactual) vs ON (§7.4 epoch yield). With preemption, the tiny calls
//! complete *long before* the hog finishes; without it, they are blocked
//! behind it.
//!
//! Run: `cargo run --release -p girder-runtime --example fairness`
//! (build the compute fixture first — see `parallel_mapreduce`).

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec};
use girder_runtime::Runtime;
use std::time::Instant;
use tokio::task::JoinSet;

const WASM: &str = "fixtures/compute-actor/target/wasm32-unknown-unknown/debug/compute_actor.wasm";
const N_HOG: u64 = 600_000_000; // ~2 s of guest compute on a typical core
const N_TINY: u64 = 40_000; // ~tens of µs each
const TINY_CALLS: usize = 200;
const TINY_ACTORS: usize = 8;

fn payload(n: u64) -> Vec<u8> {
    n.to_le_bytes().to_vec()
}

fn spec(name: &str, wasm: &str) -> SpawnSpec {
    SpawnSpec {
        module: ModuleRef::Path(wasm.to_string()),
        name: ActorName::new(name),
        flavor: ActorFlavor::Component,
        exec_mode: ExecMode::Turn,
        init_args: Vec::new(),
        budgets: Budgets::default(),
        capability_grants: Vec::new(),
        capability_mode: None,
    }
}

/// Returns (max tiny-call completion time, hog completion time), both seconds
/// from a single global start.
fn run(preempt: bool, wasm: &str) -> (f64, f64) {
    let tk = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1) // single worker: the adversarial case
        .enable_all()
        .build()
        .expect("tokio");

    tk.block_on(async move {
        let rt = if preempt {
            Runtime::new()
        } else {
            Runtime::new_cooperative()
        }
        .expect("girder runtime");

        rt.spawn(spec("hog", wasm)).expect("spawn hog");
        for i in 0..TINY_ACTORS {
            rt.spawn(spec(&format!("tiny-{i}"), wasm))
                .expect("spawn tiny");
        }

        let g0 = Instant::now();
        let mut set: JoinSet<(bool, f64)> = JoinSet::new();

        {
            let rt = rt.clone();
            set.spawn(async move {
                let _ = rt.call(&ActorName::new("hog"), "c", payload(N_HOG)).await;
                (true, g0.elapsed().as_secs_f64())
            });
        }
        for i in 0..TINY_CALLS {
            let rt = rt.clone();
            let name = ActorName::new(format!("tiny-{}", i % TINY_ACTORS));
            set.spawn(async move {
                let _ = rt.call(&name, "c", payload(N_TINY)).await;
                (false, g0.elapsed().as_secs_f64())
            });
        }

        let mut hog_t = 0.0;
        let mut max_tiny = 0.0_f64;
        while let Some(j) = set.join_next().await {
            let (is_hog, t) = j.expect("task panicked");
            if is_hog {
                hog_t = t;
            } else {
                max_tiny = max_tiny.max(t);
            }
        }
        (max_tiny, hog_t)
    })
}

fn main() {
    let wasm = std::env::args().nth(1).unwrap_or_else(|| WASM.to_string());
    if !std::path::Path::new(&wasm).exists() {
        eprintln!("fixture not found: {wasm}\nbuild it first (see parallel_mapreduce header).");
        std::process::exit(2);
    }

    println!("single Tokio worker; 1 CPU hog + {TINY_CALLS} tiny calls / {TINY_ACTORS} actors");

    let (coop_tiny, coop_hog) = run(false, &wasm);
    println!(
        "  cooperative (no preempt): all tiny done by {coop_tiny:6.3}s  hog {coop_hog:6.3}s  → tiny blocked behind hog"
    );

    let (pre_tiny, pre_hog) = run(true, &wasm);
    println!(
        "  preemptive  (§7.4 epoch): all tiny done by {pre_tiny:6.3}s  hog {pre_hog:6.3}s  → tiny interleave"
    );

    let isolation = coop_tiny / pre_tiny.max(1e-6);
    println!("  tiny-latency-under-load improvement: {isolation:.0}x");
    // D3: real gate, not just informational. The §7.4 invariant is "a CPU-
    // bound actor cannot starve its worker" — encoded as "tiny finishes well
    // before the hog under preemption AND much faster under preemption than
    // under cooperative". Both conditions stay true even on slow runners.
    let pass = pre_tiny < pre_hog * 0.5 && pre_tiny < coop_tiny * 0.5;
    println!(
        "  verdict : {}",
        if pass {
            "PASS — a CPU-bound actor cannot starve its worker (§7.4 / §18)"
        } else {
            "FAIL — preemption did not bound tiny-call latency"
        }
    );
    if !pass {
        eprintln!(
            "fairness regression: pre_tiny={pre_tiny:.3}s, pre_hog={pre_hog:.3}s, coop_tiny={coop_tiny:.3}s (§7.4 gate)"
        );
        std::process::exit(1);
    }
}
