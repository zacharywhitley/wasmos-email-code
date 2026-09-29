//! `zerofs bench` — write/sync/read/re-read N files, printing per-phase
//! wall time plus object-store call counts and the max-in-flight
//! high-water mark. Also exercises the RMW-BATCH extent path via the
//! exported wasi:filesystem/types resource.
//!
//! Migrated 2026-09-28 (path API) + 2026-09-29 (RMW-BATCH + LIST-MANY
//! probes) to wasmos-runtime-api.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime};
use zerofs_host::bindings::{DescriptorFlags, OpenFlags, PathFlags};
use zerofs_host::{
    build_host_imports, build_host_imports_with_ro, build_runtime, wasi_environment_from_intent,
    AtomicStatsObserver, StateBuilder, ZerofsComponent,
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
    let mut state = StateBuilder::new().build_with(store, stats.clone());
    mount_config::register_all(mounts, &mut state)?;
    let use_ro = mount_config::has_ro_backend(mounts);
    let wasi = wasi_environment_from_intent(&state.wasi_intent);
    let imports = if use_ro {
        build_host_imports_with_ro::<AtomicStatsObserver>()
    } else {
        build_host_imports::<AtomicStatsObserver>()
    };
    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_host_imports(imports)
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

    // ---- RMW-BATCH probe ------------------------------------------------
    //
    // Exercises `ExtentStore::write` -> `read_many`. Write 512 KiB (16
    // 32-KiB extents), sync, then partial-overwrite [16 KiB, 496 KiB) —
    // extents 0 and 15 are partially covered so RMW pre-reads them via a
    // single batched get-range-many. Under a backend with real yield
    // points (S3 / ZEROFS_SIM_LATENCY_MS) max-in-flight = 2; in-memory
    // completes synchronously and stays at 1.
    let dirs = bindings.wasi_filesystem_preopens().call_get_directories().await?;
    let (rootfd, _) = dirs.into_iter().next().context("no preopen")?;
    let mut types = bindings.wasi_filesystem_types();
    let fd = types
        .call_descriptor_open_at(
            rootfd,
            PathFlags::default(),
            "rmw-probe.bin".to_string(),
            OpenFlags { create: true, ..Default::default() },
            DescriptorFlags { read: true, write: true, ..Default::default() },
        )
        .await?
        .map_err(|e| anyhow::anyhow!("open rmw-probe: {e:?}"))?;
    let initial = vec![0x33u8; 512 * 1024];
    types
        .call_descriptor_write(fd.clone(), initial, 0)
        .await?
        .map_err(|e| anyhow::anyhow!("initial write: {e:?}"))?;
    types
        .call_descriptor_sync(fd.clone())
        .await?
        .map_err(|e| anyhow::anyhow!("sync rmw-probe: {e:?}"))?;
    stats.reset_peak();
    let before_rmw = stats.snapshot();
    let t_rmw = Instant::now();
    let patch = vec![0xffu8; 480 * 1024];
    types
        .call_descriptor_write(fd, patch, 16 * 1024)
        .await?
        .map_err(|e| anyhow::anyhow!("partial overwrite: {e:?}"))?;
    let rmw_wall = t_rmw.elapsed().as_secs_f64() * 1000.0;
    let rmw_stats = stats.snapshot() - before_rmw;
    println!("\n== RMW-BATCH probe ==");
    println!("Partial-overwrite touching 2 boundary extents:");
    rmw_stats.print("rmw", rmw_wall);
    println!(
        "  batch WIT calls={} sub-ops in batches={} (mean {:.1})",
        rmw_stats.batch_calls,
        rmw_stats.batch_sub_total,
        if rmw_stats.batch_calls > 0 {
            rmw_stats.batch_sub_total as f64 / rmw_stats.batch_calls as f64
        } else {
            0.0
        },
    );
    if rmw_stats.batch_calls > 0 {
        println!(
            "  -> {} sub-ops packed into {} guest fiber suspension(s)",
            rmw_stats.batch_sub_total, rmw_stats.batch_calls,
        );
    }
    println!(
        "  MAX in-flight during RMW window = {} (>=2 needs a backend with real yield points)",
        rmw_stats.max_in_flight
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
