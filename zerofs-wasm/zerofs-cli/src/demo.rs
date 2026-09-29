//! `zerofs demo` — mount the guest, exercise the path API + the exported
//! wasi:filesystem, and prove durability via a run-counter that climbs
//! across process restarts.
//!
//! Migrated 2026-09-29 to wasmos-runtime-api. The wasi:filesystem/types
//! probe rides on the Slice 3c exported-resource-method dispatch that
//! m5p1-host proved.

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime};
use zerofs_host::bindings::{DescriptorFlags, OpenFlags, PathFlags};
use zerofs_host::{
    build_host_imports, build_host_imports_with_ro, build_runtime, wasi_environment_from_intent,
    NoopObserver, StateBuilder, ZerofsComponent,
};

use crate::mount_config::{self, MountedBackend};

#[derive(ClapArgs)]
pub struct Args {
    /// Path to the guest component wasm.
    #[arg(default_value = "target/wasm32-wasip1/debug/guest.wasm")]
    guest_wasm: String,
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
            "[demo] mount[{i}] kind={} mount={:?} store={}",
            m.spec.kind.as_str(),
            m.spec.mount,
            m.store_label,
        );
    }
    let picked = mount_config::pick(mounts, preopen_name)?;
    println!(
        "[demo] driving guest against mount[{}] ({})",
        picked.spec.mount, picked.store_label
    );
    let store_backend = picked.backend.object_store();
    let mut state = StateBuilder::new().build(store_backend);
    mount_config::register_all(mounts, &mut state)?;
    let use_ro = mount_config::has_ro_backend(mounts);
    let wasi = wasi_environment_from_intent(&state.wasi_intent);
    let imports = if use_ro {
        build_host_imports_with_ro::<NoopObserver>()
    } else {
        build_host_imports::<NoopObserver>()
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
    println!("[demo] {}", bindings.call_version().await?);

    guest(bindings.call_mount().await?, "mount")?;

    // Durability across process restarts.
    let counter_path = "/run-counter.txt";
    let prev: u64 = match bindings.call_read_file(counter_path.to_string()).await? {
        Ok(bytes) => String::from_utf8_lossy(&bytes).trim().parse().unwrap_or(0),
        Err(_) => 0,
    };
    let run = prev + 1;
    guest(
        bindings
            .call_write_file(counter_path.to_string(), run.to_string().into_bytes())
            .await?,
        "write run-counter",
    )?;
    guest(bindings.call_sync().await?, "sync")?;
    if prev == 0 {
        println!("[demo] durability: first run against this store; run-counter now 1");
    } else {
        println!("[demo] durability: a PREVIOUS process left run-counter={prev}; now {run}");
    }
    let root = guest(bindings.call_list_dir("/".to_string()).await?, "list-dir /")?;

    // Exercise the exported wasi:filesystem/types too — proves the
    // Slice 3c exported-resource-method pattern works end-to-end at
    // scale against a wasip2 std-shaped filesystem surface.
    let dirs = bindings.wasi_filesystem_preopens().call_get_directories().await?;
    let (rootfd, _) = dirs.into_iter().next().context("no preopen")?;
    let mut types = bindings.wasi_filesystem_types();
    let fd = types
        .call_descriptor_open_at(
            rootfd.clone(),
            PathFlags::default(),
            "wasi.txt".to_string(),
            OpenFlags { create: true, ..Default::default() },
            DescriptorFlags { read: true, write: true, ..Default::default() },
        )
        .await?
        .map_err(|e| anyhow::anyhow!("open-at: {e:?}"))?;
    let m = b"via wasi:filesystem over the async import".to_vec();
    types
        .call_descriptor_write(fd.clone(), m.clone(), 0)
        .await?
        .map_err(|e| anyhow::anyhow!("write: {e:?}"))?;
    let (back, _eof) = types
        .call_descriptor_read(fd.clone(), 4096, 0)
        .await?
        .map_err(|e| anyhow::anyhow!("read: {e:?}"))?;
    anyhow::ensure!(back == m, "wasi read-back mismatch");

    // Durability via the POSIX path: open + write + descriptor sync.
    let wcfd = types
        .call_descriptor_open_at(
            rootfd,
            PathFlags::default(),
            "wasi-counter.txt".to_string(),
            OpenFlags { create: true, ..Default::default() },
            DescriptorFlags { read: true, write: true, ..Default::default() },
        )
        .await?
        .map_err(|e| anyhow::anyhow!("open wasi-counter: {e:?}"))?;
    let wprev: u64 = match types.call_descriptor_read(wcfd.clone(), 4096, 0).await? {
        Ok((bytes, _)) => String::from_utf8_lossy(&bytes).trim().parse().unwrap_or(0),
        Err(_) => 0,
    };
    let wrun = wprev + 1;
    types
        .call_descriptor_set_size(wcfd.clone(), 0)
        .await?
        .map_err(|e| anyhow::anyhow!("truncate wasi-counter: {e:?}"))?;
    let t_w = std::time::Instant::now();
    types
        .call_descriptor_write(wcfd.clone(), wrun.to_string().into_bytes(), 0)
        .await?
        .map_err(|e| anyhow::anyhow!("write wasi-counter: {e:?}"))?;
    let write_ms = t_w.elapsed().as_secs_f64() * 1e3;
    let t_s = std::time::Instant::now();
    types
        .call_descriptor_sync(wcfd)
        .await?
        .map_err(|e| anyhow::anyhow!("wasi sync: {e:?}"))?;
    let sync_ms = t_s.elapsed().as_secs_f64() * 1e3;
    println!(
        "[demo] durability (wasi sync): wasi-counter {wprev} -> {wrun} \
         (buffered write {write_ms:.1}ms, fsync {sync_ms:.1}ms)"
    );

    println!("[demo] list / -> {root:?}");
    println!("[demo] wasi:filesystem read back {:?}", String::from_utf8_lossy(&back));
    println!("[demo] OK: ZeroFS works over the ASYNC object-store import");
    Ok(())
}

fn guest<T>(r: Result<T, String>, ctx: &str) -> Result<T> {
    r.map_err(|e| anyhow::anyhow!("{ctx}: {e}"))
}
