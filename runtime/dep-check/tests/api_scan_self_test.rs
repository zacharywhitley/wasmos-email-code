//! Self-tests for the API scanner — writes small deliberately-
//! leaking sources to a tempdir, runs the scanner, and asserts it
//! catches the leaks. Guards against the scanner silently missing a
//! new syn variant that emerges in a future release.

use std::fs;
use std::io::Write;

use wasmos_runtime_dep_check::api_scan::{scan_pub_leaks, scan_pub_wasmtime_types};

/// Small helper: write `content` to a `.rs` file in a fresh tempdir
/// and return the src dir path so the scanner can walk it.
fn make_src(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    for (name, content) in files {
        let mut f = fs::File::create(src.join(name)).expect("create file");
        f.write_all(content.as_bytes()).expect("write file");
    }
    dir
}

#[test]
fn catches_wasmtime_in_pub_fn_return() {
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub fn engine() -> &'static wasmtime::Engine { todo!() }
        "#,
    )]);
    let violations = scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert_eq!(violations.len(), 1);
    assert!(violations[0].item.contains("pub fn engine"));
    assert!(violations[0].path.contains("wasmtime"));
}

#[test]
fn catches_wasmtime_in_pub_struct_field() {
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub struct Runtime {
                pub engine: wasmtime::Engine,
            }
        "#,
    )]);
    let violations = scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert_eq!(violations.len(), 1);
    assert!(violations[0].item.contains("pub struct Runtime"));
}

#[test]
fn ignores_wasmtime_in_private_field() {
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub struct Runtime {
                engine: wasmtime::Engine,
            }
        "#,
    )]);
    let violations = scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert!(
        violations.is_empty(),
        "private field should not be reported"
    );
}

#[test]
fn ignores_wasmtime_in_pub_fn_body() {
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub fn make() -> u32 {
                let _e = wasmtime::Engine::default();
                42
            }
        "#,
    )]);
    let violations = scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert!(
        violations.is_empty(),
        "wasmtime in fn body should not be reported"
    );
}

#[test]
fn catches_pub_use_of_wasmtime() {
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub use wasmtime::Engine;
        "#,
    )]);
    let violations = scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert_eq!(violations.len(), 1);
    assert!(violations[0].item.contains("pub use"));
}

#[test]
fn catches_wasmtime_wasi() {
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub fn ctx() -> wasmtime_wasi::WasiCtx { todo!() }
        "#,
    )]);
    let violations = scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert_eq!(violations.len(), 1);
    assert!(violations[0].path.contains("wasmtime_wasi"));
}

#[test]
fn catches_wasmtime_in_nested_pub_module() {
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub mod inner {
                pub fn leak() -> wasmtime::Engine { todo!() }
            }
        "#,
    )]);
    let violations = scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert_eq!(violations.len(), 1);
    assert!(violations[0].item.contains("pub fn leak"));
}

#[test]
fn walks_subdirectories_of_src() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    let inner = src.join("inner");
    fs::create_dir_all(&inner).expect("mkdir inner");
    fs::write(
        inner.join("mod.rs"),
        "pub fn leak() -> wasmtime::Engine { todo!() }",
    )
    .expect("write");
    fs::write(src.join("lib.rs"), "pub mod inner;").expect("write lib.rs");

    let violations = scan_pub_wasmtime_types(&src).expect("scan");
    assert_eq!(violations.len(), 1);
}

#[test]
fn skips_tests_and_examples_dirs_at_crate_root() {
    // If dep-check itself were scanned pointing at the crate root
    // (not src/), its own tests/ folder would trigger noise. Verify
    // the skip rule works.
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    fs::create_dir_all(&src).expect("mkdir src");
    fs::create_dir_all(src.join("tests")).expect("mkdir src/tests");
    fs::write(
        src.join("tests").join("leaky.rs"),
        "pub fn leak() -> wasmtime::Engine { todo!() }",
    )
    .expect("write");

    let violations = scan_pub_wasmtime_types(&src).expect("scan");
    assert!(violations.is_empty(), "src/tests/ should be skipped");
}

// ---------------------------------------------------------------------------
// Generalisation coverage — `scan_pub_leaks` with an arbitrary forbidden
// list, exercising the WAMR-adapter shape flagged by the Phase 6.11 recon.
// ---------------------------------------------------------------------------

#[test]
fn generalised_scan_catches_configured_prefix_only() {
    let dir = make_src(&[(
        "lib.rs",
        r#"
            // Hypothetical WAMR adapter pub API that leaks a WAMR
            // type and (correctly) uses wasmtime nowhere.
            pub fn engine() -> &'static wamr_rust_sdk::runtime::Runtime { todo!() }
        "#,
    )]);
    // A scan for wasmtime finds nothing — the source deliberately
    // has no wasmtime reference.
    let wasmtime_violations = scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert!(
        wasmtime_violations.is_empty(),
        "wasmtime scan should ignore wamr_rust_sdk"
    );
    // A scan for wamr_rust_sdk catches the leak.
    let wamr_violations =
        scan_pub_leaks(&dir.path().join("src"), &["wamr_rust_sdk"]).expect("scan");
    assert_eq!(
        wamr_violations.len(),
        1,
        "one leak expected: {wamr_violations:?}"
    );
    assert!(wamr_violations[0].item.contains("pub fn engine"));
    assert!(wamr_violations[0].path.contains("wamr_rust_sdk"));
}

#[test]
fn generalised_scan_pub_use_matches_forbidden_prefix() {
    // Also confirms the `pub use` branch (not just type paths)
    // honours the forbidden list.
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub use wamr_rust_sdk::runtime::Runtime;
        "#,
    )]);
    let violations = scan_pub_leaks(&dir.path().join("src"), &["wamr_rust_sdk"]).expect("scan");
    assert_eq!(
        violations.len(),
        1,
        "pub use should be caught: {violations:?}"
    );
    assert!(violations[0].item.contains("pub use wamr_rust_sdk"));
}

#[test]
fn generalised_scan_accepts_multiple_prefixes() {
    // Two forbidden prefixes; the scan reports leaks for either.
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub fn a() -> wamr_rust_sdk::Foo { todo!() }
            pub fn b() -> other_forbidden::Bar { todo!() }
            pub fn c() -> tokio::task::JoinHandle<()> { todo!() }
        "#,
    )]);
    let violations = scan_pub_leaks(
        &dir.path().join("src"),
        &["wamr_rust_sdk", "other_forbidden"],
    )
    .expect("scan");
    assert_eq!(
        violations.len(),
        2,
        "two leaks expected; tokio allowed: {violations:?}"
    );
    let items: Vec<_> = violations.iter().map(|v| v.item.as_str()).collect();
    assert!(items.iter().any(|i| i.contains("pub fn a")));
    assert!(items.iter().any(|i| i.contains("pub fn b")));
    assert!(
        !items.iter().any(|i| i.contains("pub fn c")),
        "tokio should be untouched"
    );
}
