//! `zerofs bench` — write/sync/read/re-read N files, printing per-phase
//! wall time plus object-store call counts and the max-in-flight
//! high-water mark.
//!
//! Migrated 2026-09-28 to wasmos-runtime-api. The pre-migration RMW-BATCH
//! and LIST-MANY probes used the guest's exported wasi:filesystem/types
//! resource directly; that path is deferred pending Slice 3f-style
//! consumer-side plumbing for exported WASI resources.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime};
use zerofs_host::{
    build_host_imports, build_runtime, wasi_environment_from_intent, AtomicStatsObserver,
    StateBuilder, ZerofsComponent,
};

use crate::mount_config::{self, MountedBackend};

#[derive(ClapArgs)]
pub struct Args {
    /// Path to the guest component wasm.
    #[arg(default_value = "target/wasm32-wasip2/debug/guest.wasm")]
    guest_wasm: String,
    /// Number of files to write/read.
    #[arg(long, default_value_t = 200)]
    n: usize,
    /// File size in bytes.
    #[arg(long, default_value_t = 4096)]
    file_size: usize,
}

pub async fn run(args: Args, mounts: &[MountedBackend], preopen_name: Option<&str>) -> Result<()> {
    let runtime = build_runtime()?;
    let component = runtime
        .compile_component(
            ComponentSource::Path {
                path: args.guest_wasm.clone().into(),
                name: Some("zerofs-component".to_string()),
            },
            Default::default(),
        )
        .await
        .with_context(|| format!("loading component from {}", args.guest_wasm))?;

    mount_config::register_all(mounts)?;

    for (i, m) in mounts.iter().enumerate() {
        println!(
            "[bench] mount[{i}] kind={} mount={:?} store={}",
            m.spec.kind.as_str(),
            m.spec.mount,
            m.store_label,
        );
    }
    let picked = mount_config::pick(mounts, preopen_name)?;
    let backend_label = picked.store_label.clone();
    let store = picked.backend.object_store();
    let stats = Arc::new(AtomicStatsObserver::new());
    println!(
        "[bench] driving mount[{}] backend: {backend_label} | N={} files x {} bytes",
        picked.spec.mount, args.n, args.file_size
    );
    let state = StateBuilder::new().build_with(store, stats.clone());
    let wasi = wasi_environment_from_intent(&state.wasi_intent);
    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_host_imports(build_host_imports::<AtomicStatsObserver>())
        .with_consumer_state(state);

    let mut instance = runtime
        .instantiate(&component, ctx)
        .await
        .context("instantiating component")?;
    let mut bindings = ZerofsComponent::new(&mut instance);

    let run_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = format!("/bench-{run_id}");
    guest(bindings.call_mount().await?, "mount")?;
    guest(bindings.call_make_dir(dir.clone()).await?, "mkdir dir")?;
    guest(bindings.call_sync().await?, "sync warm")?;

    let payload: Vec<u8> = (0..args.file_size).map(|i| (i * 31 + 7) as u8).collect();

    // ---- WRITE phase ----
    stats.reset_peak();
    let before = stats.snapshot();
    let t0 = Instant::now();
    for i in 0..args.n {
        let path = format!("{dir}/f{i:05}.bin");
        guest(
            bindings.call_write_file(path, payload.clone()).await?,
            "write",
        )?;
    }
    let write_wall = t0.elapsed().as_secs_f64() * 1000.0;
    let write_stats = stats.snapshot() - before;

    // ---- SYNC ----
    stats.reset_peak();
    let before_sync = stats.snapshot();
    let ts = Instant::now();
    guest(bindings.call_sync().await?, "sync")?;
    let sync_wall = ts.elapsed().as_secs_f64() * 1000.0;
    let sync_stats = stats.snapshot() - before_sync;

    // ---- READ phase ----
    stats.reset_peak();
    let before_read = stats.snapshot();
    let tr = Instant::now();
    let mut total_read = 0usize;
    for i in 0..args.n {
        let path = format!("{dir}/f{i:05}.bin");
        let got = guest(bindings.call_read_file(path).await?, "read")?;
        total_read += got.len();
    }
    let read_wall = tr.elapsed().as_secs_f64() * 1000.0;
    let read_stats = stats.snapshot() - before_read;
    anyhow::ensure!(
        total_read == args.n * args.file_size,
        "read-back size mismatch"
    );

    // ---- RE-READ phase ----
    stats.reset_peak();
    let before_reread = stats.snapshot();
    let trr = Instant::now();
    let mut total_reread = 0usize;
    for i in 0..args.n {
        let path = format!("{dir}/f{i:05}.bin");
        let got = guest(bindings.call_read_file(path).await?, "reread")?;
        total_reread += got.len();
    }
    let reread_wall = trr.elapsed().as_secs_f64() * 1000.0;
    let reread_stats = stats.snapshot() - before_reread;
    anyhow::ensure!(
        total_reread == args.n * args.file_size,
        "reread size mismatch"
    );

    println!("\n== RESULTS ({backend_label}) ==");
    println!("WRITE {} files:", args.n);
    write_stats.print("write", write_wall);
    println!("  per-file: {:.2} ms", write_wall / args.n as f64);
    println!("SYNC:");
    sync_stats.print("sync", sync_wall);
    println!("READ {} files (cold):", args.n);
    read_stats.print("read", read_wall);
    println!("  per-file: {:.2} ms", read_wall / args.n as f64);
    println!("RE-READ {} files (warm cache):", args.n);
    reread_stats.print("reread", reread_wall);
    println!("  per-file: {:.2} ms", reread_wall / args.n as f64);

    let total = write_stats
        .add(sync_stats)
        .add(read_stats)
        .add(reread_stats);
    println!(
        "\nTOTAL: {} import calls, host-busy {:.1} ms, MAX in-flight = {} (1 == fully serialized)",
        total.calls(),
        total.busy_ns as f64 / 1e6,
        total.max_in_flight,
    );

    // ---- LIST-MANY probe (via guest path API) ---------------------------
    stats.reset_peak();
    let before_ls = stats.snapshot();
    let t_ls = Instant::now();
    let seg_count = guest(bindings.call_probe_list_segments().await?, "probe-list-segments")?;
    let ls_wall = t_ls.elapsed().as_secs_f64() * 1000.0;
    let ls_stats = stats.snapshot() - before_ls;
    println!("\n== LIST-MANY probe ==");
    println!("  Enumerated {seg_count} segment(s) in {ls_wall:.1} ms");
    ls_stats.print("list-many", ls_wall);
    println!(
        "  batch WIT calls={} sub-ops in batches={}",
        ls_stats.batch_calls, ls_stats.batch_sub_total,
    );

    Ok(())
}

fn guest<T>(r: Result<T, String>, ctx: &str) -> Result<T> {
    r.map_err(|e| anyhow::anyhow!("{ctx}: {e}"))
}
