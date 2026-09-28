//! `zerofs stdfs` -- run a `wasi:cli/run` component composed onto ZeroFS.
//! Optionally verify persistence by loading a plain guest against the same
//! object store and reading back a known file.

use std::sync::Arc;

use anyhow::{Context, Result};
use clap::Args as ClapArgs;
use wasmtime::component::Component;
use wasmtime::Store;
use wasmtime_wasi::p2::bindings::Command;

use zerofs_host::{
    build_engine, build_linker, build_linker_with_ro_preopens, HostState, StateBuilder,
    ZerofsComponent,
};

use crate::mount_config::{self, MountedBackend};

#[derive(ClapArgs)]
pub struct Args {
    /// Path to the composed command component (std::fs consumer + ZeroFS).
    composed_wasm: String,
    /// Optional plain `guest.wasm` -- when set, mount it against the same
    /// object store after the composed run and verify `/data/hello.txt`.
    #[arg(long)]
    verify_with: Option<String>,
}

fn new_state(
    store: Arc<dyn object_store::ObjectStore>,
    mounts: &[MountedBackend],
) -> Result<HostState> {
    let mut state = StateBuilder::new()
        .inherit_stdin(true)
        .inherit_env(true)
        .args(&["stdfs-consumer"])
        .build(store);
    // Populate the RO preopens registry so the custom
    // wasi:filesystem/preopens handler enumerates the s3ro mounts.
    mount_config::register_all(mounts, &mut state)?;
    Ok(state)
}

pub async fn run(
    args: Args,
    mounts: &[MountedBackend],
    preopen_name: Option<&str>,
) -> Result<()> {
    let engine = build_engine()?;
    let component = Component::from_file(&engine, &args.composed_wasm)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading composed component from {}", args.composed_wasm))?;

    let use_ro = mount_config::has_ro_backend(mounts);
    let linker = if use_ro {
        build_linker_with_ro_preopens(&engine)?
    } else {
        build_linker(&engine)?
    };

    let picked = mount_config::pick(mounts, preopen_name)?;
    let backend = picked.store_label.clone();
    let store = picked.backend.object_store();
    println!(
        "[stdfs] driving mount[{}] backend: {backend}",
        picked.spec.mount
    );

    // 1) Run the composed std::fs command component through wasi:cli/run.
    let mut store_cell = Store::new(&engine, new_state(store.clone(), mounts)?);
    let command = Command::instantiate_async(&mut store_cell, &component, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating composed command component")?;
    let run_result = command
        .wasi_cli_run()
        .call_run(&mut store_cell)
        .await
        .map_err(anyhow::Error::from)
        .context("calling wasi:cli/run")?;
    match run_result {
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
    let guest = Component::from_file(&engine, &guest_path)
        .map_err(anyhow::Error::from)
        .with_context(|| format!("loading plain guest from {guest_path}"))?;
    let mut verify_store = Store::new(&engine, new_state(store, mounts)?);
    let zerofs = ZerofsComponent::instantiate_async(&mut verify_store, &guest, &linker)
        .await
        .map_err(anyhow::Error::from)
        .context("instantiating plain ZeroFS for verification")?;
    zerofs
        .call_mount(&mut verify_store)
        .await
        .map_err(anyhow::Error::from)?
        .map_err(anyhow::Error::msg)
        .context("verify mount")?;
    let bytes = zerofs
        .call_read_file(&mut verify_store, "/data/hello.txt")
        .await
        .map_err(anyhow::Error::from)?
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
