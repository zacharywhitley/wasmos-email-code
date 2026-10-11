//! Build script for `inflect-tvm-kernel`.
//!
//! Generates Rust FFI bindings from `tvm-ffi`'s public C header
//! `tvm/ffi/c_api.h` — the same header the Python bindings use. The
//! header ships in the `tvm_ffi` pip wheel; we resolve its include
//! path via one of:
//!
//!   1. `TVM_FFI_INCLUDE_DIR` env var (must point at a directory that
//!      contains `tvm/ffi/c_api.h`).
//!   2. `python3 -c "import tvm_ffi, os; print(os.path.join(tvm_ffi.__path__[0], 'include'))"`
//!      as the fallback (matches how `libtvm_ffi.dylib` is located at
//!      runtime — see `src/tvm.rs::load_tvm_runtime`).
//!
//! We only emit types and enums, not extern function declarations —
//! the runtime dylib is dlopen'd lazily via `libloading` (the `.so`
//! bundle can't link statically anyway), and the symbol handles are
//! typed by hand in `src/tvm_ffi_sys.rs`. This keeps the generated
//! bindings small (< 300 lines) and avoids a hard build-time link to
//! `libtvm_ffi`.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=TVM_FFI_INCLUDE_DIR");

    let include_dir = resolve_include_dir()
        .expect("could not locate tvm-ffi C headers — install the tvm_ffi pip wheel or set TVM_FFI_INCLUDE_DIR");

    let c_api_header = include_dir.join("tvm/ffi/c_api.h");
    assert!(
        c_api_header.exists(),
        "expected header at {}",
        c_api_header.display()
    );
    println!("cargo:rerun-if-changed={}", c_api_header.display());

    let out_path = PathBuf::from(env::var("OUT_DIR").unwrap()).join("tvm_ffi_bindings.rs");

    // Types only — no function bindings. The runtime dylib is dlopen'd
    // via libloading and functions are typed hand-side in
    // `tvm_ffi_sys.rs`. This keeps the generated file small and
    // eliminates a build-time link dependency on libtvm_ffi.
    //
    // `--target=<clang-triple>` is passed explicitly so libclang
    // knows the pointer size + platform intrinsics. Without it,
    // bindgen 0.71's host-build path can panic on Apple Silicon
    // (`context.target_pointer_size() != size_of::<*mut ()>()`)
    // when libclang's default target resolves to a 32-bit
    // configuration under some homebrew LLVM installs. The
    // clang triple ("arm64-apple-darwin") differs from Rust's
    // ("aarch64-apple-darwin") — see the `rust_to_clang_target`
    // helper in bindgen's lib.rs and this crate's build for the
    // matching translation.
    let clang_target = clang_target_triple();
    let bindings = bindgen::Builder::default()
        .header(c_api_header.to_string_lossy())
        .clang_arg(format!("-I{}", include_dir.display()))
        .clang_arg(format!("--target={clang_target}"))
        // Enum-as-Rust-constants is easier to consume than the newtype
        // wrapper, and the TVM enums are small.
        .default_enum_style(bindgen::EnumVariation::Consts)
        .allowlist_type("TVMFFI.*")
        .allowlist_type("TVMFFITypeIndex")
        .allowlist_type("DLTensor")
        .allowlist_type("DLManagedTensor")
        .allowlist_type("DLDataType")
        .allowlist_type("DLDataTypeCode")
        .allowlist_type("DLDevice")
        .allowlist_type("DLDeviceType")
        .allowlist_var("kTVMFFI.*")
        .allowlist_var("kDL.*")
        // We don't want extern fn declarations — the runtime dylib is
        // resolved by libloading. Blocklist everything by not opting
        // in with `allowlist_function`.
        .layout_tests(false)
        .derive_debug(false)
        .derive_default(true)
        .generate()
        .expect("bindgen failed on tvm/ffi/c_api.h");

    bindings
        .write_to_file(&out_path)
        .expect("write tvm_ffi_bindings.rs");
}

/// Rust's target triple as clang sees it.
///
/// Clang and Rust disagree on the architecture prefix for Apple
/// ARM64: Rust says `aarch64-apple-darwin`, clang says
/// `arm64-apple-darwin`. Bindgen normally handles this internally
/// but its host-detection assertion still uses the mismatched
/// pair, and on some homebrew LLVM installs libclang's default
/// resolves to a 32-bit config that panics the assertion. We
/// short-circuit both by naming the clang triple ourselves.
fn clang_target_triple() -> String {
    let rust_target = env::var("TARGET").expect("cargo sets TARGET for build scripts");
    // Mirror `bindgen::rust_to_clang_target` — the only variant
    // this crate cares about is Apple ARM64. Other targets pass
    // through unchanged, which matches bindgen's own upstream
    // translation for everything else in the workspace.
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

fn resolve_include_dir() -> Option<PathBuf> {
    if let Ok(dir) = env::var("TVM_FFI_INCLUDE_DIR") {
        let p = PathBuf::from(dir);
        if p.join("tvm/ffi/c_api.h").exists() {
            return Some(p);
        }
    }

    // Ask Python where its tvm_ffi pip package lives.
    let output = Command::new("python3")
        .args([
            "-c",
            "import tvm_ffi, os; print(os.path.join(tvm_ffi.__path__[0], 'include'))",
        ])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let dir = String::from_utf8(output.stdout).ok()?.trim().to_string();
    let p = PathBuf::from(dir);
    if p.join("tvm/ffi/c_api.h").exists() {
        Some(p)
    } else {
        None
    }
}
