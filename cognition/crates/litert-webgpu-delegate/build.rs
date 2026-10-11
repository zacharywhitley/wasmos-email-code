// build.rs — compile the Path E delegate's C++ implementation
// as a downstream plugin, without modifying LiteRT's tree.
//
// Ownership boundary. LiteRT publishes a stable `TfLiteDelegate`
// C ABI (`tflite/c/common.h`) plus a public registrar
// (`TfLiteInterpreterOptionsAddDelegate`). A delegate written
// against that ABI works with LiteRT without touching LiteRT's
// build system — the delegate is a downstream plugin.
//
// Contract:
//   * `LITERT_ROOT` — required. Path to the LiteRT source
//     checkout that publishes `tflite/c/common.h`.
//   * `LITERT_WEBGPU_DELEGATE_ENABLE` — optional, set to `0` to
//     force stub mode even when LITERT_ROOT is set (docs builds,
//     `cargo doc`).
//
// Product: a `libwebgpu_delegate.a` static archive that the
// runtime-native crate picks up via
// `LITERT_WEBGPU_DELEGATE_LIB_DIR`.  The output path is printed
// to stderr so the caller can copy or symlink it into whatever
// directory they point that env var at.
//
// If LITERT_ROOT is unset we do NOT fail — the crate stays a
// pure-Rust codegen library and `cargo check --workspace` keeps
// working on machines without a LiteRT checkout.  The
// runtime-native side's `litert_webgpu_linked` cfg stays off in
// that case and `Delegate::Webgpu` cleanly reports Unsupported.

use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=LITERT_ROOT");
    println!("cargo:rerun-if-env-changed=LITERT_WEBGPU_DELEGATE_ENABLE");
    println!("cargo:rerun-if-changed=csrc/webgpu_delegate.cc");
    println!("cargo:rerun-if-changed=csrc/webgpu_delegate.h");

    let enable_disabled =
        env::var("LITERT_WEBGPU_DELEGATE_ENABLE").ok().as_deref() == Some("0");
    if enable_disabled {
        eprintln!(
            "cargo:warning=litert-webgpu-delegate: LITERT_WEBGPU_DELEGATE_ENABLE=0 — \
             skipping C++ build (stub mode)."
        );
        return;
    }

    let Some(litert_root) = env::var_os("LITERT_ROOT").map(PathBuf::from) else {
        // Stub mode. Runtime-native's `Delegate::Webgpu` arm
        // returns Unsupported when this archive is not on the
        // link line.  Emit a helpful heads-up but do not fail
        // — pure Rust checks + tests still build cleanly.
        eprintln!(
            "cargo:warning=litert-webgpu-delegate: LITERT_ROOT not set — skipping C++ build. \
             Set LITERT_ROOT=$HOME/git/LiteRT to compile the downstream plugin archive."
        );
        return;
    };

    let common_h = litert_root.join("tflite").join("c").join("common.h");
    if !common_h.exists() {
        // LITERT_ROOT set but the expected header is not where
        // we'd look for it — surface the exact path so the
        // caller can course-correct.
        eprintln!(
            "cargo:warning=litert-webgpu-delegate: expected {} — not found. \
             Check LITERT_ROOT points at a LiteRT checkout.",
            common_h.display()
        );
        return;
    }

    // Compile the C++ shim against LiteRT's headers.  The
    // resulting archive ships `TfLiteGpuWebGpuDelegateCreate` +
    // `TfLiteGpuWebGpuDelegateDelete`; runtime-native picks them
    // up via `LITERT_WEBGPU_DELEGATE_LIB_DIR`.
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .file("csrc/webgpu_delegate.cc")
        .include(&litert_root)
        .include("csrc")
        // C++17 matches LiteRT's own build discipline.
        .flag_if_supported("-std=c++17")
        .warnings(false);

    build.compile("litert_webgpu_delegate");
    // `cc` emits `libwebgpu_delegate.a` into OUT_DIR and adds the
    // corresponding `rustc-link-search`.  Downstream (runtime-
    // native) links the archive via
    // `LITERT_WEBGPU_DELEGATE_LIB_DIR` + `-l static=litert_webgpu_delegate`
    // — a separate build step; the archive is not consumed by
    // this crate's own Rust (which is codegen only).
    let out_dir = env::var_os("OUT_DIR").map(PathBuf::from).unwrap_or_default();
    eprintln!(
        "cargo:warning=litert-webgpu-delegate: emitted liblitert_webgpu_delegate.a in {} \
         — point LITERT_WEBGPU_DELEGATE_LIB_DIR at this directory (or copy the archive) \
         when building litert-runtime-native for the WebGPU delegate arm.",
        out_dir.display()
    );
}
