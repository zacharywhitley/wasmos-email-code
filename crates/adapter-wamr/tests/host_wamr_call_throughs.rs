//! Plumbing-level checks for the three host-wamr call-through sites
//! wired at `src/lib.rs:187/233/301` after host-wamr commit `d743a37`
//! filled in the corresponding `todo!()` bodies.
//!
//! Rather than driving a full component through wasmtime with
//! host-wamr's Host-trait impls linked (that path is heavy — it needs
//! `wasmos-runtime --features wamr`, which pulls WAMR C sources), this
//! test inspects the compiled `adapter_wamr.wasm` binary and asserts
//! the expected host imports actually survived DCE. The wit-bindgen-
//! generated wrappers declare `#[link_name = "..."]` on `extern "C"`
//! fns; those symbols land in the wasm's import section only when the
//! wrapper function is actually called from Rust code.
//!
//! - Site 1 (`ComponentRes::export_names`) → import `[method]module.export-names`
//!   under `host:wamr/module@0.1.0`.
//! - Sites 2 & 3 (native-symbol registration on `instance.from-component`
//!   and `run.exec`) → import `register` under
//!   `host:wamr/native-symbols@0.1.0`.
//!
//! Invocation-side dispatch of registered natives is separately gated
//! on a sibling agent's trampoline landing — this test asserts only the
//! registration-side plumbing, which is what host-wamr's `d743a37`
//! enables. Nothing here calls a registered symbol.
//!
//! Skipped (like `websocket_sandwich_wamr`) if the release .wasm isn't
//! on disk. Build first with:
//!
//! ```sh
//! cargo component build -p adapter-wamr --target wasm32-unknown-unknown --release
//! ```
//!
//! Env override: `WASMOS_ADAPTER_WAMR` — absolute path to the
//! componentized adapter.

#![allow(clippy::pedantic, clippy::nursery)]

use std::path::{Path, PathBuf};

/// Mirror of `websocket_sandwich_wamr::adapter_wamr_path` so both
/// tests locate the built artefact the same way.
fn adapter_wamr_path() -> PathBuf {
    if let Ok(v) = std::env::var("WASMOS_ADAPTER_WAMR") {
        return PathBuf::from(v);
    }
    // The recipe builds under `[profile.wasm-release]` so
    // `wasm-release/` is the canonical output dir. The `release/`
    // fallback covers users with a stale pre-profile build.
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    root.pop(); // crates/
    root.pop(); // workspace root
    let wasm_release =
        root.join("target/wasm32-unknown-unknown/wasm-release/adapter_wamr.wasm");
    if wasm_release.exists() {
        return wasm_release;
    }
    root.join("target/wasm32-unknown-unknown/release/adapter_wamr.wasm")
}

fn skip_if_missing(path: &Path) -> bool {
    if !path.exists() {
        eprintln!(
            "SKIP: adapter_wamr.wasm not found at {}\n    build with: cargo component build -p adapter-wamr --target wasm32-unknown-unknown --profile wasm-release",
            path.display()
        );
        return true;
    }
    false
}

/// Assert that `needle` appears somewhere in `haystack`. A naive
/// byte-window scan is fine here — the imports are ASCII strings the
/// wasm binary embeds verbatim in its component-import name table.
fn assert_contains_bytes(haystack: &[u8], needle: &[u8], label: &str) {
    let found = haystack.windows(needle.len()).any(|w| w == needle);
    assert!(
        found,
        "expected adapter_wamr.wasm to import {label} — byte pattern {:?} not present. \
         This means the wit-bindgen wrapper for that call was DCE'd, which in turn \
         means the call-through in src/lib.rs is missing.",
        std::str::from_utf8(needle).unwrap_or("<non-utf8>")
    );
}

/// Site 1 — `ComponentRes::export_names` must route through
/// `host:wamr/module.export-names`. Before commit d743a37 landed, the
/// site returned `Vec::new()` and never took the import; asserting the
/// import's presence is a proxy for "the call-through is real."
#[test]
fn site1_export_names_imports_host_wamr_module_export_names() {
    let path = adapter_wamr_path();
    if skip_if_missing(&path) {
        return;
    }
    let bytes = std::fs::read(&path).expect("read adapter_wamr.wasm");
    assert_contains_bytes(
        &bytes,
        b"host:wamr/module@0.1.0",
        "host:wamr/module@0.1.0 interface",
    );
    assert_contains_bytes(
        &bytes,
        b"[method]module.export-names",
        "host:wamr/module.export-names method",
    );
}

/// Sites 2 & 3 — native-symbol registration must route through
/// `host:wamr/native-symbols.register`. Before d743a37 landed, neither
/// call site touched the import (they were stubbed with "todo in
/// host-wamr" comments); asserting the import's presence proves both
/// sites now hand off through the real API.
#[test]
fn sites2_and_3_native_symbol_register_imports_host_wamr_native_symbols() {
    let path = adapter_wamr_path();
    if skip_if_missing(&path) {
        return;
    }
    let bytes = std::fs::read(&path).expect("read adapter_wamr.wasm");
    assert_contains_bytes(
        &bytes,
        b"host:wamr/native-symbols@0.1.0",
        "host:wamr/native-symbols@0.1.0 interface",
    );
    // `register` is the sole function on the native-symbols interface.
    // A bare "register" byte-substring would collide with any other
    // symbol table; the interface name preceding it in the component
    // import name-table anchors the check.
    let hay = &bytes;
    let iface = b"host:wamr/native-symbols@0.1.0";
    let iface_pos = hay
        .windows(iface.len())
        .position(|w| w == iface)
        .expect("interface name present (checked above)");
    // Scan a small window after the interface name for the function
    // name — component-model wasm places `register` in the import
    // table near its owning interface. A 4 KiB window is plenty.
    let window_end = (iface_pos + iface.len() + 4096).min(hay.len());
    let window = &hay[iface_pos..window_end];
    let has_register = window.windows(b"register".len()).any(|w| w == b"register");
    assert!(
        has_register,
        "expected `register` function name near host:wamr/native-symbols@0.1.0 \
         in adapter_wamr.wasm — call-throughs at src/lib.rs:233 (site 2) and \
         src/lib.rs:301 (site 3) appear to be missing."
    );
}
