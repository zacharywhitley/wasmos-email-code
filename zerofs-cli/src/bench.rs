//! `zerofs bench` -- write/sync/read/re-read N files, printing per-phase wall
//! time plus object-store call counts and the max-in-flight high-water mark.

use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use wasmtime::component::Component;
use wasmtime::Store;

use zerofs_host::bindings::exports;
use zerofs_host::{
    build_engine, build_linker, build_linker_with_ro_preopens, AtomicStatsObserver, StateBuilder,
    ZerofsComponent,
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

pub async fn run(
    args: Args,
    mounts: &[MountedBackend],
    preopen_name: Option<&str>,
) -> Result<()> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &args.guest_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading component from {}", args.guest_wasm))?;

    let use_ro = mount_config::has_ro_backend(mounts);
    let linker = if use_ro {
        build_linker_with_ro_preopens::<AtomicStatsObserver>(&engine)?
    } else {
        build_linker::<AtomicStatsObserver>(&engine)?
    };

    // Iterate all registered preopens for visibility, then pick one to bench
    // against. The zerofs guest exports a single wasi:filesystem/preopens;
    // multi-backend support at the CLI layer records N mount specs, but the
    // currently-shippable variant is Zerofs -- s3ro's wasi preopen
    // materialization is TODO.
    for (i, m) in mounts.iter().enumerate() {
        println!(
            "[bench] mount[{i}] kind={} mount={:?} store={}",
            m.spec.kind.as_str(),
            m.spec.mount,
            m.store_label,
        );
    }
    let picked = mount_config::pick(mounts, preopen_name)?;
    let backend = picked.store_label.clone();
    let store = picked.backend.object_store();
    let stats = Arc::new(AtomicStatsObserver::new());
    println!(
        "[bench] driving mount[{}] backend: {backend} | N={} files x {} bytes",
        picked.spec.mount, args.n, args.file_size
    );
    let mut state = StateBuilder::new().build_with(store, stats.clone());
    mount_config::register_all(mounts, &mut state)?;
    let mut store = Store::new(&engine, state);

    let bindings = ZerofsComponent::instantiate_async(&mut store, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating component")?;

    // Unique per-run dir so repeated runs against a persistent bucket (S3) do
    // not collide with a previously-persisted /bench tree.
    let run_id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = format!("/bench-{run_id}");
    guest(bindings.call_mount(&mut store).await, "mount")?;
    guest(bindings.call_make_dir(&mut store, &dir).await, "mkdir dir")?;
    guest(bindings.call_sync(&mut store).await, "sync warm")?;

    let payload: Vec<u8> = (0..args.file_size).map(|i| (i * 31 + 7) as u8).collect();

    // Reset the peak between phases so each phase's `max_in_flight` reflects
    // the peak observed inside THAT window (not a running high-water carried
    // forward from mount's WAL frontier probe or earlier phases).

    // ---- WRITE phase ----
    stats.reset_peak();
    let before = stats.snapshot();
    let t0 = Instant::now();
    for i in 0..args.n {
        let path = format!("{dir}/f{i:05}.bin");
        guest(
            bindings.call_write_file(&mut store, &path, &payload).await,
            "write",
        )?;
    }
    let write_wall = t0.elapsed().as_secs_f64() * 1000.0;
    let write_stats = stats.snapshot() - before;

    // ---- SYNC (durability barrier) ----
    stats.reset_peak();
    let before_sync = stats.snapshot();
    let ts = Instant::now();
    guest(bindings.call_sync(&mut store).await, "sync")?;
    let sync_wall = ts.elapsed().as_secs_f64() * 1000.0;
    let sync_stats = stats.snapshot() - before_sync;

    // ---- READ phase ----
    stats.reset_peak();
    let before_read = stats.snapshot();
    let tr = Instant::now();
    let mut total_read = 0usize;
    for i in 0..args.n {
        let path = format!("{dir}/f{i:05}.bin");
        let got = guest(bindings.call_read_file(&mut store, &path).await, "read")?;
        total_read += got.len();
    }
    let read_wall = tr.elapsed().as_secs_f64() * 1000.0;
    let read_stats = stats.snapshot() - before_read;
    anyhow::ensure!(
        total_read == args.n * args.file_size,
        "read-back size mismatch"
    );

    // ---- RE-READ phase (same files) ----
    stats.reset_peak();
    let before_reread = stats.snapshot();
    let trr = Instant::now();
    let mut total_reread = 0usize;
    for i in 0..args.n {
        let path = format!("{dir}/f{i:05}.bin");
        let got = guest(bindings.call_read_file(&mut store, &path).await, "reread")?;
        total_reread += got.len();
    }
    let reread_wall = trr.elapsed().as_secs_f64() * 1000.0;
    let reread_stats = stats.snapshot() - before_reread;
    anyhow::ensure!(
        total_reread == args.n * args.file_size,
        "reread size mismatch"
    );

    println!("\n== RESULTS ({backend}) ==");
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

    // ---- RMW-BATCH probe -------------------------------------------------
    //
    // Exercises `ExtentStore::write` -> `read_many` -- the site the ZeroFS
    // fork patch wired through the batch reader. Write a 512 KiB file (16
    // EXTENT_SIZE=32KiB extents), sync it to the object store (evicting the
    // open segment so reads hit disk), then partial-overwrite a range that
    // touches the boundary extents partially. That RMW fill collects the
    // partially-overwritten extents and issues ONE `get-range-many` WIT hop
    // covering ALL of them -- so the observer should report max-in-flight
    // equal to the number of pre-read extents, not 1.
    let dirs = bindings
        .wasi_filesystem_preopens()
        .call_get_directories(&mut store)
        .await
        .map_err(anyhow::Error::from)?;
    let (rootfd, _) = dirs.into_iter().next().context("no preopen")?;
    let types = bindings.wasi_filesystem_types();
    let dh = types.descriptor();
    use exports::wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};
    let fd = dh
        .call_open_at(
            &mut store,
            rootfd,
            PathFlags::empty(),
            "rmw-probe.bin",
            OpenFlags::CREATE,
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("open rmw-probe: {e:?}"))?;
    let initial = vec![0x33u8; 512 * 1024];
    dh.call_write(&mut store, fd, &initial, 0)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("initial write: {e:?}"))?;
    dh.call_sync(&mut store, fd)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("sync rmw-probe: {e:?}"))?;
    // Partial overwrite [16KiB, 16KiB + 480KiB) -- starts partway into extent
    // 0, ends partway into extent 15. Extents 1..15 are fully overwritten
    // (skipped by read_many); extents 0 and 15 need pre-read. So the batch
    // should have 2 items, max-in-flight = 2 (under a backend with real
    // yield points, e.g. S3 or the ZEROFS_SIM_LATENCY_MS throttle shim).
    stats.reset_peak();
    let before_rmw = stats.snapshot();
    let t_rmw = Instant::now();
    let patch = vec![0xffu8; 480 * 1024];
    dh.call_write(&mut store, fd, &patch, 16 * 1024)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("partial overwrite: {e:?}"))?;
    let rmw_wall = t_rmw.elapsed().as_secs_f64() * 1000.0;
    let rmw_stats = stats.snapshot() - before_rmw;
    println!("\n== RMW-BATCH probe (batch reader wired all the way through) ==");
    println!("Partial-overwrite that touches 2 extents at the edges (extents 0 and 15):");
    rmw_stats.print("rmw", rmw_wall);
    println!(
        "  batch WIT calls={} sub-ops in batches={} (mean batch size {:.1})",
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
            "  -> {} sub-ops packed into {} guest fiber suspensions \
             (saved {} WIT round-trips)",
            rmw_stats.batch_sub_total,
            rmw_stats.batch_calls,
            rmw_stats.batch_sub_total.saturating_sub(rmw_stats.batch_calls),
        );
    } else {
        println!("  -> no batch calls fired (probably the RMW didn't touch >1 extent)");
    }
    println!(
        "  MAX in-flight during RMW window = {} (>= batch size only under a backend with \
         real yield points, e.g. S3 or ZEROFS_SIM_LATENCY_MS; in-memory completes each \
         sub-future synchronously so it stays at 1)",
        rmw_stats.max_in_flight
    );

    // ---- LIST-MANY probe ------------------------------------------------
    //
    // Invokes the `probe-list-segments` guest export, which walks ZeroFS's
    // 256-shard segment listing via `BatchObjectStore::list_many`. When
    // batching is wired (it is, in the guest), we expect ONE batch WIT call
    // carrying 256 sub-listings.
    stats.reset_peak();
    let before_ls = stats.snapshot();
    let t_ls = Instant::now();
    let seg_count = guest(
        bindings.call_probe_list_segments(&mut store).await,
        "probe-list-segments",
    )?;
    let ls_wall = t_ls.elapsed().as_secs_f64() * 1000.0;
    let ls_stats = stats.snapshot() - before_ls;
    println!(
        "\n== LIST-MANY probe (256 shard prefixes -> batch WIT call) =="
    );
    println!(
        "  Enumerated {seg_count} segment(s) in {ls_wall:.1} ms"
    );
    ls_stats.print("list-many", ls_wall);
    println!(
        "  batch WIT calls={} sub-ops in batches={} (mean batch size {:.1})",
        ls_stats.batch_calls,
        ls_stats.batch_sub_total,
        if ls_stats.batch_calls > 0 {
            ls_stats.batch_sub_total as f64 / ls_stats.batch_calls as f64
        } else {
            0.0
        },
    );
    if ls_stats.batch_calls > 0 {
        println!(
            "  -> {} sub-listings packed into {} guest fiber suspension(s) \
             (saved {} WIT round-trips)",
            ls_stats.batch_sub_total,
            ls_stats.batch_calls,
            ls_stats.batch_sub_total.saturating_sub(ls_stats.batch_calls),
        );
    }

    Ok(())
}

fn guest<T>(r: wasmtime::Result<Result<T, String>>, ctx: &str) -> Result<T> {
    r.map_err(anyhow::Error::from)
        .with_context(|| ctx.to_string())?
        .map_err(|e| anyhow::anyhow!("{ctx}: {e}"))
}
