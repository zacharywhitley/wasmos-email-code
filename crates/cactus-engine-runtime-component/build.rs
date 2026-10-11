// Build-script for cactus-engine-runtime-component.  See the sibling
// crates/needle-runtime-component/build.rs for the pattern.

use std::env;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CACTUS_WASM_BUILD_DIR");
    println!("cargo:rerun-if-env-changed=WASI_SDK_PREFIX");

    let target = env::var("TARGET").unwrap_or_default();
    if !target.starts_with("wasm32") {
        return;
    }

    if !cfg!(feature = "cactus") {
        println!("cargo:warning=cactus-engine-runtime-component: built in stub mode (set --features cactus + CACTUS_WASM_BUILD_DIR for real linkage)");
        return;
    }

    let build_dir = match env::var("CACTUS_WASM_BUILD_DIR") {
        Ok(v) => v,
        Err(_) => {
            println!("cargo:warning=CACTUS_WASM_BUILD_DIR not set — falling back to stub even though --features cactus was requested");
            return;
        }
    };
    let kernels_archive = format!("{build_dir}/libcactus_wasm.a");
    if !std::path::Path::new(&kernels_archive).exists() {
        println!("cargo:warning=cactus-engine-runtime-component: expected libcactus_wasm.a at {kernels_archive}; falling back to stub");
        return;
    }
    println!("cargo:rustc-link-search=native={build_dir}");
    println!("cargo:rustc-link-lib=static=cactus_wasm");

    // Engine + graph archives are built by cactus-engine/build-wasip2/
    // (CMake wasm branch).  CACTUS_WASM_ENGINE_DIR points at that
    // build dir; if present, link engine + graph into the component.
    // Without them, the Rust satisfier's extern calls to
    // `cactus_init`, `cactus_complete`, etc. are unresolved and the
    // satisfier won't link — a hard error, as it should be in
    // real-engine mode.
    if let Ok(engine_dir) = env::var("CACTUS_WASM_ENGINE_DIR") {
        let engine_archive = format!("{engine_dir}/libcactus_engine_wasm.a");
        let graph_archive  = format!("{engine_dir}/cactus-graph/libcactus_graph.a");
        if std::path::Path::new(&engine_archive).exists()
           && std::path::Path::new(&graph_archive).exists() {
            println!("cargo:rustc-link-search=native={engine_dir}");
            println!("cargo:rustc-link-search=native={engine_dir}/cactus-graph");
            println!("cargo:rustc-link-lib=static=cactus_engine_wasm");
            println!("cargo:rustc-link-lib=static=cactus_graph");
        } else {
            println!("cargo:warning=CACTUS_WASM_ENGINE_DIR set but libcactus_engine_wasm.a / cactus-graph/libcactus_graph.a missing — kernels only");
        }
    }

    if let Ok(sdk) = env::var("WASI_SDK_PREFIX") {
        let noeh = format!("{sdk}/share/wasi-sysroot/lib/wasm32-wasip2/noeh");
        println!("cargo:rustc-link-search=native={noeh}");
        println!("cargo:rustc-link-lib=static=c++");
        println!("cargo:rustc-link-lib=static=c++abi");
    }
}
