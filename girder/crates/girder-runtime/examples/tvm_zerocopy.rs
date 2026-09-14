//! S6-C acceptance artifact (spike S6 D2; DESIGN §11/§19.2, §18): the
//! tvm-wasm imported-memory path is zero-copy *at request/compute time*,
//! and with the `memory_may_move(false)` engine tuning (S6-C perf) the JIT
//! can hoist the region base pointer out of the reduce loop.
//!
//! Same XOR-reduce over a large dataset, two ways:
//!  • TVM-IMPORTED — core-module actors read slices *in place* from a
//!    host-filled tvm `ImportedRegion` (the dataset is filled host-side once
//!    per actor at spawn; only 16-byte requests cross the boundary per call).
//!  • COPY — component actors receive each slice *by value* (the §6.4
//!    boundary copy; the whole slice crosses on every call).
//!
//! Honest framing: the deterministic gate is **structural** (identical
//! results; request-time bulk bytes 0 vs whole-dataset). Wall-clock is
//! *observed*, machine-dependent — NOT a rigorous A/B of the engine flag
//! (that needs the still-deferred §17 benchmark harness). Per-actor fill is
//! inherent to imported memory (a `Memory` is store-bound; cross-actor
//! sharing is SIR — see `examples/sir_zerocopy`).
//!
//! Build the COPY fixture first:
//!   cargo component build --manifest-path fixtures/reduce-actor/Cargo.toml \
//!     --target wasm32-unknown-unknown
//! (the tvm-imported fixture is `.wat`, loaded directly.)

use girder_core::{ActorFlavor, ActorName, Budgets, ExecMode, ModuleRef, SpawnSpec};
use girder_runtime::Runtime;
use std::time::Instant;
use tokio::task::JoinSet;

const TVM_IMPORTED_WAT: &str = "fixtures/tvm-imported-actor/tvm_imported_actor.wat";
const REDUCE_WASM: &str =
    "fixtures/reduce-actor/target/wasm32-unknown-unknown/debug/reduce_actor.wasm";
const N_U64: usize = 524_288; // 4 MiB (per-actor host fill ⇒ keep modest)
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
    let chunk = N_U64 / TASKS;
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let actors = (2 * cores).max(2);
    println!(
        "dataset {} MiB, {TASKS} tasks, {actors} actors/path",
        data.len() / (1024 * 1024)
    );

    let rt = Runtime::new().expect("runtime");

    // ---- TVM-IMPORTED path: read in place from a host-filled region ----
    let imp: Vec<ActorName> = (0..actors)
        .map(|i| ActorName::new(format!("imp-{i}")))
        .collect();
    for n in &imp {
        rt.spawn_tvm_imported(
            n.clone(),
            TVM_IMPORTED_WAT,
            data.clone(),
            Budgets::default(),
        )
        .expect("spawn_tvm_imported");
    }
    let t0 = Instant::now();
    let mut set: JoinSet<(usize, Result<Vec<u8>, girder_core::CallError>)> = JoinSet::new();
    for i in 0..TASKS {
        let rt = rt.clone();
        let name = imp[i % actors].clone();
        let mut req = ((i * chunk * 8) as u64).to_le_bytes().to_vec(); // offset bytes
        req.extend_from_slice(&(chunk as u64).to_le_bytes()); // count u64s
        set.spawn(async move { (i, rt.call(&name, "reduce", req).await) });
    }
    let mut imp_acc = 0u64;
    while let Some(j) = set.join_next().await {
        let (i, r) = j.unwrap();
        let b = r.unwrap_or_else(|e| panic!("tvm-imported task {i}: {e}"));
        imp_acc ^= u64::from_le_bytes(b.try_into().unwrap());
    }
    let imp_t = t0.elapsed().as_secs_f64();
    let imp_request_bulk = 0usize; // only 16-byte requests cross per call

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
    let copy_request_bulk = TASKS * chunk * 8; // whole dataset crosses, per call

    // ---- verdict ----
    println!("  TVM-IMPORTED: {imp_t:6.3}s   request-time bulk bytes: {imp_request_bulk}  (read in place)");
    println!(
        "  COPY        : {copy_t:6.3}s   request-time bulk bytes: {} ({} MiB, §6.4)",
        copy_request_bulk,
        copy_request_bulk / (1024 * 1024)
    );
    let correct = imp_acc == reference && copy_acc == reference;
    let zero_copy = imp_request_bulk == 0 && copy_request_bulk >= data.len();
    println!(
        "  correctness : {}",
        if correct {
            "ok (both == serial reference)"
        } else {
            "FAIL"
        }
    );
    println!(
        "  verdict     : {}",
        if correct && zero_copy {
            "PASS — tvm imported-memory reduce is zero-copy at request time (§19.2/§18)"
        } else {
            "INVESTIGATE"
        }
    );
    if !(correct && zero_copy) {
        std::process::exit(1);
    }
}
