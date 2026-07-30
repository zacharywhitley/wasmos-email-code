// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 4b — wasip2 end-to-end demo. See
// docs/milestone-4b-wasip2-tcp-interop.md for the design record and run
// instructions.

// The real payload lives behind a wasip2 target-gate: on any other target
// the binary is a stub that prints a friendly message and exits. This
// matches the M2d shape (`zenoh-wasm-link-wasi-tcp` is empty on non-wasip2
// targets) and lets `cargo build --workspace` on native succeed if this
// crate is ever folded into `[workspace.members]` (it currently is not —
// see `Cargo.toml` header for the workspace.exclude reasoning).

#[cfg(all(
    feature = "wasip2",
    target_family = "wasm",
    target_os = "wasi"
))]
mod portable_link;

#[cfg(all(
    feature = "wasip2",
    target_family = "wasm",
    target_os = "wasi"
))]
mod wasip2_main;

#[cfg(not(all(
    feature = "wasip2",
    target_family = "wasm",
    target_os = "wasi"
)))]
fn main() {
    // Empty native stub. Real demo runs on wasm32-wasip2 only. See
    // Cargo.toml + docs/milestone-4b-wasip2-tcp-interop.md for how to
    // build and run it.
    eprintln!(
        "zenoh-wasm-m4b-demo: this binary is a wasip2-only end-to-end demo. \
         Build with `--target wasm32-wasip2` and run under wasmtime; see \
         docs/milestone-4b-wasip2-tcp-interop.md."
    );
}

// On wasip2, wasip2_main::main is our entry point. Cargo binary crates
// expect a `fn main()` at the crate root, so we shell out to the module
// unconditionally under the wasip2 cfg.
#[cfg(all(
    feature = "wasip2",
    target_family = "wasm",
    target_os = "wasi"
))]
fn main() {
    wasip2_main::main();
}
