// Milestone 17 — `wasi-nn-ort-component` build.rs.
//
// This crate is pure adapter logic — it does not link any C runtime,
// accelerator library, or model kernels. Its wasm output is variant-
// agnostic at the code level: the underlying ORT-in-wasm variant (if
// producer-side ships multiple — currently just the browser-webgpu
// EP-linked build) is selected at `wac plug` composition time
// downstream, not at this crate's build time.
//
// The `WASI_NN_ORT_VARIANT` env var exists so build-scripts can label
// which composed shape they intend the artifact for (webgpu vs. a
// future cpu-only tag); it emits a `cfg(wasi_nn_variant_webgpu)`
// gate for any variant-specific code that lands post-M17 (currently
// nothing branches on this; the tag is a hook for M17 follow-ups).
//
// Kept in the same shape as `crates/wasi-nn-tvm-component/build.rs`'s
// `WASI_NN_TVM_VARIANT` variant-cfg discipline (see M16.4). Recording
// the variant at build time also lets the wasm-side manifest embed a
// per-variant enhancement tag once M17 grows the `cap:webgpu` /
// `cap:cpu` distinction.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=WASI_NN_ORT_VARIANT");

    // Declare the cfg gates so rustc's unexpected-cfg lint stays clean
    // even when neither variant is set (the default).
    println!("cargo:rustc-check-cfg=cfg(wasi_nn_variant_webgpu)");
    println!("cargo:rustc-check-cfg=cfg(wasi_nn_variant_cpu)");

    match std::env::var("WASI_NN_ORT_VARIANT").as_deref() {
        Ok("webgpu") => println!("cargo:rustc-cfg=wasi_nn_variant_webgpu"),
        Ok("cpu") => println!("cargo:rustc-cfg=wasi_nn_variant_cpu"),
        Ok("") | Err(_) => {
            // No variant tag — legal; the built wasm is byte-identical
            // to what any variant emits at this crate level. The
            // distinction is downstream at compose time.
        }
        Ok(other) => {
            panic!(
                "WASI_NN_ORT_VARIANT={other} unrecognized; expected \
                 'webgpu', 'cpu', or unset. See \
                 crates/wasi-nn-ort-component/scripts/ for the build \
                 recipes this env var gates."
            );
        }
    }
}
