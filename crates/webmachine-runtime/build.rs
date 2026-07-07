//! Rebuild the toy wasip2 guest before this crate's tests compile
//! and export its `.wasm` path as `WEBAUTHN_HELLO_BROKER_WASM` so
//! `tests/hello_broker.rs` can `include_bytes!(env!("..."))` it in.
//!
//! # Why not commit the .wasm?
//!
//! Committed pre-built .wasm goes stale silently.  For a *pathfinder*
//! whose only value is running, silent staleness is unacceptable —
//! we'd stop noticing the day the WIT boundary drifts.  The build.rs
//! runs on every `cargo test -p webmachine-runtime`, so a broken WIT
//! contract surfaces as an outer-crate compilation failure with the
//! exact `cargo build` error attached.
//!
//! # The "inner cargo lock" concern
//!
//! Nested `cargo build` invocations can deadlock on the workspace
//! target-dir lock.  wasmtime's own testsuite handles this by
//! * inheriting `CARGO_TARGET_DIR` (so both invocations share the
//!   same target dir and cargo's own file lock coordinates them)
//! * running with `--offline` iff the outer invocation has an
//!   `-Znet` no-offline hint (we don't check — offline is orthogonal
//!   here, we just don't add `--offline`).
//!
//! We follow the same pattern: same target dir, no separate
//! Cargo.lock, and — crucially — an unset `RUSTFLAGS` before shelling
//! out (a lingering `RUSTFLAGS` from the outer wasm build would leak
//! into the host-target guest crate builds too, but here we're
//! building for wasm32-wasip2 either way, so it's harmless).

use std::env;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};

fn main() {
    if let Err(e) = run() {
        // A build-script panic surfaces as an ugly cargo error with
        // no line-numbered context.  Print the anyhow chain first
        // then panic with a short message so the actual root cause
        // is in the cargo output.
        eprintln!("build.rs failed:\n{:?}", e);
        panic!("failed to build webauthn-hello-broker guest wasm");
    }
}

