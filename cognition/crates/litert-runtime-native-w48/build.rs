// build.rs — Phase 2 native bindgen wrapper for the LiteRT / TensorFlow
// Lite C API surface.
//
// ── Surface picked ───────────────────────────────────────────────────
//
// The Phase 1 FINDINGS doc left the choice open between the newer
// `litert/c/` API and the historically-supported `tflite/c/` API. Both
// ship inside the LiteRT repository (`~/git/LiteRT/`); LiteRT is
// currently the umbrella rebrand of TensorFlow Lite. Phase 2 picks
// the **classical TFLite C API** (`tflite/c/c_api.h`) for the
// following reasons — full write-up in `docs/PHASE_2_FINDINGS.md`:
//
//   * Stable ABI boundary since 2018; the LiteRT `litert/c/` API
//     (`LiteRtCompiledModel`, `LiteRtEnvironment`) is newer, less
//     documented, and requires the full LiteRT C++ dependency graph
//     (KleidiAI, ML Drift, XNNPACK, FlatBuffers, ...).
//   * `.tflite` bytes are the same format either surface consumes —
//     picking the smaller surface does not restrict which programs we
//     can execute.
//   * The classical API has a well-tested build recipe
//     (`cmake -S tflite`) that produces a single `libtensorflowlite_c`
//     shared library; the LiteRT API needs a full-tree build.
//
// The `delegate::ml-drift` and `delegate::gpu-auto` arms are left
// returning `unsupported-operation` in this phase — GPU wiring is
// Phase 5. CPU + XNNPACK are the two Phase 2 delegates.
//
// ── Build integration approach ───────────────────────────────────────
//
// Env-var-driven, matching the ExecuTorch peer's `executorch-sys`
// pattern (which reads `EXECUTORCH_RS_EXECUTORCH_LIB_DIR`). The user
// builds `libtensorflowlite_c.{so,dylib}` (and optionally the
// XNNPACK delegate) once — via `scripts/build-tflite-c.sh` in this
// repo — then points these env vars at the resulting install:
//
//   LITERT_LIB_DIR      required for linking. Directory containing
//                       `libtensorflowlite_c.{so,dylib,a}`.
//   LITERT_INCLUDE_DIR  optional. Directory containing the
//                       `tflite/c/c_api.h` header set. Defaults to
//                       `$HOME/git/LiteRT` — that layout matches
//                       both a fresh clone and the Phase-1 scaffold
//                       expectation.
//   LITERT_LINK         optional. Set to `0` to bypass linking (e.g.
//                       for docs / `cargo doc` where we still want
//                       bindings but no library).
//
// If `LITERT_LIB_DIR` is UNSET, the crate compiles as a stub — the
// `runtime::Host` impl returns `runtime-error::internal-error("not
// linked against LiteRT")` for every call. This keeps
// `cargo check --workspace` green on fresh checkouts and
// `cargo build -p litert-runtime-native` green (empty rlib) so
// downstream consumers can still wire the Host trait in.
//
// This matches the Week-1 spike discipline in the ExecuTorch peer:
// bindgen ceremony lives in build.rs, never in src/. Downstream crates
// import from `litert_runtime_native::ffi::*` and never touch the
// bindgen builder.

