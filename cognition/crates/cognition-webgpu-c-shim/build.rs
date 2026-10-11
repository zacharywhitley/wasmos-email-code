//! Export the shim's `include/` directory to downstream C/C++
//! builds via `cargo:include=…`.
//!
//! When another crate (e.g. `llama-cpp-sys-2`) declares this
//! crate as a build dependency, Cargo surfaces the emitted
//! `cargo:include=<path>` metadata as
//! `DEP_COGNITION_WEBGPU_C_SHIM_INCLUDE` at that crate's own
//! build-script time. The downstream build.rs then hands that
//! directory to its C++ build (CMake `-I <path>`, `cc::Build::include`,
//! etc.) so `#include <webgpu/webgpu.h>` and
//! `#include <webgpu/webgpu_cpp.h>` resolve.

use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR")
        .expect("CARGO_MANIFEST_DIR is set by cargo");
    let include_dir = PathBuf::from(&manifest_dir).join("include");

    // Emit as a metadata line even when there are no `.c` files
    // in this crate — downstream picks it up via
    // `DEP_COGNITION_WEBGPU_C_SHIM_INCLUDE`.
    println!("cargo:include={}", include_dir.display());
    // Rebuild if anyone drops a new header into include/webgpu/.
    println!("cargo:rerun-if-changed=include/webgpu/webgpu.h");
    println!("cargo:rerun-if-changed=include/webgpu/webgpu_cpp.h");
    println!("cargo:rerun-if-changed=build.rs");

    // ── wasm32-wasip2: skip the linker's wit-component encode.
    //
    // On wasm32-wasip2, `wasm-component-ld` (the default rustc
    // linker for that target) tries to encode the produced core
    // module into a full Component by resolving every import
    // module name against a known WIT world. Our imports point
    // at `browser:webgpu/gpu@0.9.0` + `browser:webgpu-ext/*` —
    // packages that aren't in wasi-sdk's sysroot WIT bundle, so
    // the encode step fails with `failed to resolve import
    // 'browser:webgpu/gpu@0.9.0::[method]adapter.get-limits'`.
    //
    // `--skip-wit-component` tells the linker to stop after the
    // core-module link and skip the component-encoding step,
    // producing a plain wasm module whose imports are still
    // labeled by the mangling `#[link(wasm_import_module = ...)]`
    // put on them. That plain module is what the wasi-sdk-linked
    // ggml-webgpu.o + this shim link into: the downstream
    // toolchain (wac plug, wasmos-compose, etc.) does the final
    // component encoding using the shim's `wit/world.wit` +
    // deps to resolve every import at compose time.
    //
    // See [[wasi_sdk_skip_wit_component]] memory for the wasi-
    // sdk side of the same story.
    let target = env::var("TARGET").unwrap_or_default();
    if target == "wasm32-wasip2" {
        println!("cargo:rustc-link-arg=--skip-wit-component");
    }
}
