//! Tests that wasmtime's component loader reads the guest's
//! declared `wasmos:email/*` imports.

use std::path::PathBuf;

use wasmos_email_guest_host::inspect_imports;

fn component_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("wasmos-email-component-indexer")
        .join("guest")
        .join("target")
        .join("wasm32-wasip2")
        .join("release")
        .join("wasmos-email-guest-reference.wasm")
}

#[test]
fn wasmtime_enumerates_email_imports() {
    let path = component_path();
    if !path.exists() {
        eprintln!(
            "[guest-host] component not built, skipping. build with:\n\
             cargo build --target wasm32-wasip2 --release \\\n\
             --manifest-path {:?}",
            path.parent().and_then(|p| p.parent()).and_then(|p| p.parent())
        );
        return;
    }
    let imports = inspect_imports(&path).expect("inspect");
    // Every email interface the guest imports must be enumerated
    // by wasmtime's component loader.
    for expected in [
        "wasmos:email/types@0.1.0",
        "wasmos:email/mailboxes@0.1.0",
        "wasmos:email/events@0.1.0",
    ] {
        assert!(
            imports.imports(expected),
            "wasmtime did not enumerate {}; found: {:?}",
            expected,
            imports.interfaces
        );
    }
    // Plus the implicit wasi interfaces come from the Rust std's
    // use of wasi:cli/stdout etc. Confirm at least one wasi import.
    assert!(
        imports
            .interfaces
            .iter()
            .any(|s| s.starts_with("wasi:")),
        "no wasi imports found in {:?}",
        imports.interfaces
    );
}
