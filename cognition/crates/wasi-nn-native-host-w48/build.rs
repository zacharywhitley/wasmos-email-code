//! Backend-registration link discipline is owned by
//! `executorch-runtime-native/build.rs` — as of the 2026-08-27 port
//! of `executorch-bench-native`'s discipline into runtime-native
//! (see `docs/host-executorch-runtime-plan.md` §7 item 4/5), this
//! binary crate inherits every `rustc-link-*` directive it needs
//! transitively through the runtime-native dep.
//!
//! Duplicating the link discipline here (as this file did previously)
//! adds the XNNPACK / CoreML backend archives to the link line
//! TWICE, producing 268 duplicate symbol errors under the ld64
//! macOS linker.
//!
//! Left as an intentional no-op — no build steps required for the
//! binary itself.

fn main() {
    // Keep the invalidation triggers so cargo notices when the
    // shared env vars change and rebuilds transitively. The
    // effective link discipline still lives in runtime-native.
    println!("cargo::rerun-if-env-changed=EXECUTORCH_RS_EXECUTORCH_LIB_DIR");
    println!("cargo::rerun-if-env-changed=EXECUTORCH_RS_LINK");
}
