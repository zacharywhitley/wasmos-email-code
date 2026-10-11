// Phase 4.5 — `litert-runtime-component` build.rs.
//
// Statically links the LiteRT wasi-sdk archives produced by
// `scripts/build-wasi-sdk.sh` (base build, no XNNPACK; Phase 5 lane
// adds the XNNPACK arm as a build-script flag). Only fires when
// building for a wasm32 target — native `cargo check --workspace` is
// a no-op.
//
// Phase 5.2 (2026-08-23): TARGET-driven build-dir selection. When
// TARGET is `wasm32-wasip1-threads`, the default build directory
// switches to `cmake_build_wasi_sdk_threads/` (produced by
// `bash scripts/build-wasi-sdk.sh --threads`) and libpthread is
// added to the link line so Ruy's `ruy_thread_pool` (backed by
// `std::thread` -> `pthread_create`) resolves cleanly. The Rust
// source in src/lib.rs is target-agnostic — the same Guest impl
// compiles for both wasm32-wasip1 and wasm32-wasip1-threads; only
// the archive tree and libpthread linkage differ. See
// docs/PHASE_5_2_FINDINGS.md for the tool-support limitation that
// blocks end-to-end componentization + composition of the threaded
// artifact (wasm-tools 1.254 has no wasi-thread-spawn -> component
// adapter).
//
// ── Archive-order discipline ──────────────────────────────────────────
//
// wasm-ld resolves static libraries left-to-right. TFLite's C API
// (`libtensorflowlite_c.a`) references the C++ TFLite core
// (`libtensorflow-lite.a`); the C++ core references Abseil, FlatBuffers,
// Farmhash, FFT2D, gemmlowp, ruy, cpuinfo, protobuf; Abseil (many
// sub-libs) has intra-Abseil edges. The peer executorch-wasm build
// hasn't shipped a wasm-side runtime component so we can't lift its
// ordering wholesale — but the CMake-generated
// `$LITERT_SRC/cmake_build_wasi_sdk/tensorflow-lite/examples/label_image/CMakeFiles/label_image.dir/link.txt`
// enumerates the correct order for a native embedding, which we
// mirror. wasm-ld / wasm-component-ld do NOT accept
// `--start-group` / `--end-group` (verified 2026-08-23); wasm-ld's
// default lazy-archive resolution handles Abseil's cycles given the
// CMake-derived left-to-right order, so no group wrapper is needed
// (or possible).
//
// ── Environment inputs ────────────────────────────────────────────────
//
//   LITERT_WASI_BUILD_DIR       Required. Directory containing the
//                               wasi-sdk build outputs. Typical:
//                                 $HOME/git/LiteRT/cmake_build_wasi_sdk
//                               Fallback (no env): the default above.
//                               (Renamed from LITERT_WASI_SDK_BUILD_DIR on
//                               the litert-wasm→cognition fold — matches
//                               the ExecuTorch peer's
//                               EXECUTORCH_WASI_BUILD_DIR convention.)
//
//   WASI_SDK_PREFIX             Required. Root of the wasi-sdk install.
//                               Typical: $HOME/wasi-sdk.
//                               Needed for libc++.a (from
//                               share/wasi-sysroot/lib/wasm32-wasip2/noeh/)
//                               and the -lwasi-emulated-* shims.
//
// The build fails loudly if either is missing / points at a
// non-existent tree — Phase 4.5 has no stub mode (unlike
// `litert-runtime-native` which stubs when `LITERT_LIB_DIR` is unset).
// A missing archive is a build-configuration bug the caller must fix
// before this crate can produce a valid wasm satisfier.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=LITERT_WASI_BUILD_DIR");
    println!("cargo:rerun-if-env-changed=WASI_SDK_PREFIX");

    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.starts_with("wasm32") {
        // Native builds skip the C link; the wasm-gated lib.rs
        // compiles to an empty rlib. Same discipline as
        // `crates/tvm-runtime-component/build.rs` in cognition.
        return;
    }

    // Phase 5.2: target-driven build-dir default. wasm32-wasip1-threads
    // reads from the threaded wasi-sdk build tree; everything else uses
    // the base (single-threaded) tree. Both are produced by
    // scripts/build-wasi-sdk.sh (with or without --threads).
    let is_threads_target = target == "wasm32-wasip1-threads";
    let default_build_subdir = if is_threads_target {
        "cmake_build_wasi_sdk_threads"
    } else {
        "cmake_build_wasi_sdk"
    };
    let build_dir = env_or_default(
        "LITERT_WASI_BUILD_DIR",
        &format!("{}/git/LiteRT/{}", home(), default_build_subdir),
    );
    assert!(
        build_dir.exists(),
        "LITERT_WASI_BUILD_DIR does not exist: {} \n\
         Run `bash scripts/build-litert-wasi-sdk.sh` first to produce the \
         archives, or set LITERT_WASI_BUILD_DIR to an existing build \
         directory.",
        build_dir.display()
    );

    let wasi_sdk = env_or_default(
        "WASI_SDK_PREFIX",
        &format!("{}/wasi-sdk", home()),
    );
    assert!(
        wasi_sdk.join("share/wasi-sysroot").is_dir(),
        "WASI_SDK_PREFIX does not point at a wasi-sdk install: {}",
        wasi_sdk.display()
    );

    // Verify the linchpin archive exists.
    let tflite_c = build_dir.join("libtensorflowlite_c.a");
    assert!(
        tflite_c.is_file(),
        "libtensorflowlite_c.a not found at {} \n\
         (base wasi-sdk build did not complete — see \
         docs/PHASE_3B_FINDINGS.md and docs/PHASE_3C_FINDINGS.md)",
        tflite_c.display()
    );

    // ── Search paths ────────────────────────────────────────────────
    //
    // Emit one -L per unique archive-containing directory. Wasm-ld
    // walks the search list for every -l lookup, so a well-scoped
    // list keeps the linker fast.
    let search_paths = &[
        build_dir.clone(),
        build_dir.join("tensorflow-lite"),
        build_dir.join("pthreadpool"),
        build_dir.join("_deps/flatbuffers-build"),
        build_dir.join("_deps/farmhash-build"),
        build_dir.join("_deps/fft2d-build"),
        build_dir.join("_deps/gemmlowp-build"),
        build_dir.join("_deps/cpuinfo-build"),
        build_dir.join("_deps/xnnpack-build"),
        build_dir.join("_deps/ruy-build/ruy"),
        build_dir.join("_deps/ruy-build/ruy/profiler"),
        // Abseil is fanned across per-subdirectory build trees.
        build_dir.join("_deps/abseil-cpp-build/absl/base"),
        build_dir.join("_deps/abseil-cpp-build/absl/container"),
        build_dir.join("_deps/abseil-cpp-build/absl/crc"),
        build_dir.join("_deps/abseil-cpp-build/absl/debugging"),
        build_dir.join("_deps/abseil-cpp-build/absl/flags"),
        build_dir.join("_deps/abseil-cpp-build/absl/hash"),
        build_dir.join("_deps/abseil-cpp-build/absl/log"),
        build_dir.join("_deps/abseil-cpp-build/absl/numeric"),
        build_dir.join("_deps/abseil-cpp-build/absl/profiling"),
        build_dir.join("_deps/abseil-cpp-build/absl/status"),
        build_dir.join("_deps/abseil-cpp-build/absl/strings"),
        build_dir.join("_deps/abseil-cpp-build/absl/synchronization"),
        build_dir.join("_deps/abseil-cpp-build/absl/time"),
        build_dir.join("_deps/abseil-cpp-build/absl/types"),
        // wasi-sdk libc++ path (noeh flavor because our archives were
        // built with -fno-exceptions). The subdirectory matches the
        // Rust target triple: `wasm32-wasip1` when built via
        // cargo-component's default (p1 core + p1→p2 adapter, so it
        // composes cleanly with cognition's cargo-component 0.21.1
        // satisfiers that pin wasi:*@0.2.3); `wasm32-wasip2` when
        // built with `--target wasm32-wasip2` (imports wasi:*@0.2.9
        // — mismatches the @0.2.3 satisfier). The C++ archives were
        // compiled `--target=wasm32-wasip2` by
        // `cmake/wasi-sdk-toolchain.cmake` but the wasm object file
        // format is triple-agnostic; libc++ noeh flavor is
        // ABI-compatible across both triples in wasi-sdk 25+.
        wasi_sdk
            .join("share/wasi-sysroot/lib")
            .join(&target)
            .join("noeh"),
        wasi_sdk.join("share/wasi-sysroot/lib").join(&target),
    ];
    for p in search_paths {
        if p.is_dir() {
            println!("cargo:rustc-link-search=native={}", p.display());
        }
    }

    // ── Direct-reference archives (leftmost first) ─────────────────
    //
    // libtensorflowlite_c.a wraps the C API — the ffi module in
    // src/lib.rs names those symbols directly. Whole-archive because
    // wasm-ld would otherwise elide any symbol not directly
    // referenced by a strong upstream — and the ffi module only
    // names a handful of the TfLite* symbols; leaving the rest out
    // is fine for load/run, but the tflite_c archive itself pulls
    // dependent objects from libtensorflow-lite.a on demand, which
    // requires the strong references to actually be present. Marking
    // the C-bridge archive whole-archive keeps every TU in.
    println!("cargo:rustc-link-lib=static:+whole-archive=tensorflowlite_c");
    println!("cargo:rustc-link-lib=static=tensorflow-lite");

    // XNNPACK-lane archives — conditionally linked. Presence of the
    // wasi-sdk XNNPACK archives activates the delegate::xnnpack path
    // in src/lib.rs (gated on cfg(litert_xnnpack_linked) emitted below).
    //
    // ── Phase 5.1 history ─────────────────────────────────────────────
    //
    // Phase 4.5's `--with-xnnpack` (compiled with `-mfp16`) produced
    // archives that failed to load in wasmtime 47 — the fp16 SIMD
    // microkernels emitted opcode `0xfd 0x13f` (WebAssembly
    // half-precision proposal, phase 2/3), rejected by wasm-tools
    // 1.254 and wasmtime 47 at component validation. The Phase 4.5
    // build.rs arm emitted `cargo:warning=` recording the blocker.
    //
    // Phase 5.1 (2026-08-23) reworked patch 0003 to drop `-mfp16`
    // from the WASI compile-options arm AND filter fp16-native
    // wasmrelaxedsimd microkernels from the source list. The
    // resulting archives are opcode-0xfd-0x13f-free; the XNNPACK arm
    // now composes and validates under wasm-tools 1.254 / wasmtime 47.
    // Fp16 kernels fall back to reference / scalar in TFLite's
    // dispatch — acceptable for fp32 fixtures (e.g. MobileNetV2 float32).
    //
    // Even in base builds without --with-xnnpack, LiteRT's
    // `tflite_with_xnnpack_optional.cc.obj` carries strong undefined
    // references to `TfLiteXNNPackDelegate*` regardless of runtime
    // delegate choice, but wasm-ld elides them when no consumer
    // references them (guest impl checks `cfg(litert_xnnpack_linked)`).
    let xnnpack_lib = build_dir.join("_deps/xnnpack-build/libXNNPACK.a");
    // Recognized-cfg declaration always emitted so the guest side's
    // `#[cfg(litert_xnnpack_linked)]` doesn't trip the check-cfg lint.
    println!("cargo:rustc-check-cfg=cfg(litert_xnnpack_linked)");
    if xnnpack_lib.is_file() {
        println!("cargo:rustc-cfg=litert_xnnpack_linked");
        println!("cargo:rustc-link-lib=static=xnnpack-delegate");
        println!("cargo:rustc-link-lib=static=XNNPACK");
        println!("cargo:rustc-link-lib=static=xnnpack-microkernels-prod");
        println!("cargo:rustc-link-lib=static=pthreadpool");
    }

    // Runtime deps directly named by libtensorflow-lite.a and Ruy.
    println!("cargo:rustc-link-lib=static=flatbuffers");
    println!("cargo:rustc-link-lib=static=farmhash");
    println!("cargo:rustc-link-lib=static=fft2d_fftsg");
    println!("cargo:rustc-link-lib=static=fft2d_fftsg2d");
    println!("cargo:rustc-link-lib=static=eight_bit_int_gemm");
    // libruy_cpuinfo.a (wrapper) references upstream libcpuinfo
    // (`cpuinfo_get_processor`, `cpuinfo_initialize`, ...) so we
    // link libcpuinfo unconditionally in both base and XNNPACK
    // builds. Present in `$LITERT_SRC/cmake_build_wasi_sdk/_deps/
    // cpuinfo-build/libcpuinfo.a` either way — it is a base FetchContent
    // dep of LiteRT even when TFLITE_ENABLE_XNNPACK=OFF.
    println!("cargo:rustc-link-lib=static=cpuinfo");

    // Ruy sub-libraries. All are needed by libtensorflow-lite.a's
    // ruy-backed conv/matmul paths. Ordering within the Ruy group
    // doesn't matter (all interdependent Ruy TUs are packed inside
    // --start-group below).
    let ruy_libs = &[
        "ruy_frontend",
        "ruy_context",
        "ruy_context_get_ctx",
        "ruy_ctx",
        "ruy_trmul",
        "ruy_thread_pool",
        "ruy_blocking_counter",
        "ruy_wait",
        "ruy_block_map",
        "ruy_kernel_arm",
        "ruy_kernel_avx",
        "ruy_kernel_avx2_fma",
        "ruy_kernel_avx512",
        "ruy_pack_arm",
        "ruy_pack_avx",
        "ruy_pack_avx2_fma",
        "ruy_pack_avx512",
        "ruy_have_built_path_for_avx",
        "ruy_have_built_path_for_avx2_fma",
        "ruy_have_built_path_for_avx512",
        "ruy_allocator",
        "ruy_apply_multiplier",
        "ruy_denormal",
        "ruy_prepacked_cache",
        "ruy_prepare_packed_matrices",
        "ruy_system_aligned_alloc",
        "ruy_tune",
        "ruy_cpuinfo",
        // Note: `ruy_profiler_instrumentation` is NOT in the base
        // wasi-sdk build (Ruy's profiler target only compiles under
        // `RUY_PROFILER=ON`, which LiteRT's TFLITE_ENABLE_RUY=ON
        // does not enable). Omitted from the link line — the base
        // Ruy runtime provides no-op profiler stubs when the real
        // library is absent.
    ];
    for lib in ruy_libs {
        println!("cargo:rustc-link-lib=static={lib}");
    }

    // ── Abseil group ────────────────────────────────────────────────
    //
    // Cyclic edges inside Abseil (log↔strings↔base↔synchronization)
    // normally need `--start-group/--end-group` on GNU ld. wasm-ld's
    // resolution model differs — it doesn't accept those flags — but
    // its default lazy-archive resolution should handle simple
    // Abseil cycles as long as archives appear in an order where
    // strong-defined-by-A refs-in-B are grouped near each other.
    // Order lifted from CMake-generated label_image link.txt at
    // $LITERT_SRC/cmake_build_wasi_sdk/tensorflow-lite/examples/label_image/CMakeFiles/label_image.dir/link.txt
    // (never actually linked upstream — see Phase 4.5 findings for
    // caveats).
    let absl_libs = &[
        // base
        "absl_base",
        "absl_log_severity",
        "absl_malloc_internal",
        "absl_raw_logging_internal",
        "absl_spinlock_wait",
        "absl_strerror",
        "absl_throw_delegate",
        "absl_tracing_internal",
        // container
        "absl_hashtablez_sampler",
        "absl_raw_hash_set",
        // crc
        "absl_crc_cord_state",
        "absl_crc_cpu_detect",
        "absl_crc_internal",
        "absl_crc32c",
        // debugging
        "absl_debugging_internal",
        "absl_decode_rust_punycode",
        "absl_demangle_internal",
        "absl_demangle_rust",
        "absl_examine_stack",
        "absl_leak_check",
        "absl_stacktrace",
        "absl_symbolize",
        "absl_utf8_for_code_point",
        // flags
        "absl_flags_commandlineflag_internal",
        "absl_flags_commandlineflag",
        "absl_flags_config",
        "absl_flags_internal",
        "absl_flags_marshalling",
        "absl_flags_private_handle_accessor",
        "absl_flags_program_name",
        "absl_flags_reflection",
        // hash
        "absl_city",
        "absl_hash",
        // log
        "absl_log_entry",
        "absl_log_globals",
        "absl_log_internal_conditions",
        "absl_log_internal_fnmatch",
        "absl_log_internal_format",
        "absl_log_internal_globals",
        "absl_log_internal_log_sink_set",
        "absl_log_internal_message",
        "absl_log_internal_nullguard",
        "absl_log_internal_proto",
        "absl_log_internal_structured_proto",
        "absl_log_sink",
        "absl_vlog_config_internal",
        // numeric
        "absl_int128",
        // profiling
        "absl_exponential_biased",
        // status
        "absl_status",
        // strings
        "absl_cord_internal",
        "absl_cord",
        "absl_cordz_functions",
        "absl_cordz_handle",
        "absl_cordz_info",
        "absl_str_format_internal",
        "absl_strings_internal",
        "absl_strings",
        // synchronization
        "absl_graphcycles_internal",
        "absl_kernel_timeout_internal",
        "absl_synchronization",
        // time
        "absl_civil_time",
        "absl_time_zone",
        "absl_time",
        // types
        "absl_source_location",
    ];
    for lib in absl_libs {
        println!("cargo:rustc-link-lib=static={lib}");
    }
    // Note: wasm-ld and wasm-component-ld do NOT accept
    // `--start-group` / `--end-group` (verified 2026-08-23:
    // "rust-lld: error: unknown argument: --end-group" and
    // "wasm-component-ld: unexpected argument '--end-group'"). Even
    // though the top-of-file comment speculated they might be
    // honored, they are hard errors. Abseil's cyclic edges resolve
    // via wasm-ld's default lazy-archive resolution given the CMake-
    // link.txt-derived ordering above — no group wrapper needed.

    // ── C++ runtime ─────────────────────────────────────────────────
    //
    // Archives were compiled `-fno-exceptions -fno-rtti` — noeh
    // flavor. libc++.a + libc++abi.a + libunwind.a (for the RTTI
    // stubs even under -fno-exceptions — a couple of typeinfo probes
    // in the base binary reach for __cxa_pure_virtual).
    println!("cargo:rustc-link-lib=static=c++");
    println!("cargo:rustc-link-lib=static=c++abi");

    // ── wasi-libc emulation shims ───────────────────────────────────
    //
    // TFLite's logging/profiling reach for these:
    //   * signal.h  -> -D_WASI_EMULATED_SIGNAL          + -lwasi-emulated-signal
    //   * getpid()  -> -D_WASI_EMULATED_GETPID          + -lwasi-emulated-getpid
    //   * CLOCK_PROCESS_CPUTIME_ID
    //               -> -D_WASI_EMULATED_PROCESS_CLOCKS  + -lwasi-emulated-process-clocks
    //
    // The -D* preprocessor flags were passed at C++ compile time by
    // cmake/wasi-sdk-toolchain.cmake; here we only need to link the
    // corresponding runtime shims.
    println!("cargo:rustc-link-lib=static=wasi-emulated-signal");
    println!("cargo:rustc-link-lib=static=wasi-emulated-getpid");
    println!("cargo:rustc-link-lib=static=wasi-emulated-process-clocks");

    // ── dl stubs ────────────────────────────────────────────────────
    //
    // `interpreter_builder.cc` reaches for `dlopen` / `dlsym` to load
    // custom-op registrars from shared libraries at runtime. wasi-sdk
    // ships `libdl.a` with stubs that always fail — TFLite handles
    // the failure path gracefully (custom-op registration is optional
    // and only fires when the interpreter is asked to load a program
    // that names an external delegate library, which our `.tflite`
    // fixtures never do). Linking against the stub satisfies the
    // strong reference without opening a real dynamic-loader path.
    println!("cargo:rustc-link-lib=static=dl");

    // ── pthread (threads target only) ───────────────────────────────
    //
    // Phase 5.2. When TARGET is wasm32-wasip1-threads, the wasi-sdk
    // archives were compiled with `-pthread` (per
    // cmake/wasi-sdk-toolchain-threads.cmake) and Ruy's
    // libtensorflow-lite.a inline `std::thread` uses show up as
    // undefined pthread_create / pthread_join / pthread_mutex_*
    // symbols. Rustc's wasm32-wasip1-threads target doesn't auto-add
    // libpthread to the wasm link line the way wasi-sdk clang's
    // `-pthread` driver does — we add it explicitly so
    // wasm-component-ld resolves the pthread ABI from the wasi-sdk
    // sysroot's `wasm32-wasip1-threads/libpthread.a`. Without this,
    // linking fails with ~9 undefined pthread_* symbols.
    if is_threads_target {
        println!("cargo:rustc-link-lib=static=pthread");
    }
}

fn env_or_default(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(default))
}

fn home() -> String {
    std::env::var("HOME").expect("HOME unset")
}
