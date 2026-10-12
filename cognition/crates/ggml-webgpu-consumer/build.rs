// Roadmap §2 Phase C — link libllama.a for wasm32-wasip2
// when the caller sets `LLAMA_LIB_DIR` env var.
//
// Contract:
//   * `LLAMA_LIB_DIR` — optional. Path to a directory
//     containing `libllama.a` + `libggml.a` (+ friends) built
//     for `wasm32-wasip2` via the Path D
//     `zacharywhitley/llama.cpp cognition/webgpu-header-only`
//     fork.  See memory [[path_d_upstream_staging_2026_09_16]]
//     for the build state.
//
// When unset, the crate compiles as-is (Phase B stub returns
// EngineError::EngineFailure from load()).  When set, the
// extern block in src/lib.rs gets its symbols satisfied at
// link time.

use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=LLAMA_LIB_DIR");
    // Emit cfg-check for the gate we use in src/lib.rs
    // regardless of whether the env is set — this quiets the
    // "unexpected cfg(llama_linked)" lint on the stub build.
    println!("cargo:rustc-check-cfg=cfg(llama_linked)");

    // The wasm32-wasip2 libraries this script wires in are
    // not valid link targets on the host (macOS / Linux) — the
    // Mach-O / ELF linker refuses the .a files as `archive
    // member '/' not a mach-o file`.  Early-return on non-wasm
    // targets so `cargo test --workspace` on the host passes
    // without needing LLAMA_LIB_DIR or the vendor dir.  The
    // wasm32-wasip2 build still runs this full link path.
    let target = env::var("TARGET").unwrap_or_default();
    if !target.starts_with("wasm32") {
        return;
    }

    // Default LLAMA_LIB_DIR to the committed `vendor/llama-cpp-wasm/`
    // path if the env var isn't set.  CARGO_MANIFEST_DIR is the
    // ggml-webgpu-consumer crate root (crates/ggml-webgpu-consumer/);
    // the workspace root is two levels up.
    let lib_dir = env::var_os("LLAMA_LIB_DIR").or_else(|| {
        let manifest = env::var("CARGO_MANIFEST_DIR").ok()?;
        let candidate = std::path::PathBuf::from(&manifest)
            .parent()?.parent()?
            .join("vendor")
            .join("llama-cpp-wasm");
        if candidate.join("libllama.a").exists() {
            Some(candidate.into_os_string())
        } else {
            None
        }
    });
    let Some(lib_dir) = lib_dir else {
        eprintln!(
            "cargo:warning=ggml-webgpu-consumer: LLAMA_LIB_DIR not set + \
             vendor/llama-cpp-wasm/libllama.a missing — building Phase B \
             stub (no libllama.a link). Rebuild via \
             scripts/build-llama-cpp-wasm.sh or set LLAMA_LIB_DIR."
        );
        return;
    };

    // Link libllama.a + libggml.a + libggml-base.a from the
    // provided directory.  Order matters — llama depends on
    // ggml + ggml-cpu + ggml-base.
    let dir = lib_dir.to_string_lossy();
    println!("cargo:rustc-link-search=native={dir}");
    println!("cargo:rustc-link-lib=static=llama");
    println!("cargo:rustc-link-lib=static=ggml");
    println!("cargo:rustc-link-lib=static=ggml-cpu");
    println!("cargo:rustc-link-lib=static=ggml-base");
    // Note: libggml-webgpu.a is NOT linked directly.  The
    // consumer plugs the WebGPU backend into ggml via the
    // imported `cognition:ggml-webgpu-consumer/backend
    // @0.1.0#register` WIT call at composition time — that
    // links against the shim-carrying Path D component
    // separately (via wasmos-compose).  Building libggml.a
    // WITHOUT `-DGGML_WEBGPU=ON` at cmake time strips the
    // `ggml_backend_webgpu_reg` reference from
    // ggml-backend-reg.cpp so this link resolves without
    // needing wgpu* symbols the shim provides.
    // C++ standard library + exception handling + wasi-
    // emulated system libs.  llama.cpp uses signal.h, mmap,
    // clock, and (indirectly through ggml-backend) dlclose,
    // all wasi-emulated in wasi-sdk 33+.  Full chain mirrors
    // spike-d1-full.sh's link line.
    let wasi_sdk = env::var("WASI_SDK")
        .unwrap_or_else(|_| format!("{}/wasi-sdk",
            env::var("HOME").unwrap_or_default()));
    println!("cargo:rustc-link-search=native={wasi_sdk}/share/wasi-sysroot/lib/wasm32-wasip2/eh");
    println!("cargo:rustc-link-search=native={wasi_sdk}/share/wasi-sysroot/lib/wasm32-wasip2");
    println!("cargo:rustc-link-lib=static=c++");
    println!("cargo:rustc-link-lib=static=c++abi");
    println!("cargo:rustc-link-lib=static=unwind");
    println!("cargo:rustc-link-lib=static=wasi-emulated-signal");
    println!("cargo:rustc-link-lib=static=wasi-emulated-process-clocks");
    println!("cargo:rustc-link-lib=static=wasi-emulated-mman");
    // Emit the cfg guard the src/lib.rs body switches on.
    println!("cargo:rustc-cfg=llama_linked");
}
