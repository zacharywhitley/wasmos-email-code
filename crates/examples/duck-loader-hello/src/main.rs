//! Toy wasip2 guest that calls
//! `webmachine:duckdb/extension-loader.load(<name>)` once, invokes
//! `dispatch("hello", b"world")` on the returned resource handle,
//! and prints the round-tripped fields to stdout.  Phase 4 Option B
//! Phase 2's proof that the extension-loader WIT boundary carries
//! a resource handle end to end.
//!
//! Env-vars the runtime hands the guest:
//!
//! * `EXT_NAME`  — name to `LOAD` (argument to
//!   `extension-loader.load`).  Defaults to "aba".
//! * `EXT_ARGS`  — bytes (utf-8 string) to hand to
//!   `dispatch("hello", ...)`.  The Phase 2 host echoes them back.
//!   Defaults to "world".
//!
//! Exit codes (test greps on these):
//!
//! * `0` — happy path; stdout carries `loaded-name`, `loaded-digest`,
//!   `dispatch-result` lines.
//! * `1` — any error branch (load-error OR dispatch-error).  The
//!   test disambiguates by looking at the stdout tag —
//!   `loader-error-kind=...` for a load-error,
//!   `dispatch-error-kind=...` for a dispatch-error.  The `1`
//!   uniformity is a wasip2 std pinning: `std::process::exit(n)`
//!   for n != 0 lowers to `wasi:cli/run.run() -> Err(())`, which
//!   the runtime captures as exit code 1 verbatim.  Distinct exit
//!   codes would require a `wasi:cli/exit.exit-with-code(n)` call
//!   directly, which the toy guest deliberately does not do.
//!
//! Stdout format on the happy path:
//!
//! ```text
//!   loaded-name=<name>
//!   loaded-digest=<sha256:hex>
//!   dispatch-result=<utf-8-lossy>
//! ```
//!
//! Note the `wit_bindgen::generate!` macro produces `extern "C"`
//! import stubs that are only wired for `wasm32-*` targets — on a
//! host build it falls through to `unreachable!()`.  `main()` is
//! never invoked on the host — the runtime crate's `build.rs`
//! rebuilds this crate for `wasm32-wasip2` and hands the resulting
//! component to wasmtime.

mod bindings {
    // Path is resolved relative to this Cargo.toml.  From
    // `crates/examples/duck-loader-hello/` the workspace-top-level
    // `wit/duck-loader-pathfinder/` is three parents + one child
    // down.  Points at the subdirectory (not the top-level `wit/`)
    // because wit-parser treats each directory as a single package
    // — the top-level `wit/` has peer files declaring several
    // different packages.
    wit_bindgen::generate!({
        path: "../../../wit/duck-loader-pathfinder",
        world: "duck-loader-pathfinder",
        generate_all,
    });
}

use bindings::webmachine::duckdb::extension_loader as loader;

fn getenv(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn loader_error_kind(e: loader::LoaderError) -> &'static str {
    match e {
        loader::LoaderError::UnknownExtension => "unknown-extension",
        loader::LoaderError::BlobNotCached => "blob-not-cached",
        loader::LoaderError::InstantiateFailed => "instantiate-failed",
        loader::LoaderError::ContractMismatch => "contract-mismatch",
        loader::LoaderError::CallbackTrapped => "callback-trapped",
        loader::LoaderError::PolicyDenied => "policy-denied",
    }
}

fn main() {
    let ext_name = getenv("EXT_NAME", "aba");
    let ext_args = getenv("EXT_ARGS", "world");

    // 1. `load()` — the LOAD side of the proof.
    let loaded = match loader::load(&ext_name) {
        Ok(l) => l,
        Err(e) => {
            let kind = loader_error_kind(e);
            println!("loader-error-kind={}", kind);
            // wasip2 std collapses every non-zero exit(n) to
            // wasi:cli/run.run() -> Err(()) which the host captures
            // as `1`.  The test distinguishes load-error from
            // dispatch-error via the stdout tag, not the exit code.
            std::process::exit(1);
        }
    };

    // 2. Pull the audit-trail fields off the resource handle.
    //    These prove the guest can observe the host-side catalog
    //    lookup results — the LOAD boundary is honest.
    let name = loaded.name();
    let digest = loaded.digest();

    // 3. `dispatch()` — the round-trip side of the proof.
    //    Phase 2's host impl echoes `args` back; the guest prints
    //    the utf-8-lossy decoding.  A follow-up phase will replace
    //    the echo with real register-* callback dispatch and this
    //    guest will be updated to send/receive the DuckDB-native
    //    payload shape.
    match loaded.dispatch("hello", ext_args.as_bytes()) {
        Ok(bytes) => {
            println!("loaded-name={}", name);
            println!("loaded-digest={}", digest);
            println!("dispatch-result={}", String::from_utf8_lossy(&bytes));
        }
        Err(e) => {
            let kind = loader_error_kind(e);
            println!("dispatch-error-kind={}", kind);
            std::process::exit(1);
        }
    }
}
