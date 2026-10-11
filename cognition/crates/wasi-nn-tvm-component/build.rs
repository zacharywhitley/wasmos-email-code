// Milestone 16 — `wasi-nn-tvm-component` build.rs.
//
// This crate is pure adapter logic — it does not link any C runtime,
// accelerator library, or model kernels. Its wasm output is variant-
// agnostic at the code level: the underlying `tvm-runtime-component`
// variant (base CPU / hybrid CPU-encoder+GPU-decoder / full WebGPU) is
// selected at `wac plug` composition time downstream, not at this
// crate's build time.
//
// The `WASI_NN_TVM_VARIANT` env var exists so build-scripts can label
// which composed shape they intend the artifact for (hybrid vs. full);
// it emits a `cfg(wasi_nn_variant_hybrid)` or `cfg(wasi_nn_variant_full)`
// gate for any variant-specific code that lands post-M16 (currently
// nothing branches on these; the tag is a hook for M16 follow-ups).
//
// Kept in the same shape as `crates/tvm-runtime-component/build.rs`'s
// `TVM_ENABLE_WEBGPU` / `TVM_ENABLE_WEBGPU_FULL` variant-cfg discipline
// (see M15.5 / M15.6). Recording the variant at build time also lets
// the wasm-side manifest embed a per-variant enhancement tag once M16
// grows the `cap:webgpu-hybrid` / `cap:webgpu-full` distinction.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=WASI_NN_TVM_VARIANT");

    // Declare the cfg gates so rustc's unexpected-cfg lint stays clean
    // even when neither variant is set (the CPU-only default).
    println!("cargo:rustc-check-cfg=cfg(wasi_nn_variant_hybrid)");
    println!("cargo:rustc-check-cfg=cfg(wasi_nn_variant_full)");

    match std::env::var("WASI_NN_TVM_VARIANT").as_deref() {
        Ok("hybrid") => println!("cargo:rustc-cfg=wasi_nn_variant_hybrid"),
        Ok("full") => println!("cargo:rustc-cfg=wasi_nn_variant_full"),
        Ok("") | Err(_) => {
            // No variant tag — the CPU-only default. Legal; the built
            // wasm is byte-identical to what a `hybrid` or `full` build
            // emits at this crate level. The distinction is downstream.
        }
        Ok(other) => {
            panic!(
                "WASI_NN_TVM_VARIANT={other} unrecognized; expected \
                 'hybrid', 'full', or unset (CPU-only default). See \
                 crates/wasi-nn-tvm-component/scripts/ for the build \
                 recipes this env var gates."
            );
        }
    }
}
