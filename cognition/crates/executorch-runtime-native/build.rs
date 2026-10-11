//! Link the ExecuTorch backend registration libraries on top of what
//! `executorch-sys` links.
//!
//! `executorch-sys` (0.12.0) links the core runtime + feature-gated
//! extensions (module / tensor / named_data_map / data_loader), but
//! does NOT link any BACKEND registration libraries — no feature flag
//! for `xnnpack`, `coreml`, `metal`, `mps`, or `vulkan`. ExecuTorch
//! backends register themselves via C++ static constructors
//! (`REGISTER_EXECUTORCH_BACKEND(...)`), so on macOS the linker DCEs
//! the constructor unless the containing archive is force-loaded.
//!
//! Without this build.rs, `HostSession::run` on a partitioned `.pte`
//! surfaces `Backend XnnpackBackend is not registered` /
//! `Backend CoreMLBackend is not registered` and returns `NotFound`.
//! That was the deferral note behind §7.4 / §7.5's "numeric equivalence
//! stays deferred" clause; this build.rs closes that gap by adding the
//! same link discipline `executorch-bench-native/build.rs` uses (both
//! kept in-sync as a matter of discipline).
//!
//! Chain of transitive deps (verified against the pip-installed
//! ExecuTorch 1.4.0 build tree on macOS/arm64):
//!
//!     xnnpack_backend → XNNPACK + xnnpack-microkernels-prod
//!                     + pthreadpool + cpuinfo + kleidiai (arm64)
//!                     + extension_threadpool
//!
//!     coremldelegate → coreml_util + coreml_inmemoryfs
//!                    + CoreML / Foundation / Accelerate frameworks
//!                    + libsqlite3
//!
//!     optimized_native_cpu_ops_lib → optimized_portable_kernels
//!                                  + kernels_util_all_deps
//!                                  + optimized_kernels + cpublas
//!                                  + eigen_blas
//!
//! Set `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` to the cmake build root that
//! contains both `libexecutorch.a` (at the root) and
//! `backends/xnnpack/libxnnpack_backend.a` under it. The pip-driven
//! install lands things at
//! `<repo>/pip-out/temp.macosx-.../cmake-out/`; a manual cmake install
//! per `docs/host-executorch-runtime-plan.md` §5.3 lands them at
//! `<repo>/cmake-out/lib/` + siblings.
//!
//! Kept intentionally source-identical to
//! `crates/executorch-bench-native/build.rs`. If the two drift, that
//! is a bug — the bench + runtime crates link against the same
//! `executorch-sys`, so any backend link addition MUST land in both.

