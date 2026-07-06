//! Rebuild the `webauthn-hello-broker` wasip2 guest before this
//! crate's tests compile and export its `.wasm` path as
//! `WEBAUTHN_HELLO_BROKER_WASM` so `tests/backend_parity.rs` and
//! `tests/embedded_pty.rs` can `include_bytes!(env!("..."))` it in.
//!
//! Mirrors `crates/webmachine-runtime/build.rs` — same inner-cargo
//! invocation, same env scrubbing, same failure-mode diagnostic —
//! because we need the same wasm blob available to a *different*
//! crate's test binary and `cargo::rustc-env` is scoped to the
//! emitting crate.  The build script's overhead is a single `cargo
//! build` inside the workspace target dir; cargo's own file lock
//! coordinates with the runtime crate's identical invocation.

use std::env;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};

fn main() {
    if let Err(e) = run() {
        eprintln!("build.rs failed:\n{:?}", e);
        panic!("failed to build webauthn-hello-broker guest wasm");
    }
}

fn run() -> Result<()> {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../../wit/pathfinder/pathfinder.wit");
    println!("cargo::rerun-if-changed=../../wit/webauthn-broker.wit");
    println!(
        "cargo::rerun-if-changed=../webmachine-runtime/examples/webauthn-hello-broker/Cargo.toml"
    );
    println!(
        "cargo::rerun-if-changed=../webmachine-runtime/examples/webauthn-hello-broker/src/main.rs"
    );

    let cargo = env::var_os("CARGO")
        .ok_or_else(|| anyhow!("CARGO env var not set — build.rs must run under cargo"))?;

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").context("CARGO_MANIFEST_DIR unset")?);
    let workspace_root = manifest_dir
        .ancestors()
        .nth(2)
        .ok_or_else(|| anyhow!("workspace root walk failed"))?
        .to_path_buf();
    let target_dir = workspace_root.join("target");

    let status = Command::new(&cargo)
        .arg("build")
        .arg("--release")
        .arg("--target")
        .arg("wasm32-wasip2")
        .arg("-p")
        .arg("webauthn-hello-broker")
        .arg("--target-dir")
        .arg(&target_dir)
        .arg("--manifest-path")
        .arg(workspace_root.join("Cargo.toml"))
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_TARGET")
        .status()
        .context("spawn `cargo build --target wasm32-wasip2 -p webauthn-hello-broker`")?;

    if !status.success() {
        bail!(
            "inner cargo build failed (exit {}).\n\
             \n\
             Most likely cause: the `wasm32-wasip2` rustup target isn't\n\
             installed for this toolchain.  Run:\n\
             \n\
             \trustup target add wasm32-wasip2\n",
            status.code().unwrap_or(-1)
        );
    }

    let wasm_path = target_dir
        .join("wasm32-wasip2")
        .join("release")
        .join("webauthn-hello-broker.wasm");
    if !wasm_path.exists() {
        bail!(
            "inner cargo build reported success but {} does not exist",
            wasm_path.display()
        );
    }

    println!(
        "cargo::rustc-env=WEBAUTHN_HELLO_BROKER_WASM={}",
        wasm_path.display()
    );

    Ok(())
}
