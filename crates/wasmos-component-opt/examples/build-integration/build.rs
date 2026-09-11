//! Build script: run `wasmos-component-opt` over an input component
//! and drop the optimized artifact into `OUT_DIR/component.opt.wasm`
//! so `src/main.rs` can embed it via `include_bytes!`.
//!
//! This is the pattern any wasmos consumer wants when producing a
//! deploy artifact from source: the source-to-component step (usually
//! `wit-component` / `cargo-component`) runs first, then this build
//! script runs the optimizer, so the shipped bytes are the final
//! artifact the runtime instantiates.

use std::path::PathBuf;

use wasmos_component_opt::Optimizer;

fn main() -> anyhow::Result<()> {
    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(std::env::var("OUT_DIR")?);

    // Resolve the input. `WASMOS_COMPONENT_INPUT` overrides so CI can
    // point at whatever cargo-component/wit-component produced; the
    // default is the fixture checked in beside this build script.
    let input_path = match std::env::var("WASMOS_COMPONENT_INPUT") {
        Ok(p) => PathBuf::from(p),
        Err(_) => manifest_dir.join("input").join("component.wasm"),
    };

    // Any of these change → re-run.
    println!("cargo:rerun-if-changed={}", input_path.display());
    println!("cargo:rerun-if-env-changed=WASMOS_COMPONENT_INPUT");
    println!("cargo:rerun-if-env-changed=WASMOS_RETAIN_EXPORT");
    println!("cargo:rerun-if-changed=build.rs");

    let bytes = std::fs::read(&input_path)
        .map_err(|e| anyhow::anyhow!("failed to read {}: {e}", input_path.display()))?;
    let before = bytes.len();

    // The wasmos preset would enable wasm-opt at -Oz; keeping that
    // off in this example so the build runs even without Binaryen on
    // PATH. Real deploy pipelines want the preset:
    //
    //     Optimizer::wasmos()
    //         .retain_export("wasi:my-world/run")
    //         .optimize(&bytes)?
    let mut optimizer = Optimizer::new()
        .level(wasmos_component_opt::OptLevel::O2)
        .strip_names(true)
        .strip_producers(true)
        .strip_debug(true);

    // Repeatable env: WASMOS_RETAIN_EXPORT=a,b,c
    if let Ok(list) = std::env::var("WASMOS_RETAIN_EXPORT") {
        for name in list.split(',').filter(|s| !s.is_empty()) {
            optimizer = optimizer.retain_export(name);
        }
    }

    let optimized = optimizer.optimize(&bytes)?;
    let after = optimized.len();

    let output_path = out_dir.join("component.opt.wasm");
    std::fs::write(&output_path, &optimized)?;

    // Cargo surfaces `cargo:warning=…` from build scripts in the
    // build log even at default verbosity — handy for tracking
    // deploy-artifact size deltas.
    let delta = after as i64 - before as i64;
    println!(
        "cargo:warning=wasmos-component-opt: {} → {} bytes ({:+})",
        before, after, delta
    );

    // Expose the output path to the crate as env!("COMPONENT_OPT_WASM").
    println!(
        "cargo:rustc-env=COMPONENT_OPT_WASM={}",
        output_path.display()
    );

    Ok(())
}
