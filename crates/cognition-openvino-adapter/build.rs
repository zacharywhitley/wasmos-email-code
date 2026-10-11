//! Build script for cognition-openvino-adapter.
//!
//! Under `--features real-runtime`, discovers the installed
//! OpenVINO package via pkg-config, generates Rust FFI bindings
//! from `wrapper.h` via bindgen, and emits link directives so
//! the crate links against `libopenvino_c`.
//!
//! Without the feature this build script is a no-op and the
//! crate carries no OpenVINO dependency at all.

fn main() {
    println!("cargo:rerun-if-changed=wrapper.h");
    println!("cargo:rerun-if-changed=build.rs");

    // Feature detection via CARGO_FEATURE_* — cfg() on features
    // does work in build scripts on modern Cargo but the env-var
    // form is the canonical Cargo-documented path.
    let real = std::env::var_os("CARGO_FEATURE_REAL_RUNTIME").is_some();
    if !real {
        return;
    }

    #[cfg(feature = "real-runtime")]
    real_runtime::build();
}

/// Ask `xcrun` for the currently-active macOS SDK path so
/// bindgen's libclang invocation can resolve system headers
/// (`stdio.h` etc.) — needed after we pass an explicit
/// `--target` that would otherwise wipe the default sysroot
/// resolution.
#[cfg(feature = "real-runtime")]
fn macos_sdk_path() -> Option<String> {
    let out = std::process::Command::new("xcrun")
        .args(["--show-sdk-path"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8(out.stdout).ok()?;
    let trimmed = s.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

#[cfg(feature = "real-runtime")]
fn clang_target_triple() -> String {
    let rust_target = std::env::var("TARGET").expect("cargo sets TARGET for build scripts");
    // Mirror `bindgen::rust_to_clang_target` for the variant
    // this crate cares about. Other targets pass through
    // unchanged.
    if let Some(rest) = rust_target.strip_prefix("aarch64-apple-") {
        format!("arm64-apple-{rest}")
    } else if let Some(rest) = rust_target.strip_prefix("riscv32") {
        format!("riscv32{rest}")
    } else if let Some(rest) = rust_target.strip_prefix("riscv64") {
        format!("riscv64{rest}")
    } else {
        rust_target
    }
}

#[cfg(feature = "real-runtime")]
mod real_runtime {
    use super::{clang_target_triple, macos_sdk_path};

    pub fn build() {
        // Use pkg-config to find OpenVINO's include paths and
        // link flags.  Homebrew's openvino formula installs a
        // .pc file at $(brew --prefix)/lib/pkgconfig/openvino.pc.
        let lib = pkg_config::Config::new()
            .atleast_version("2026.0")
            .probe("openvino")
            .expect(
                "pkg-config could not find OpenVINO.  Install it (e.g. \
                 `brew install openvino` on macOS) or set PKG_CONFIG_PATH \
                 so `pkg-config --exists openvino` succeeds.  See \
                 docs/spec/OPENVINO-UPSTREAM-SPIKE.md §2.",
            );

        // OpenVINO's openvino.pc lists `-ltbb -lpugixml` but does
        // NOT emit -L search paths for those Homebrew formulas,
        // so lib linking succeeds but test-binary linking fails
        // with `ld: library 'tbb' not found`.  Probe them
        // separately to emit the missing -L directives; the
        // duplicate -ltbb / -lpugixml -l flags are harmless.
        // Failure is non-fatal — some environments statically
        // link these into libopenvino.
        let _ = pkg_config::Config::new().probe("tbb");
        let _ = pkg_config::Config::new().probe("pugixml");

        // `--target=<clang-triple>` is passed explicitly so
        // libclang knows the pointer size + platform intrinsics.
        // Without it, bindgen 0.71's host-build path panics on
        // Apple Silicon (`target_pointer_size() != size_of::<*
        // mut ()>()`) when libclang's default resolves to a
        // 32-bit config under some homebrew LLVM installs. Match
        // the same fix the sibling inflect-tvm-kernel build.rs
        // applies (commit f4302ea).
        let clang_target = clang_target_triple();

        // On macOS with an explicit `--target=arm64-apple-darwin`
        // clang loses its default SDK sysroot resolution + can't
        // find `stdio.h`. Recover it via `xcrun --show-sdk-path`.
        let mut clang_args: Vec<String> = vec![format!("--target={clang_target}")];
        if cfg!(target_os = "macos") {
            if let Some(sdk) = macos_sdk_path() {
                clang_args.push(format!("-isysroot{sdk}"));
            }
        }

        let mut builder = bindgen::Builder::default()
            .header("wrapper.h");
        for arg in &clang_args {
            builder = builder.clang_arg(arg);
        }
        let mut builder = builder
            // Restrict the generated binding surface — we only
            // need OpenVINO's own symbols, not every system type
            // bindgen walks into transitively.
            .allowlist_function("ov_.*")
            .allowlist_type("ov_.*")
            .allowlist_var("OV_.*|ov_.*")
            .derive_default(true)
            .derive_debug(true)
            .layout_tests(false)
            // Trigger a rebuild when any of these headers change.
            .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()));

        for path in &lib.include_paths {
            builder = builder.clang_arg(format!("-I{}", path.display()));
        }

        // pkg-config for OpenVINO sets -DOV_THREAD=OV_THREAD_TBB;
        // surface it to bindgen's libclang invocation so the
        // header preprocesses the same way it does at C compile
        // time.
        for (k, v) in &lib.defines {
            match v {
                Some(v) => builder = builder.clang_arg(format!("-D{k}={v}")),
                None => builder = builder.clang_arg(format!("-D{k}")),
            }
        }

        let bindings = builder
            .generate()
            .expect("bindgen: failed to generate OpenVINO C bindings from wrapper.h");

        let out_dir = std::path::PathBuf::from(
            std::env::var("OUT_DIR").expect("OUT_DIR set by Cargo"),
        );
        bindings
            .write_to_file(out_dir.join("ov_bindings.rs"))
            .expect("bindgen: failed to write ov_bindings.rs");

        // pkg-config's `probe` already emitted the cargo:rustc-link-*
        // lines needed to link libopenvino_c and its transitive
        // dylibs (openvino, tbb, pugixml, and the frontend
        // libraries).  Nothing more to do here.
        //
        // `links = "openvino_c"` in Cargo.toml prevents two
        // versions of this crate ending up in the same build
        // graph — cargo enforces the unique-links constraint.
        let _ = lib;
    }
}
