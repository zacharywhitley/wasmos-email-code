//! `zerofs demo` — mount the guest, exercise the path API, and prove
//! durability via a run-counter that climbs across process restarts.
//!
//! Migrated 2026-09-28 to wasmos-runtime-api. The pre-migration
//! wasi:filesystem/types direct-access probe (open-at/write/read via the
//! guest's exported wasi:filesystem interface) is deferred — accessing
//! exported resources across the wasmos-bindgen host boundary is a Slice
//! 3f-style follow-on. The guest path API (mount / write-file / read-file
//! / list-dir / sync) fully exercises the object-store hop.

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime};
use zerofs_host::{
    build_host_imports, build_runtime, wasi_environment_from_intent, NoopObserver, StateBuilder,
    ZerofsComponent,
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

    // Register mounts (Zerofs = no-op; s3ro would error at register).
    mount_config::register_all(mounts)?;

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
    let state = StateBuilder::new().build(store_backend);
    let wasi = wasi_environment_from_intent(&state.wasi_intent);
    let ctx = ExecutionContext::new()
        .with_wasi(wasi)
        .with_host_imports(build_host_imports::<NoopObserver>())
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
    println!("[demo] list / -> {root:?}");
    println!("[demo] OK: ZeroFS works over the ASYNC object-store import");
    Ok(())
}

fn guest<T>(r: Result<T, String>, ctx: &str) -> Result<T> {
    r.map_err(|e| anyhow::anyhow!("{ctx}: {e}"))
}
