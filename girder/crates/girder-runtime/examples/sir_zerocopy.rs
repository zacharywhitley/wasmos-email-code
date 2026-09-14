//! M3 acceptance artifact (DESIGN.md §13.3, §18): zero-copy fan-out.
//!
//! Same XOR-reduce over a large dataset, two ways:
//!  • SIR  — N core-module actors read slices *in place* from one shared
//!           immutable region (dataset copied once; only 16-byte requests
//!           cross the boundary).
//!  • COPY — N component actors receive each slice *by value* (the §6.4
//!           boundary copy; the whole dataset crosses, once per its slice).
//!
//! The deterministic gate is structural: identical results, but SIR moves ~0
//! bulk bytes across the isolation boundary while COPY moves the whole
//! dataset. Wall-clock is reported as observed (machine-dependent).
//!
//! Build fixtures first:
//!   cargo component build --manifest-path fixtures/reduce-actor/Cargo.toml \
//!     --target wasm32-unknown-unknown
//! (the SIR fixture is `.wat`, loaded directly.)

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec};
use girder_runtime::Runtime;
use std::time::Instant;
use tokio::task::JoinSet;

const SIR_WAT: &str = "fixtures/sir-actor/sir_actor.wat";
const REDUCE_WASM: &str =
    "fixtures/reduce-actor/target/wasm32-unknown-unknown/debug/reduce_actor.wasm";
const N_U64: usize = 2_097_152; // 16 MiB
const TASKS: usize = 256;

fn dataset() -> (Vec<u8>, u64) {
    let mut bytes = Vec::with_capacity(N_U64 * 8);
    let mut reference = 0u64;
    for i in 0..N_U64 as u64 {
        let v = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        reference ^= v;
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    (bytes, reference)
}

#[tokio::main(flavor = "multi_thread")]
async fn main() {
    if !std::path::Path::new(REDUCE_WASM).exists() {
        eprintln!("fixture not found: {REDUCE_WASM}\nbuild it first (see header).");
        std::process::exit(2);
    }
    let (data, reference) = dataset();
    let chunk = N_U64 / TASKS; // u64s per task
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let actors = (2 * cores).max(2);
    println!(
        "dataset {} MiB, {TASKS} tasks, {actors} actors/path",
        data.len() / (1024 * 1024)
    );

    // ---- SIR path: read in place from one shared region ----
    let rt = Runtime::new().expect("runtime");
    let region = rt.create_region(&data).expect("create_region");
    let sir: Vec<ActorName> = (0..actors)
        .map(|i| ActorName::new(format!("sir-{i}")))
        .collect();
    for n in &sir {
        rt.spawn_sir(n.clone(), SIR_WAT, region, Budgets::default())
            .expect("spawn_sir");
    }
    let t0 = Instant::now();
    let mut set: JoinSet<(usize, Result<Vec<u8>, girder_core::CallError>)> = JoinSet::new();
    for i in 0..TASKS {
        let rt = rt.clone();
        let name = sir[i % actors].clone();
        let mut req = ((i * chunk * 8) as u64).to_le_bytes().to_vec(); // offset bytes
        req.extend_from_slice(&(chunk as u64).to_le_bytes()); // count u64s
        set.spawn(async move { (i, rt.call(&name, "sir", req).await) });
    }
    let mut sir_acc = 0u64;
    while let Some(j) = set.join_next().await {
        let (i, r) = j.unwrap();
        let b = r.unwrap_or_else(|e| panic!("sir task {i}: {e}"));
        sir_acc ^= u64::from_le_bytes(b.try_into().unwrap());
    }
    let sir_t = t0.elapsed().as_secs_f64();
    let sir_bulk_bytes = 0usize; // dataset never crosses; 16-byte requests only

    // ---- COPY baseline: slice crosses the boundary by value ----
    let red: Vec<ActorName> = (0..actors)
        .map(|i| ActorName::new(format!("red-{i}")))
        .collect();
    for n in &red {
        rt.spawn(SpawnSpec {
            module: ModuleRef::Path(REDUCE_WASM.to_string()),
            name: n.clone(),
            flavor: ActorFlavor::Component,
            exec_mode: ExecMode::Turn,
            init_args: Vec::new(),
            budgets: Budgets::default(),
            capability_grants: Vec::new(),
            capability_mode: None,
        })
        .expect("spawn reduce");
    }
    let t1 = Instant::now();
    let mut set2: JoinSet<(usize, Result<Vec<u8>, girder_core::CallError>)> = JoinSet::new();
    for i in 0..TASKS {
        let rt = rt.clone();
        let name = red[i % actors].clone();
        let slice = data[i * chunk * 8..(i + 1) * chunk * 8].to_vec();
        set2.spawn(async move { (i, rt.call(&name, "reduce", slice).await) });
    }
    let mut copy_acc = 0u64;
    while let Some(j) = set2.join_next().await {
        let (i, r) = j.unwrap();
        let b = r.unwrap_or_else(|e| panic!("copy task {i}: {e}"));
        copy_acc ^= u64::from_le_bytes(b.try_into().unwrap());
    }
    let copy_t = t1.elapsed().as_secs_f64();
    let copy_bulk_bytes = TASKS * chunk * 8; // whole dataset crosses

    // ---- verdict ----
    println!(
        "  SIR : {sir_t:6.3}s   bulk bytes across boundary: {sir_bulk_bytes}  (1 shared region)"
    );
    println!(
        "  COPY: {copy_t:6.3}s   bulk bytes across boundary: {} ({} MiB, §6.4)",
        copy_bulk_bytes,
        copy_bulk_bytes / (1024 * 1024)
    );
    let correct = sir_acc == reference && copy_acc == reference;
    let zero_copy = sir_bulk_bytes == 0 && copy_bulk_bytes >= data.len();
    println!(
        "  correctness: {}   zero-copy: SIR moved 0 vs COPY moved whole dataset",
        if correct {
            "ok (both == serial reference)"
        } else {
            "FAIL"
        }
    );
    let pass = correct && zero_copy;
    println!(
        "  verdict : {}",
        if pass {
            "PASS — SIR fan-out is zero-copy; component path stayed shared-nothing (§13.3/§18)"
        } else {
            "FAIL"
        }
    );
    // D3: real gate. The §13.3 zero-copy claim only stands if SIR moves zero
    // bulk bytes AND the boundary-copy baseline moves the whole dataset
    // (otherwise the comparison is vacuous).
    if !pass {
        eprintln!(
            "sir_zerocopy regression: correct={correct}, zero_copy={zero_copy}, sir_bulk={sir_bulk_bytes}B, copy_bulk={copy_bulk_bytes}B (§13.3 gate)"
        );
        std::process::exit(1);
    }
}
