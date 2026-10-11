// Milestone 13.5 — `tvm-runtime-component` build.rs.
//
// Drives the vendored `tegmentum/tvm-rt-wasm` (branch `port/tvm-0.25`) CMake
// build against wasi-sdk, producing two static archives that the wasm-side
// FFI in `src/lib.rs` links against:
//
//   * `libtvm-rt-core.a`             — runtime primitives, module loader,
//                                       device API, tvm-ffi bridge.
//   * `libtvm-rt-backend-relax-vm.a` — Relax VM interpreter + builtins.
//
// The port validates bit-tolerance-correct on both VITS encoder and decoder
// against native TVM oracles at 8e00819 (M13.4 completion). We consume it
// wholesale; no CMake option customisation beyond `USE_WASI_SDK`.
//
// Design notes:
//
//   * Only runs on wasm32-* targets. Native `cargo test` builds compile
//     the crate as an empty rlib (mirrors `src/lib.rs`'s
//     `cfg(target_family = "wasm")` gate).
//
//   * wasi-sdk path resolution mirrors the phonemizer pattern:
//     `WASI_SDK_DIR` env var, falling back to `~/.local/wasi-sdk`. The
//     fork's CMakeLists.txt accepts `USE_WASI_SDK=<path>` and sets
//     `CMAKE_TOOLCHAIN_FILE` to `share/cmake/wasi-sdk-p1.cmake` so the
//     `wasm32-wasip1` target is picked (not the legacy `wasm32-wasi`).
//
//   * We invoke `cmake` directly via `std::process::Command` rather
//     than the `cmake` crate. The crate re-injects
//     `-DCMAKE_C_COMPILER=/usr/bin/clang` on each `build()` call which
//     silently overrides the toolchain file's `wasi-sdk/bin/clang`
//     selection on the second configure — that only shows up when
//     building multiple targets in the same run, which we do (see
//     next bullet). Direct invocation makes the invocation shape
//     explicit and one-shot.
//
//   * We build both library targets in one `cmake --build` call
//     (`--target tvm-rt-core --target tvm-rt-backend-relax-vm`). The
//     fork's CMakeLists also declares custom toy/encoder/decoder
//     correctness-gate executables gated on `test/*.c` existence;
//     they need `test/*_out/*.tar` fixtures the submodule doesn't
//     ship. `--target all` (the default) would fail; naming the two
//     library targets sidesteps that.
//
//   * The output archives land in `<build-dir>/`. We emit
//     `cargo:rustc-link-search=native=<build-dir>` + two static-link
//     lines. Order matters: relax-vm depends on core, so relax-vm
//     comes first per left-to-right static-link resolution.
//
//   * Broad `rerun-if-changed=vendor/tvm-rt-wasm` covers any submodule
//     bump on `port/tvm-0.25`. Cargo also gets an explicit
//     `rerun-if-changed=build.rs`.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=vendor/tvm-rt-wasm");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=WASI_SDK_DIR");
    println!("cargo:rerun-if-env-changed=TVM_MODEL_KERNELS_LIB");
    println!("cargo:rerun-if-env-changed=TVM_MODEL_VARIANT");
    println!("cargo:rerun-if-env-changed=TVM_ENABLE_WEBGPU");
    println!("cargo:rerun-if-env-changed=TVM_ENABLE_WEBGPU_FULL");
    // Custom cfg gates for the variant-build paths; declare them so
    // rustc's unexpected-cfg lint stays clean.
    println!("cargo:rustc-check-cfg=cfg(model_kernels_linked)");
    println!("cargo:rustc-check-cfg=cfg(webgpu_hybrid)");
    println!("cargo:rustc-check-cfg=cfg(webgpu_full)");
    println!("cargo:rustc-check-cfg=cfg(mobilenet_variant)");

    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.starts_with("wasm32") {
        // Native builds skip the C build; the wasm-gated lib.rs
        // compiles to an empty rlib and the archives aren't referenced.
        return;
    }

    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR unset");
    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR unset");
    let vendor_dir = PathBuf::from(&manifest_dir).join("vendor").join("tvm-rt-wasm");
    assert!(
        vendor_dir.join("CMakeLists.txt").is_file(),
        "vendor/tvm-rt-wasm/CMakeLists.txt missing — run \
         `git submodule update --init --recursive`",
    );

    let wasi_sdk = std::env::var("WASI_SDK_DIR").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{home}/.local/wasi-sdk")
    });
    assert!(
        PathBuf::from(&wasi_sdk).join("share/cmake/wasi-sdk-p1.cmake").is_file(),
        "wasi-sdk-p1.cmake not found under {wasi_sdk} — install \
         wasi-sdk 33+ or set WASI_SDK_DIR",
    );

    let build_dir = PathBuf::from(&out_dir).join("cmake-build");
    std::fs::create_dir_all(&build_dir).expect("create cmake build dir");

    // M14 sub-task 14.8 — WebGPU accelerator opt-in. When
    // `TVM_ENABLE_WEBGPU=1` is set, pass `USE_WEBGPU=ON` to CMake so
    // the vendored fork builds `tvm-rt-accelerator-webgpu.a`
    // alongside core + relax-vm. The Rust-side link-lib directive
    // below only adds the accelerator when the same env var is set,
    // so the CPU-only default stays byte-identical to M13.
    let enable_webgpu = std::env::var("TVM_ENABLE_WEBGPU")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    // M14 follow-on — full-WebGPU opt-in. When `TVM_ENABLE_WEBGPU_FULL=1`
    // is set, src/lib.rs routes BOTH encoder (`enc_`) and decoder
    // (`dec_`) sessions to a `[webgpu, cpu]` device list instead of the
    // hybrid's `enc_→[cpu], dec_→[webgpu, cpu]` split. Implies
    // `TVM_ENABLE_WEBGPU=1` — the accelerator lib link is a strict
    // prerequisite. Kept as a separate env var (rather than a
    // higher-value alias) so the build-script mtime cache treats a
    // hybrid↔full switch as a distinct configuration and reruns.
    let enable_webgpu_full = std::env::var("TVM_ENABLE_WEBGPU_FULL")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("on") || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    assert!(
        !enable_webgpu_full || enable_webgpu,
        "TVM_ENABLE_WEBGPU_FULL=1 requires TVM_ENABLE_WEBGPU=1 — the \
         accelerator lib link is a prerequisite for the full variant. \
         Use scripts/build-vits-variant-webgpu-full.sh, which sets both.",
    );

    // Configure
    let mut configure = Command::new("cmake");
    configure
        .current_dir(&build_dir)
        .arg(&vendor_dir)
        .arg(format!("-DUSE_WASI_SDK={wasi_sdk}"))
        .arg("-DCMAKE_BUILD_TYPE=Release");
    if enable_webgpu {
        configure.arg("-DUSE_WEBGPU=ON");
    }
    let status = configure
        .status()
        .expect("failed to spawn cmake configure — is cmake installed?");
    assert!(status.success(), "cmake configure failed: {status}");

    // Build only the library targets — see build.rs top comment for
    // why `--target all` is not used. When WebGPU is enabled, also
    // build the accelerator lib in the same one-shot invocation so
    // both configure+build stay hermetic.
    let mut build = Command::new("cmake");
    build
        .current_dir(&build_dir)
        .arg("--build")
        .arg(".")
        .arg("--target")
        .arg("tvm-rt-core")
        .arg("--target")
        .arg("tvm-rt-backend-relax-vm");
    if enable_webgpu {
        build.arg("--target").arg("tvm-rt-accelerator-webgpu");
    }
    build.arg("--config").arg("Release");
    let status = build
        .status()
        .expect("failed to spawn cmake --build");
    assert!(status.success(), "cmake --build failed: {status}");

    println!("cargo:rustc-link-search=native={}", build_dir.display());
    // Link order: backend depends on core, so backend first per
    // left-to-right static-link resolution.
    //
    // `--whole-archive` on the backend lib forces every TU in — module.c
    // in libtvm-rt-core.a declares a weak `RelaxExecutableModuleCreate`
    // that always errors; the strong definition lives in
    // libtvm-rt-backend-relax-vm.a but no other TU references it by name.
    // Without whole-archive, the weak version wins and the runtime
    // `exit(-1)`s at first module create. Mirrors the fork's own
    // encoder_test/decoder_test link setup.
    println!("cargo:rustc-link-lib=static:+whole-archive=tvm-rt-backend-relax-vm");
    println!("cargo:rustc-link-lib=static=tvm-rt-core");

    // M14 sub-task 14.8 — WebGPU accelerator link.
    //
    // `--whole-archive` here because core's `device/device_api.c`
    // declares `TVM_RT_WASM_WebGPUDeviceAPICreate` (and
    // `WebGPUModuleCreate`) as weak stubs — the strong definitions
    // live in the accelerator lib. wasm-ld only pulls TUs from an
    // archive to satisfy STRONG references it hasn't seen; a weak
    // reference resolves to the local stub without triggering an
    // archive pull. Without whole-archive the accelerator's TUs
    // stay out and the WebGPU dispatch always errors -1 at runtime.
    //
    // Same discipline as `tvm-rt-backend-relax-vm` above, and same
    // pattern the fork's own `decoder_webgpu_test` executable uses
    // (see vendor/tvm-rt-wasm/CMakeLists.txt).
    //
    // Also sets the `webgpu_hybrid` cfg gate so src/lib.rs's device-
    // per-prefix dispatch picks WebGPU for the decoder session.
    if enable_webgpu {
        println!("cargo:rustc-link-lib=static:+whole-archive=tvm-rt-accelerator-webgpu");
        println!("cargo:rustc-cfg=webgpu_hybrid");
    }
    // M14 follow-on — full-WebGPU device selection. Extends the hybrid
    // build by also routing the encoder session through the WebGPU
    // accelerator (via the same `[webgpu, cpu]` device list already
    // used for the decoder). The 14.6f/1623a29 pair — patched encoder
    // ONNX plus runtime shadow-buffer cumsum fix — unblocks encoder-
    // on-WebGPU end-to-end. See src/lib.rs's `cfg(webgpu_full)` branch
    // for the per-prefix dispatch.
    if enable_webgpu_full {
        println!("cargo:rustc-cfg=webgpu_full");
    }

    // ── Model-variant build path (13.6 Phase C) ──────────────────────
    // When `TVM_MODEL_KERNELS_LIB` is set, whole-archive-link the
    // caller-supplied model kernels archive and turn on the
    // `model_kernels_linked` cfg so lib.rs's initialization path fires
    // before the first VM create. See
    // `scripts/build-vits-variant.sh` for how the archive is produced.
    if let Ok(model_lib) = std::env::var("TVM_MODEL_KERNELS_LIB") {
        let path = PathBuf::from(&model_lib);
        assert!(
            path.is_file(),
            "TVM_MODEL_KERNELS_LIB={model_lib} does not point at a file",
        );
        let dir = path.parent().expect("model lib path has no parent").to_path_buf();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .expect("model lib file stem")
            .to_string();
        // Strip conventional `lib` prefix so rustc's `-l` sees the
        // link-name the archive was created under.
        let link_name = stem.strip_prefix("lib").unwrap_or(&stem);

        println!("cargo:rustc-link-search=native={}", dir.display());
        // Whole-archive so the C++ constructors in devc.o (which
        // register __tvm_ffi__library_bin) and every TIR kernel symbol
        // in lib0.o are retained by the linker even though no Rust
        // reference names them individually.
        println!(
            "cargo:rustc-link-lib=static:+whole-archive={}",
            link_name,
        );
        println!("cargo:rustc-cfg=model_kernels_linked");

        // ── Model-variant selection ──────────────────────────────────
        // `TVM_MODEL_VARIANT` picks the per-load system-lib prefix
        // table `next_prefix_for_load` in src/lib.rs uses. Values:
        //   * "vits"     (default) — two-graph (`enc_`, `dec_`)
        //   * "mobilenet"           — one-graph (`mob_`)
        // The variant affects only the prefix table + load-count cap;
        // the archive at `TVM_MODEL_KERNELS_LIB` must have been
        // compiled with the matching system_lib_prefix (see
        // `scripts/tvm-compile-mobilenet-wasm.py` for the mobilenet
        // recipe, `scripts/build-vits-variant.sh` for the VITS one).
        let variant = std::env::var("TVM_MODEL_VARIANT").unwrap_or_else(|_| "vits".to_string());
        match variant.as_str() {
            "vits" => {} // Default — enc_/dec_ table. No cfg.
            "mobilenet" => {
                println!("cargo:rustc-cfg=mobilenet_variant");
            }
            other => panic!(
                "TVM_MODEL_VARIANT='{other}' unsupported; expected one of: vits, mobilenet",
            ),
        }
    }
}
