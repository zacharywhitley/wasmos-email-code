//! Build script — links the XNNPACK backend + its deps.
//!
//! executorch-sys 0.12.0's own build.rs only links libexecutorch +
//! libexecutorch_core.  Pre-partitioned .pte programs that reference
//! XNNPACK subgraphs load-but-fail-at-execute with `Backend
//! XnnpackBackend is not registered`.  The backend's static
//! initialisers register on module load — which means the archive
//! MUST be linked with `+whole-archive`, otherwise the linker
//! strips the unreferenced ctors and no registration happens.
//!
//! Set `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` to the cmake-out root
//! (the same env var executorch-sys reads).  If it's unset OR the
//! xnnpack backend archive doesn't exist under that root, this
//! build.rs is a no-op — the crate compiles without XNNPACK
//! support and load-time errors surface only when a .pte requires
//! the backend.
//!
//! Follow-up: upstream this to executorch-sys as a
//! `xnnpack-backend` feature.

use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-env-changed=EXECUTORCH_RS_EXECUTORCH_LIB_DIR");

    let Ok(root) = std::env::var("EXECUTORCH_RS_EXECUTORCH_LIB_DIR") else {
        return;
    };
    let root = PathBuf::from(root);

    // Candidate (subdir, lib_name, whole_archive?) triples.  Order
    // matters — the executorch backend wrapper depends on upstream
    // XNNPACK + threadpool + cpuinfo, so those must appear AFTER
    // the wrapper in link order.  cargo:rustc-link-lib preserves
    // the order it's emitted, so we emit wrapper first, then deps.
    let candidates: Vec<(&str, &str, bool)> = vec![
        // The wrapper.  MUST be whole-archive so the
        // ET_BACKEND_REGISTER static initialiser runs.
        ("backends/xnnpack", "xnnpack_backend", true),
        // Upstream XNNPACK + kernel deps.  Not whole-archive —
        // only symbols the wrapper references get pulled in.
        (
            "backends/xnnpack/third-party/XNNPACK",
            "XNNPACK",
            false,
        ),
        // Microkernel archive — separate from libXNNPACK.a in the
        // cmake-out layout, holds all the _xnn_* NEON / SIMD
        // implementations libXNNPACK.a references.
        (
            "backends/xnnpack/third-party/XNNPACK",
            "xnnpack-microkernels-prod",
            false,
        ),
        (
            "backends/xnnpack/third-party/pthreadpool",
            "pthreadpool",
            false,
        ),
        (
            "backends/xnnpack/third-party/cpuinfo",
            "cpuinfo",
            false,
        ),
        (
            "extension/threadpool",
            "extension_threadpool",
            true, // registers with ET; needs whole-archive
        ),
        ("kleidiai", "kleidiai", false),
    ];

    let mut any_present = false;
    for (subdir, lib, whole) in &candidates {
        let dir = root.join(subdir);
        let archive = dir.join(format!("lib{lib}.a"));
        if !archive.exists() {
            // Missing — skip silently.  The bench will still fail
            // on the specific missing symbol, but the crate builds.
            continue;
        }
        any_present = true;
        println!("cargo::rustc-link-search=native={}", dir.display());
        if *whole {
            println!("cargo::rustc-link-lib=static:+whole-archive={lib}");
        } else {
            println!("cargo::rustc-link-lib=static={lib}");
        }
    }
    if any_present {
        // C++ standard library — the XNNPACK backend uses it.
        // On macOS the target linker picks libc++ automatically
        // when it sees C++ symbols; on Linux we'd need
        // `println!("cargo::rustc-link-lib=stdc++");` — this
        // spike targets macOS.
        //
        // For a real cross-platform port, gate the c++stdlib on
        // target_os the same way executorch-sys does.
        eprintln!(
            "cognition-executorch-wasmos-satisfier: XNNPACK backend linked ({})",
            root.display()
        );
    }
}
