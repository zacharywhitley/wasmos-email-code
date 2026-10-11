# Upstream proposal: `xnnpack-backend` feature for executorch-sys 0.12

Draft PR body for `executorch-sys` on crates.io.  Recipe was
proved out in cognition's `cognition-executorch-wasmos-satisfier`
(commit `fb8e318`, 2026-09-03) as a downstream `build.rs`;
this doc captures the shape a proper upstream fix should take.

## Problem

`executorch-sys` 0.12.0's `build.rs` links only
`libexecutorch` + `libexecutorch_core` (with
`+whole-archive`).  Pre-partitioned `.pte` programs that
reference XNNPACK subgraphs load-but-fail-at-execute with:

```
E ...:executorch:method.cpp:89] Backend XnnpackBackend is not registered.
```

Every ExecuTorch consumer that wants XNNPACK acceleration
today has to bolt a matching `build.rs` onto their own crate
(cognition's satisfier did this; the executorch-rs example
docs recommend it manually).  The backend registration is
static-initialiser-driven, so a normal `rustc-link-lib` is
insufficient — the archive must be linked with
`+whole-archive` for the `ET_BACKEND_REGISTER` ctor to run.

## Proposed fix — new Cargo feature

```toml
# executorch-sys/Cargo.toml
[features]
default = ["std"]
std = []
data-loader = []
etdump = []
flat-tensor = []
+xnnpack-backend = []
```

```rust
// executorch-sys/build.rs (excerpt)
if cfg!(feature = "xnnpack-backend") {
    let root = std::env::var("EXECUTORCH_RS_EXECUTORCH_LIB_DIR")
        .expect("EXECUTORCH_RS_EXECUTORCH_LIB_DIR required for xnnpack-backend");
    for (subdir, lib, whole) in [
        ("backends/xnnpack", "xnnpack_backend", true),
        ("backends/xnnpack/third-party/XNNPACK", "XNNPACK", false),
        ("backends/xnnpack/third-party/XNNPACK",
            "xnnpack-microkernels-prod", false),
        ("backends/xnnpack/third-party/pthreadpool", "pthreadpool", false),
        ("backends/xnnpack/third-party/cpuinfo", "cpuinfo", false),
        ("extension/threadpool", "extension_threadpool", true),
        ("kleidiai", "kleidiai", false),
    ] {
        let dir = format!("{root}/{subdir}");
        let archive = format!("{dir}/lib{lib}.a");
        if !std::path::Path::new(&archive).exists() { continue; }
        println!("cargo::rustc-link-search=native={dir}");
        if whole {
            println!("cargo::rustc-link-lib=static:+whole-archive={lib}");
        } else {
            println!("cargo::rustc-link-lib=static={lib}");
        }
    }
}
```

`+whole-archive` on the wrapper (`libxnnpack_backend.a`) +
threadpool is load-bearing: those archives contain the
`ET_BACKEND_REGISTER` and equivalent static initialisers.
Without whole-archive the linker strips them as
unreferenced and the runtime error above surfaces.

The layout above matches what `cmake_install` produces when
`ExecuTorch` is built with `-DEXECUTORCH_BUILD_XNNPACK=ON`
(the default in `install_requirements.py`).

## Alternative — auto-detect

The satisfier's `build.rs` in cognition emits nothing when
the archives aren't present under `EXECUTORCH_RS_EXECUTORCH_LIB_DIR`.
Upstream could adopt the same pattern (feature-off by default;
feature-on scans the lib dir and links what's present).  Both
approaches leave stub builds working.

## Rationale for opting into a feature vs. auto-linking

The env-var scan pattern in `executorch-sys` 0.12.0's own
build.rs is opt-in for `data-loader` / `extension-module` /
etc., which is the existing convention.  A `xnnpack-backend`
feature slots into that pattern naturally.

## Downstream benefit

cognition's `warm-classify-executorch-actor` measured
**28.6 ms mean, 34.7 req/s** on MobileNetV2 c=1 with this
XNNPACK link recipe — beat every ORT execution provider on
Apple Silicon (see `docs/spec/wasi-nn-warmup-pool.md` §8.3).
Every `executorch-rs` consumer wanting real perf on
XNNPACK-partitioned `.pte` programs benefits.

## Verified against

- macOS ARM (M-series), pip-out cmake-out build
- `executorch-sys` 0.12.0
- `.pte`: MobileNetV2 with XNNPACK partitioning
- `libexecutorch.a` + XNNPACK archives from
  `pip-out/temp.macosx-*/cmake-out/`