fn run() -> Result<()> {
    // If ANY of these change, rerun build.rs.  We don't watch the wit
    // dir's parent since wit-bindgen already re-emits the guest's
    // bindings.rs when its own `path:` input changes.
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=../../wit/pathfinder/pathfinder.wit");
    println!("cargo::rerun-if-changed=../../wit/webauthn-broker.wit");
    println!("cargo::rerun-if-changed=../../wit/duck-loader-pathfinder/duck-loader-pathfinder.wit");
    println!("cargo::rerun-if-changed=../../wit/duck-extension-loader.wit");
    println!("cargo::rerun-if-changed=../examples/webauthn-hello-broker/Cargo.toml");
    println!("cargo::rerun-if-changed=../examples/webauthn-hello-broker/src/main.rs");
    println!("cargo::rerun-if-changed=../examples/duck-loader-hello/Cargo.toml");
    println!("cargo::rerun-if-changed=../examples/duck-loader-hello/src/main.rs");

    // Path to the outer cargo binary (this build.rs is running under
    // cargo, so CARGO is always set).
    let cargo = env::var_os("CARGO")
        .ok_or_else(|| anyhow!("CARGO env var not set — build.rs must run under cargo"))?;

    // Locate the workspace root (walk 2 ancestors up from this
    // crate's manifest dir: crates/webmachine-runtime → crates →
    // workspace root).
    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").context("CARGO_MANIFEST_DIR unset")?);
    let workspace_root = manifest_dir
        .ancestors()
        .nth(2)
        .ok_or_else(|| anyhow!("workspace root walk failed"))?
        .to_path_buf();

    // Historical shape shared the workspace target dir with the outer
    // cargo invocation ("cargo's own file lock coordinates them").
    // That works when the outer profile differs from the inner
    // `--release` — but under `cargo bench --no-run` (bench inherits
    // release) or `cargo test --release --benches` the outer holds
    // exclusive on `target/release/.cargo-build-lock` and the inner
    // needs the same lock → deadlock ("Blocking waiting for file lock
    // on build directory").
    //
    // Fix: use a sibling target dir dedicated to the guest build.
    // The build-guest/ subdir has its own `.cargo-build-lock`, so it
    // doesn't compete with the outer cargo profile.  Concurrent
    // worktrees each have their own workspace_root so no cross-tree
    // contention either.  First build is slow (fresh wit-bindgen), all
    // subsequent are cached by the timestamps under
    // `<workspace>/target/build-guest/`.
    let target_dir = workspace_root.join("target").join("build-guest");

    // Both toy guests are built by a single `cargo build -p ... -p ...`
    // — a single cargo invocation resolves the workspace deps once
    // and shares crate compilations across the two guests.  Doubling
    // up as a per-guest loop would work but re-locks and re-resolves
    // for no gain.
    let status = Command::new(&cargo)
        .arg("build")
        .arg("--release")
        .arg("--target")
        .arg("wasm32-wasip2")
        .arg("-p")
        .arg("webauthn-hello-broker")
        .arg("-p")
        .arg("duck-loader-hello")
        .arg("--target-dir")
        .arg(&target_dir)
        // Manifest-path pin so the inner invocation doesn't
        // rediscover a *different* workspace if this crate ever moves.
        .arg("--manifest-path")
        .arg(workspace_root.join("Cargo.toml"))
        // A lingering CARGO_ENCODED_RUSTFLAGS from the outer wasm
        // build would apply to the guest too; that's fine (same
        // target triple) but we scrub other cargo-hostile leaks:
        //   * RUSTC_WRAPPER — sccache/rusty-hermit wrappers can
        //     misbehave under nested invocations.
        //   * CARGO_BUILD_TARGET — could redirect the guest to a
        //     non-wasip2 default.
        //   * CARGO_MAKEFLAGS — inherited from the outer jobserver;
        //     re-inheriting is fine, we're just noting it.
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_TARGET")
        .status()
        .context(
            "spawn `cargo build --target wasm32-wasip2 -p webauthn-hello-broker \
             -p duck-loader-hello`",
        )?;

    if !status.success() {
        // Common failure: `rustup target add wasm32-wasip2` missing.
        // Print the same targeted diagnostic the workspace surfaces
        // for `v86-component`.
        bail!(
            "inner cargo build failed (exit {}).\n\
             \n\
             Most likely cause: the `wasm32-wasip2` rustup target isn't\n\
             installed for this toolchain.  Run:\n\
             \n\
             \trustup target add wasm32-wasip2\n\
             \n\
             (the toolchain is already pinned to nightly via\n\
             rust-toolchain.toml, so no `+nightly` needed).",
            status.code().unwrap_or(-1)
        );
    }

    // `[[bin]]` targets keep the dashed name; only libs get the
    // `-` -> `_` munge.
    let webauthn_wasm = target_dir
        .join("wasm32-wasip2")
        .join("release")
        .join("webauthn-hello-broker.wasm");
    if !webauthn_wasm.exists() {
        bail!(
            "inner cargo build reported success but {} does not exist",
            webauthn_wasm.display()
        );
    }
    let duck_loader_wasm = target_dir
        .join("wasm32-wasip2")
        .join("release")
        .join("duck-loader-hello.wasm");
    if !duck_loader_wasm.exists() {
        bail!(
            "inner cargo build reported success but {} does not exist",
            duck_loader_wasm.display()
        );
    }

    // Export the absolute paths so `include_bytes!(env!(...))`
    // picks them up at test-compile time.  `cargo::rustc-env` is
    // scoped to the crate whose build.rs emits it — the test binary
    // sees this, downstream crates don't.
    println!(
        "cargo::rustc-env=WEBAUTHN_HELLO_BROKER_WASM={}",
        webauthn_wasm.display()
    );
    println!(
        "cargo::rustc-env=DUCK_LOADER_HELLO_WASM={}",
        duck_loader_wasm.display()
    );

    Ok(())
}