fn main() {
    println!("cargo::rerun-if-env-changed=EXECUTORCH_RS_EXECUTORCH_LIB_DIR");
    println!("cargo::rerun-if-env-changed=EXECUTORCH_RS_C10_HEADERS_DIR");
    println!("cargo::rerun-if-env-changed=EXECUTORCH_RS_LINK");

    // Honor the same LINK=0 escape hatch executorch-sys does — if the
    // sys crate is skipping the link (docs.rs / typecheck-only), we
    // do too. Otherwise we'd emit dangling link-lib directives.
    if std::env::var("EXECUTORCH_RS_LINK").as_deref() == Ok("0") {
        return;
    }

    let Ok(libs_dir) = std::env::var("EXECUTORCH_RS_EXECUTORCH_LIB_DIR") else {
        // executorch-sys will already have emitted a warning about
        // this. Nothing to do here — the executorch-sys-provided
        // symbols won't resolve either, so link failure is the right
        // signal.
        return;
    };

    // ── XNNPACK backend ─────────────────────────────────────────────
    //
    // WHOLE-ARCHIVE so the static constructor is pulled in even
    // though no Rust symbol references anything inside the archive.
    println!("cargo::rustc-link-search=native={libs_dir}/backends/xnnpack");
    println!("cargo::rustc-link-lib=static:+whole-archive=xnnpack_backend");

    // xnnpack_backend's transitive C++ deps. NOT whole-archive — we
    // only need the symbols xnnpack_backend actually references.
    println!(
        "cargo::rustc-link-search=native={libs_dir}/backends/xnnpack/third-party/XNNPACK"
    );
    println!("cargo::rustc-link-lib=static=XNNPACK");
    println!("cargo::rustc-link-lib=static=xnnpack-microkernels-prod");

    println!(
        "cargo::rustc-link-search=native={libs_dir}/backends/xnnpack/third-party/pthreadpool"
    );
    println!("cargo::rustc-link-lib=static=pthreadpool");

    // extension_threadpool provides the
    // `executorch::extension::threadpool::get_pthreadpool()` C++ shim
    // that xnnpack_backend calls at compile-graph time to acquire the
    // shared thread pool. NOT part of executorch-sys's known
    // extensions.
    println!("cargo::rustc-link-search=native={libs_dir}/extension/threadpool");
    println!("cargo::rustc-link-lib=static=extension_threadpool");

    println!(
        "cargo::rustc-link-search=native={libs_dir}/backends/xnnpack/third-party/cpuinfo"
    );
    println!("cargo::rustc-link-lib=static=cpuinfo");

    // KleidiAI (arm64 SME/SVE/dot-prod microkernels used by XNNPACK
    // when the target CPU supports them). Present on Apple silicon;
    // absent on some x86_64 builds. Skip the link line if the archive
    // isn't there rather than failing hard.
    let kleidiai = format!("{libs_dir}/kleidiai/libkleidiai.a");
    if std::path::Path::new(&kleidiai).exists() {
        println!("cargo::rustc-link-search=native={libs_dir}/kleidiai");
        println!("cargo::rustc-link-lib=static=kleidiai");
    }

    // ── Portable / optimized CPU kernels (aten ops registration) ────
    //
    // Without this block, `.pte` programs that contain any aten op
    // (e.g. `aten::add.out`, `aten::sub.out`) surface `OperatorMissing`
    // at execute time. The registration table lives in
    // `optimized_native_cpu_ops_lib.a` (under `configurations/` in the
    // pip-out) — it references the actual kernel implementations in
    // `optimized_portable_kernels.a` + `kernels_util_all_deps.a`. All
    // three are whole-archived so the static constructors that
    // populate `OperatorRegistry` survive DCE.
    //
    // Skip cleanly on hosts where the archives aren't present — a
    // caller that only exercises delegate-partitioned subgraphs
    // (no aten ops reach the executor) doesn't need them.
    let ops_lib = format!("{libs_dir}/configurations/liboptimized_native_cpu_ops_lib.a");
    if std::path::Path::new(&ops_lib).exists() {
        println!("cargo::rustc-link-search=native={libs_dir}/configurations");
        println!(
            "cargo::rustc-link-lib=static:+whole-archive=optimized_native_cpu_ops_lib"
        );

        println!("cargo::rustc-link-search=native={libs_dir}/kernels/portable");
        println!(
            "cargo::rustc-link-lib=static:+whole-archive=optimized_portable_kernels"
        );

        println!(
            "cargo::rustc-link-search=native={libs_dir}/kernels/portable/cpu/util"
        );
        println!("cargo::rustc-link-lib=static=kernels_util_all_deps");

        println!("cargo::rustc-link-search=native={libs_dir}/kernels/optimized");
        println!("cargo::rustc-link-lib=static=optimized_kernels");
        println!("cargo::rustc-link-lib=static=cpublas");
        println!("cargo::rustc-link-lib=static=eigen_blas");
    }

    // ── CoreML backend (macOS/iOS GPU + Neural Engine) ──────────────
    //
    // Same discipline as xnnpack_backend: `libcoremldelegate.a`
    // registers itself with the BackendRegistry through a C++ static
    // constructor, so we WHOLE-ARCHIVE force-load it. Skip cleanly on
    // hosts where the CoreML backend wasn't built (Linux, or a macOS
    // build that omitted `-DEXECUTORCH_BUILD_COREML=ON` — pip's
    // default install DOES build it on macOS).
    //
    // Native macOS frameworks the CoreML delegate needs at runtime
    // (`CoreML`, `Foundation`, `Accelerate`) are linked below the
    // static-lib block so they land after the archives that reference
    // their symbols.
    let coreml_delegate = format!("{libs_dir}/backends/apple/coreml/libcoremldelegate.a");
    if std::path::Path::new(&coreml_delegate).exists() {
        println!("cargo::rustc-link-search=native={libs_dir}/backends/apple/coreml");
        println!("cargo::rustc-link-lib=static:+whole-archive=coremldelegate");
        // NOT whole-archive — util / inmemoryfs are pulled in by
        // symbol reference from coremldelegate.
        println!("cargo::rustc-link-lib=static=coreml_util");
        println!("cargo::rustc-link-lib=static=coreml_inmemoryfs");

        // Native macOS frameworks. `CoreML` is the delegate target;
        // `Accelerate` is used by the delegate's on-device compile
        // path; `Foundation` is Apple's ObjC runtime plumbing.
        // Ordering matters: frameworks must land AFTER the static
        // archive that references them (rustc emits args in the
        // order they're seen here).
        println!("cargo::rustc-link-lib=framework=CoreML");
        println!("cargo::rustc-link-lib=framework=Foundation");
        println!("cargo::rustc-link-lib=framework=Accelerate");

        // libsqlite3 — macOS ships this at /usr/lib/libsqlite3.dylib.
        // The CoreML delegate uses SQLite for its on-device model
        // registry / cache (executorchcoreml::sqlite::Database).
        println!("cargo::rustc-link-lib=dylib=sqlite3");
    }
}
