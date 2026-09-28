//! `zerofs demo` -- mount the guest, exercise both the path API and the
//! exported wasi:filesystem, and prove durability via a run-counter that
//! climbs across process restarts.

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use wasmtime::component::Component;
use wasmtime::Store;

use zerofs_host::bindings::exports;
use zerofs_host::{
    build_engine, build_linker, build_linker_with_ro_preopens, StateBuilder, ZerofsComponent,
};

use crate::mount_config::{self, MountedBackend};

#[derive(ClapArgs)]
pub struct Args {
    /// Path to the guest component wasm.
    #[arg(default_value = "target/wasm32-wasip1/debug/guest.wasm")]
    guest_wasm: String,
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

    // Any s3ro backend registered => swap in the native read-only
    // wasi:filesystem shim; its preopens serve those mounts alongside the
    // zerofs guest's own exported preopen.
    let use_ro = mount_config::has_ro_backend(mounts);
    let linker = if use_ro {
        build_linker_with_ro_preopens(&engine)?
    } else {
        build_linker(&engine)?
    };

    // Iterate all registered preopens for visibility, then pick one to drive
    // the guest instance. The zerofs guest exports a single
    // wasi:filesystem/preopens; multi-backend support at the CLI layer
    // records N mount specs, but the currently-shippable variant is
    // Zerofs -- s3ro's wasi preopen materialization is TODO (see
    // zerofs_host::backends::preopens for the pending work).
    for (i, m) in mounts.iter().enumerate() {
        println!(
            "[demo] mount[{i}] kind={} mount={:?} store={}",
            m.spec.kind.as_str(),
            m.spec.mount,
            m.store_label,
        );
    }
    let picked = mount_config::pick(mounts, preopen_name)?;
    let backend_label = picked.store_label.clone();
    println!(
        "[demo] driving guest against mount[{}] ({})",
        picked.spec.mount, backend_label
    );
    let store_backend = picked.backend.object_store();
    let mut state = StateBuilder::new().build(store_backend);
    // Register the RO mounts into state.ro_fs BEFORE instantiation -- the
    // preopens handler enumerates that field the moment the composed
    // component calls get-directories. Zerofs mounts are a no-op here.
    mount_config::register_all(mounts, &mut state)?;
    let mut store = Store::new(&engine, state);

    let bindings = ZerofsComponent::instantiate_async(&mut store, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating component")?;

    println!(
        "[demo] {}",
        bindings
            .call_version(&mut store)
            .await
            .map_err(anyhow::Error::from)?
    );

    guest(bindings.call_mount(&mut store).await, "mount")?;

    // Durability across process restarts: read a run counter that a PREVIOUS
    // process persisted (to the object store, e.g. S3), then increment and
    // write it back. Running this repeatedly against the same store must show
    // the counter climbing -- proof the filesystem survives process exit.
    let counter_path = "/run-counter.txt";
    let prev: u64 = match bindings.call_read_file(&mut store, counter_path).await {
        Ok(Ok(bytes)) => String::from_utf8_lossy(&bytes).trim().parse().unwrap_or(0),
        _ => 0,
    };
    let run = prev + 1;
    guest(
        bindings
            .call_write_file(&mut store, counter_path, run.to_string().as_bytes())
            .await,
        "write run-counter",
    )?;
    guest(bindings.call_sync(&mut store).await, "sync")?;
    if prev == 0 {
        println!("[demo] durability: first run against this store; run-counter now 1");
    } else {
        println!("[demo] durability: a PREVIOUS process left run-counter={prev}; now {run}");
    }
    let root = guest(bindings.call_list_dir(&mut store, "/").await, "list-dir /")?;

    // Exercise the exported wasi:filesystem too.
    use exports::wasi::filesystem::types::{DescriptorFlags, OpenFlags, PathFlags};
    let dirs = bindings
        .wasi_filesystem_preopens()
        .call_get_directories(&mut store)
        .await
        .map_err(anyhow::Error::from)?;
    let (rootfd, _) = dirs.into_iter().next().context("no preopen")?;
    let types = bindings.wasi_filesystem_types();
    let d = types.descriptor();
    let fd = d
        .call_open_at(
            &mut store,
            rootfd,
            PathFlags::empty(),
            "wasi.txt",
            OpenFlags::CREATE,
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("open-at: {e:?}"))?;
    let m = b"via wasi:filesystem over the async import".to_vec();
    d.call_write(&mut store, fd, &m, 0)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("write: {e:?}"))?;
    let (back, _) = d
        .call_read(&mut store, fd, 4096, 0)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("read: {e:?}"))?;
    anyhow::ensure!(back == m, "wasi read-back mismatch");

    // Durability via the POSIX path: open, write, then the descriptor's `sync`
    // (fsync) makes it durable -- no top-level `sync` export call.
    let wcfd = d
        .call_open_at(
            &mut store,
            rootfd,
            PathFlags::empty(),
            "wasi-counter.txt",
            OpenFlags::CREATE,
            DescriptorFlags::READ | DescriptorFlags::WRITE,
        )
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("open wasi-counter: {e:?}"))?;
    let wprev: u64 = match d.call_read(&mut store, wcfd, 4096, 0).await {
        Ok(Ok((bytes, _))) => String::from_utf8_lossy(&bytes).trim().parse().unwrap_or(0),
        _ => 0,
    };
    let wrun = wprev + 1;
    d.call_set_size(&mut store, wcfd, 0)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("truncate wasi-counter: {e:?}"))?;
    let t_w = std::time::Instant::now();
    d.call_write(&mut store, wcfd, wrun.to_string().as_bytes(), 0)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("write wasi-counter: {e:?}"))?;
    let write_ms = t_w.elapsed().as_secs_f64() * 1e3;
    let t_s = std::time::Instant::now();
    d.call_sync(&mut store, wcfd)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(|e| anyhow::anyhow!("wasi sync: {e:?}"))?;
    let sync_ms = t_s.elapsed().as_secs_f64() * 1e3;
    println!(
        "[demo] durability (wasi sync): wasi-counter {wprev} -> {wrun} \
         (buffered write {write_ms:.1}ms, fsync {sync_ms:.1}ms)"
    );

    println!("[demo] list / -> {root:?}");
    println!(
        "[demo] wasi:filesystem read back {:?}",
        String::from_utf8_lossy(&back)
    );
    println!("[demo] OK: ZeroFS works over the ASYNC object-store import ({backend_label})");
    Ok(())
}

fn guest<T>(r: wasmtime::Result<Result<T, String>>, ctx: &str) -> Result<T> {
    r.map_err(anyhow::Error::from)
        .with_context(|| ctx.to_string())?
        .map_err(|e| anyhow::anyhow!("{ctx}: {e}"))
}
