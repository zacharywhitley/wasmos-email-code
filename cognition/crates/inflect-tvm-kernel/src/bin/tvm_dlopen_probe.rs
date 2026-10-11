//! `tvm-dlopen-probe` — reproducer + diagnostic for the wasi-nn TVM
//! native block ([[wasi_nn_tvm_native_block]] memory + docs/
//! wasi-nn-tvm-native-block.md).
//!
//! Tries every plausible flag combination against a caller-provided
//! `.so` module path and reports which succeeds.  Meant to be run on
//! two independent machines (a working Linux target + the failing
//! macOS host) so the flag combination that flips can be pinpointed.
//!
//! # Usage
//!
//! ```text
//! # 1. Point at libtvm_runtime.dylib / libtvm_ffi.dylib + one
//! #    real Relax-VM module .so extracted from an inflect-tvm
//! #    encoded bundle:
//! TVM_LIB_DIR=/path/to/tvm/lib \
//! TVM_FFI_LIB_DIR=/path/to/tvm_ffi/lib \
//! cognition-tvm-dlopen-probe \
//!     /tmp/tvm-module-XXX.so
//!
//! # 2. Diagnostic report prints one line per strategy:
//! #    [OK ] Library::new     : loaded
//! #    [ERR] UnixLib RTLD_LAZY: ... dlerror() message
//! #    [OK ] UnixLib RTLD_NOW | RTLD_GLOBAL: loaded
//! #    ...
//! ```
//!
//! The probe deliberately does NOT call any TVM function on the
//! loaded handle — the block Wall-1 tracks is at the dlopen boundary
//! itself.  A successful dlopen here would already be new information
//! vs the reference session's failure mode.
//!
//! # Prereqs on the caller side
//!
//! The libtvm_runtime + libtvm_ffi dylibs must be loaded BEFORE this
//! probe attempts to open the module `.so` — the module .so's
//! internal references (`_TVMFFIErrorSetRaisedFromCStrParts` etc.)
//! resolve against the runtime dylibs.  The probe respects the same
//! env-var + candidate-path resolution the production TVM kernel
//! uses via `inflect_tvm_kernel::load_tvm_runtime` — no reinvention.
//!
//! # Exit codes
//!
//! * 0 — at least one strategy succeeded
//! * 1 — every strategy failed (the current known state on macOS)
//! * 2 — CLI error (missing module path, unreadable file)
//! * 3 — could not load the runtime dylibs at all (env-var or
//!       install issue upstream of the reproducer)

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use inflect_tvm_kernel::tvm::load_tvm_runtime;

fn main() -> ExitCode {
    let Some(module_path) = std::env::args().nth(1).map(PathBuf::from) else {
        eprintln!("usage: cognition-tvm-dlopen-probe <path-to-module.so>");
        eprintln!("       Requires TVM_LIB_DIR + TVM_FFI_LIB_DIR set");
        eprintln!("       so the runtime dylibs load before the module.");
        return ExitCode::from(2);
    };
    if !module_path.is_file() {
        eprintln!("error: module path {module_path:?} does not exist");
        return ExitCode::from(2);
    }

    // Load runtime dylibs first — the module .so's internal refs
    // resolve against symbols they export.  Reuses the production
    // resolver so we're probing the same env-var + candidate-path
    // discipline the wasi-nn-native-host takes.
    eprintln!("loading libtvm_ffi + libtvm_runtime (via inflect_tvm_kernel::load_tvm_runtime)");
    let _runtime = match load_tvm_runtime() {
        Ok(pair) => pair,
        Err(e) => {
            eprintln!("failed to load runtime dylibs: {e:#}");
            eprintln!("check TVM_LIB_DIR / TVM_FFI_LIB_DIR are set");
            return ExitCode::from(3);
        }
    };
    eprintln!("runtime dylibs loaded — proceeding to module load");

    let mut any_ok = false;
    for (label, result) in [
        ("Library::new (default = RTLD_LAZY | RTLD_LOCAL on POSIX)",
         try_default(&module_path)),
        #[cfg(unix)]
        ("UnixLib RTLD_LAZY", try_unix(&module_path, unix_flags::LAZY)),
        #[cfg(unix)]
        ("UnixLib RTLD_NOW",  try_unix(&module_path, unix_flags::NOW)),
        #[cfg(unix)]
        ("UnixLib RTLD_LAZY | RTLD_GLOBAL", try_unix(&module_path, unix_flags::LAZY_GLOBAL)),
        #[cfg(unix)]
        ("UnixLib RTLD_NOW  | RTLD_GLOBAL", try_unix(&module_path, unix_flags::NOW_GLOBAL)),
    ] {
        match result {
            Ok(()) => {
                println!("[OK ] {label}: loaded");
                any_ok = true;
            }
            Err(e) => println!("[ERR] {label}: {e}"),
        }
    }

    if any_ok {
        eprintln!();
        eprintln!("At least one strategy succeeded — copy the winning line into");
        eprintln!("~/.claude/…/memory/wasi_nn_tvm_native_block.md and update the");
        eprintln!("`try_load` implementation in inflect-tvm-kernel/src/tvm.rs");
        eprintln!("to use those flags.");
        ExitCode::SUCCESS
    } else {
        eprintln!();
        eprintln!("Every strategy failed — this reproduces the known macOS block.");
        eprintln!("Next diagnostic step per docs/wasi-nn-tvm-native-block.md:");
        eprintln!("  1. lldb -- cognition-tvm-dlopen-probe <module.so>");
        eprintln!("     (b) dlopen  → run  → inspect flags + errno");
        eprintln!("  2. otool -L <module.so> to compare required dylibs against");
        eprintln!("     what libtvm_runtime.dylib actually exports.");
        eprintln!("  3. Try on Linux: same module + same env-vars → expect success");
        eprintln!("     (validates hypothesis #3 in the docs, macOS-namespace-quirk).");
        ExitCode::from(1)
    }
}

fn try_default(path: &Path) -> Result<(), String> {
    // Safety: dynamic library loading is inherently unsafe wrt
    // initializers running; probe accepts that risk deliberately.
    let result = unsafe { libloading::Library::new(path) };
    result.map(|_| ()).map_err(|e| format!("{e}"))
}

#[cfg(unix)]
mod unix_flags {
    use libloading::os::unix::{RTLD_GLOBAL, RTLD_LAZY, RTLD_NOW};
    pub const LAZY: i32 = RTLD_LAZY;
    pub const NOW: i32 = RTLD_NOW;
    pub const LAZY_GLOBAL: i32 = RTLD_LAZY | RTLD_GLOBAL;
    pub const NOW_GLOBAL: i32 = RTLD_NOW | RTLD_GLOBAL;
}

#[cfg(unix)]
fn try_unix(path: &Path, flags: i32) -> Result<(), String> {
    use libloading::os::unix::Library as UnixLib;
    // Safety: same as try_default.
    let result = unsafe { UnixLib::open(Some(path), flags) };
    result.map(|_| ()).map_err(|e| format!("{e}"))
}
