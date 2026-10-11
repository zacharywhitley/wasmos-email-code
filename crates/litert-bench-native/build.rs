// Emit an `LC_RPATH` (macOS) / `DT_RUNPATH` (Linux) into the bench
// binary so it can resolve `libtensorflowlite_c.dylib` at run time
// without `DYLD_LIBRARY_PATH` / `LD_LIBRARY_PATH` gymnastics.
//
// The sibling `litert-runtime-native/build.rs` already emits a
// `cargo:rustc-link-arg=-Wl,-rpath,...` — but that scopes only to the
// crate itself, not to downstream binaries that link against it.
// `cargo:rustc-link-arg-bins` is the correct directive for a binary
// crate to attach linker args to its OWN bins.
//
// Same env var (`LITERT_LIB_DIR`) that the runtime crate reads. If
// unset, the runtime crate is in stub mode and we do not need an
// rpath.

use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=LITERT_LIB_DIR");
    let Some(lib_dir) = env::var_os("LITERT_LIB_DIR") else {
        return;
    };
    let lib_dir = lib_dir.to_string_lossy().into_owned();
    if cfg!(target_os = "macos") || cfg!(target_os = "linux") {
        println!("cargo:rustc-link-arg-bins=-Wl,-rpath,{lib_dir}");
    }
}
