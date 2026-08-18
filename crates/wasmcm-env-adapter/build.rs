// Compile env-adapter.wat -> env-adapter.wasm at cargo build time,
// so the adapter is available via $OUT_DIR/env-adapter.wasm for
// downstream Rust callers that want to embed it (e.g. via
// `include_bytes!(concat!(env!("OUT_DIR"), "/env-adapter.wasm"))`).
//
// The canonical build path is `just build-env-adapter`, which
// bypasses this build.rs entirely — it reads env-adapter.wat and
// emits dist/env-adapter.wasm directly with wasm-tools. This
// build.rs exists so `cargo check --workspace` doesn't lie about
// the adapter: if wasm-tools is missing or the WAT stops parsing,
// cargo build fails loudly.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let wat = manifest_dir.join("env-adapter.wat");
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let out = out_dir.join("env-adapter.wasm");

    println!("cargo:rerun-if-changed={}", wat.display());
    println!("cargo:rerun-if-changed=build.rs");

    let status = Command::new("wasm-tools")
        .arg("parse")
        .arg(&wat)
        .arg("-o")
        .arg(&out)
        .status();

    match status {
        Ok(s) if s.success() => {}
        Ok(s) => panic!(
            "wasm-tools parse failed on {} (exit {s}). Install wasm-tools per docs/toolchain.md.",
            wat.display()
        ),
        Err(e) => panic!(
            "failed to spawn wasm-tools ({e}). Install wasm-tools per docs/toolchain.md."
        ),
    }
}