use std::env;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=LITERT_LIB_DIR");
    println!("cargo:rerun-if-env-changed=LITERT_INCLUDE_DIR");
    println!("cargo:rerun-if-env-changed=LITERT_LINK");

    println!("cargo:rerun-if-env-changed=LITERT_WEBGPU_DELEGATE_LIB_DIR");
    println!("cargo:rustc-check-cfg=cfg(litert_webgpu_linked)");

    // Optional side-plugin: cognition's Path E WebGPU delegate.
    // Built out-of-tree by `crates/litert-webgpu-delegate/build.rs`
    // when LITERT_ROOT is set; that build emits a static archive
    // whose location the caller passes in
    // LITERT_WEBGPU_DELEGATE_LIB_DIR. Absent → the `Delegate::Webgpu`
    // arm short-circuits to `Unsupported`; the CPU + XNNPACK legs
    // are unaffected.
    if let Some(webgpu_lib_dir) = env::var_os("LITERT_WEBGPU_DELEGATE_LIB_DIR") {
        let dir = PathBuf::from(webgpu_lib_dir);
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rustc-link-lib=static=litert_webgpu_delegate");
        println!("cargo:rustc-cfg=litert_webgpu_linked");
    }

    let lib_dir = env::var_os("LITERT_LIB_DIR").map(PathBuf::from);
    let link_disabled = env::var("LITERT_LINK").ok().as_deref() == Some("0");

    let Some(lib_dir) = lib_dir else {
        // Stub mode. Emit an empty bindings.rs so `include!` in lib.rs
        // still resolves (the actual FFI module is behind a
        // `#[cfg(litert_linked)]` gate and stays inert), and skip
        // link directives. `litert_linked` remains unset — the Host
        // impl short-circuits to `internal-error("not linked ...")`.
        write_empty_bindings();
        eprintln!(
            "cargo:warning=litert-runtime-native: LITERT_LIB_DIR not set — building stub. \
             Set LITERT_LIB_DIR=/path/to/tflite-install/lib to enable inference. \
             See docs/PHASE_2_FINDINGS.md §build-integration for the recipe."
        );
        return;
    };

    let include_dir = env::var_os("LITERT_INCLUDE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(default_include_dir);

    // Bindgen against the classical TFLite C API. Header allowlist is
    // deliberately narrow — we do NOT slurp all C++ tree headers.
    let bindings_out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"))
        .join("bindings.rs");

    let clang_args: Vec<String> = vec![
        format!("-I{}", include_dir.display()),
    ];

    let builder = bindgen::Builder::default()
        .header(header_path(&include_dir, "tflite/c/c_api.h"))
        .header(header_path(&include_dir, "tflite/c/c_api_types.h"))
        .header(header_path(&include_dir, "tflite/c/common.h"))
        .header(header_path(&include_dir, "tflite/delegates/xnnpack/xnnpack_delegate.h"))
        .clang_args(&clang_args)
        // Allowlist restricts what bindgen emits so we don't get the
        // entire tflite C++ tree in the generated Rust — this hurts
        // both compile time and API cleanliness.
        .allowlist_function("TfLite.*")
        .allowlist_type("TfLite.*")
        .allowlist_type("kTfLite.*")
        .allowlist_var("TfLite.*")
        .allowlist_var("kTfLite.*")
        .allowlist_var("TFLITE_.*")
        // Standard bindgen posture for FFI: opaque unknown enums,
        // rustified simple enums, size_t as usize.
        .rustified_enum("TfLiteType")
        .rustified_enum("TfLiteStatus")
        .size_t_is_usize(true)
        .derive_default(true)
        // Enable Debug so `{status:?}` / `{ty:?}` formatting in the
        // Rust surface works — the runtime crate's error messages
        // print `TfLiteStatus` / `TfLiteType` values.
        .derive_debug(true)
        .prepend_enum_name(false)
        .generate_comments(false)
        .layout_tests(false);

    let bindings = builder
        .generate()
        .expect("failed to generate bindgen bindings for tflite C API");
    bindings
        .write_to_file(&bindings_out)
        .expect("failed to write generated bindings.rs");

    // Emit link directives unless the caller explicitly opted out.
    if !link_disabled {
        emit_link(&lib_dir);
        println!("cargo:rustc-cfg=litert_linked");
        println!("cargo:rustc-check-cfg=cfg(litert_linked)");
    } else {
        // `--cfg litert_linked` NOT emitted; Host impl stays in stub mode.
        println!("cargo:rustc-check-cfg=cfg(litert_linked)");
    }

    println!("cargo:rerun-if-changed={}", header_path(&include_dir, "tflite/c/c_api.h"));
}

fn default_include_dir() -> PathBuf {
    // Fresh LiteRT clone lives at $HOME/git/LiteRT and the tflite/
    // subtree carries the classical C API headers.
    dirs_home()
        .map(|h| h.join("git").join("LiteRT"))
        .unwrap_or_else(|| PathBuf::from("/usr/local/include"))
}

fn header_path(root: &Path, rel: &str) -> String {
    root.join(rel).to_string_lossy().into_owned()
}

fn dirs_home() -> Option<PathBuf> {
    env::var_os("HOME").map(PathBuf::from)
}

fn write_empty_bindings() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"))
        .join("bindings.rs");
    // A single dummy item so `include!` in lib.rs still parses.
    std::fs::write(&out, "// stub — LITERT_LIB_DIR unset; ffi module gated off\n")
        .expect("failed to write stub bindings.rs");
    // Emit the check-cfg once even in stub mode so `cargo build` on
    // recent Rust doesn't complain about the unused `litert_linked`
    // cfg reference in lib.rs.
    println!("cargo:rustc-check-cfg=cfg(litert_linked)");
}

fn emit_link(lib_dir: &Path) {
    println!("cargo:rustc-link-search=native={}", lib_dir.display());
    // Prefer the shared library — its build recipe is the fastest one
    // (`cmake --target tensorflowlite_c`). Static is fine too but
    // requires pulling in every transitive C++ dependency at the Rust
    // link line, which is fragile. Users who need static can set
    // LITERT_STATIC=1 (future v0.3 lane).
    //
    // On macOS the shared lib is `libtensorflowlite_c.dylib`; on
    // Linux it's `libtensorflowlite_c.so`. rustc's `dylib` link kind
    // picks the correct suffix per platform.
    println!("cargo:rustc-link-lib=dylib=tensorflowlite_c");

    // XNNPACK delegate is part of the same libtensorflowlite_c so
    // (its symbols export from that shared object when TFLite is
    // built with `-DTFLITE_ENABLE_XNNPACK=ON`, which is the default
    // in `scripts/build-tflite-c.sh`). No separate link needed.

    // On macOS, the dylib RPATH needs help finding transitive
    // frameworks (Accelerate, Metal Performance Shaders). The
    // build.rs equivalent to `install_name_tool -add_rpath` is:
    if cfg!(target_os = "macos") {
        println!(
            "cargo:rustc-link-arg=-Wl,-rpath,{}",
            lib_dir.display()
        );
    } else if cfg!(target_os = "linux") {
        println!(
            "cargo:rustc-link-arg=-Wl,-rpath,{}",
            lib_dir.display()
        );
    }
}
