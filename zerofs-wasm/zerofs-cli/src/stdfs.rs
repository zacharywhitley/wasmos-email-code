//! `zerofs stdfs` — run a `wasi:cli/run` component composed onto ZeroFS.
//! Optionally verify persistence by loading a plain guest against the same
//! object store and reading back a known file.
//!
//! Migrated 2026-09-28 from `wasmtime_wasi::p2::bindings::Command` to
//! `wasmos_runtime_api::Instance::call_wasi_command` — the wasmos-runtime-
//! api's equivalent wasi:cli/run driver.

use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime};
use zerofs_host::{
    build_host_imports, build_host_imports_with_ro, build_runtime, wasi_environment_from_intent,
    HostState, NoopObserver, StateBuilder, ZerofsComponent,
};

use crate::mount_config::{self, MountedBackend};

#[derive(ClapArgs)]
pub struct Args {
    /// Path to the composed command component (std::fs consumer + ZeroFS).
    composed_wasm: String,
    /// Optional plain `guest.wasm` — when set, mount it against the same
    /// object store after the composed run and verify `/data/hello.txt`.
    #[arg(long)]
    verify_with: Option<String>,
}

fn new_state(store: Arc<dyn object_store::ObjectStore>) -> HostState<NoopObserver> {
    StateBuilder::new()
        .inherit_stdin(true)
        .inherit_env(true)
        .args(&["stdfs-consumer"])
        .build(store)
}

pub async fn run(args: Args, mounts: &[MountedBackend], preopen_name: Option<&str>) -> Result<()> {
    let runtime = build_runtime()?;
    let component = runtime
        .compile_component(
            ComponentSource::Path {
                path: args.composed_wasm.clone().into(),
                name: Some("stdfs-composed".to_string()),
            },
            Default::default(),
        )
        .await
        .with_context(|| format!("loading composed component from {}", args.composed_wasm))?;

    let picked = mount_config::pick(mounts, preopen_name)?;
    let backend_label = picked.store_label.clone();
    let store = picked.backend.object_store();
    let use_ro = mount_config::has_ro_backend(mounts);
    println!(
        "[stdfs] driving mount[{}] backend: {backend_label}",
        picked.spec.mount
    );

    // 1) Run the composed std::fs command component through wasi:cli/run.
    let mut state = new_state(store.clone());
    mount_config::register_all(mounts, &mut state)?;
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
        .context("instantiating composed command component")?;
    match instance
        .call_wasi_command()
        .await
        .context("calling wasi:cli/run")?
    {
        Ok(()) => println!("[stdfs] guest wasi:cli/run returned Ok"),
        Err(()) => anyhow::bail!("guest wasi:cli/run returned Err"),
    }

    // 2) Optionally verify persistence with a fresh plain-guest instance
    //    against the same object store.
    let Some(guest_path) = args.verify_with else {
        println!(
            "[stdfs] OK: std::fs program ran through ZeroFS \
             (--verify-with <plain-guest.wasm> to also verify persistence)"
        );
        return Ok(());
    };
    let guest_component = runtime
        .compile_component(
            ComponentSource::Path {
                path: guest_path.clone().into(),
                name: Some("zerofs-plain-guest".to_string()),
            },
            Default::default(),
        )
        .await
        .with_context(|| format!("loading plain guest from {guest_path}"))?;
    let mut verify_state = new_state(store);
    mount_config::register_all(mounts, &mut verify_state)?;
    let verify_wasi = wasi_environment_from_intent(&verify_state.wasi_intent);
    let verify_imports = if use_ro {
        build_host_imports_with_ro::<NoopObserver>()
    } else {
        build_host_imports::<NoopObserver>()
    };
    let verify_ctx = ExecutionContext::new()
        .with_wasi(verify_wasi)
        .with_host_imports(verify_imports)
        .with_consumer_state(verify_state);
    let mut verify_instance = runtime
        .instantiate(&guest_component, verify_ctx)
        .await
        .context("instantiating plain ZeroFS for verification")?;
    let mut zerofs = ZerofsComponent::new(&mut verify_instance);
    zerofs
        .call_mount()
        .await
        .context("verify mount call")?
        .map_err(anyhow::Error::msg)
        .context("verify mount")?;
    let bytes = zerofs
        .call_read_file("/data/hello.txt".to_string())
        .await
        .context("verify read-file call")?
        .map_err(anyhow::Error::msg)
        .context("verify read-file /data/hello.txt")?;
    let text = String::from_utf8_lossy(&bytes);
    println!("[stdfs] verified via a fresh ZeroFS read-file: /data/hello.txt = {text:?}");
    anyhow::ensure!(
        text == "hello from std::fs backed by ZeroFS",
        "verification mismatch: {text:?}"
    );
    println!("[stdfs] OK: std::fs write landed in ZeroFS and persisted to the object store");
    Ok(())
}
