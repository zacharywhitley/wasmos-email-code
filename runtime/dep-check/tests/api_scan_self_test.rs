//! Self-tests for the API scanner — writes small deliberately-
//! leaking sources to a tempdir, runs the scanner, and asserts it
//! catches the leaks. Guards against the scanner silently missing a
//! new syn variant that emerges in a future release.

use std::fs;
use std::io::Write;

use wasmos_runtime_dep_check::api_scan::scan_pub_wasmtime_types;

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
    let violations =
        scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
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
    let violations =
        scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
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
    let violations =
        scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert!(violations.is_empty(), "private field should not be reported");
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
    let violations =
        scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert!(violations.is_empty(), "wasmtime in fn body should not be reported");
}

#[test]
fn catches_pub_use_of_wasmtime() {
    let dir = make_src(&[(
        "lib.rs",
        r#"
            pub use wasmtime::Engine;
        "#,
    )]);
    let violations =
        scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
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
    let violations =
        scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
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
    let violations =
        scan_pub_wasmtime_types(&dir.path().join("src")).expect("scan");
    assert_eq!(violations.len(), 1);
    assert!(violations[0].item.contains("pub fn leak"));
}

#[test]
fn walks_subdirectories_of_src() {
    let dir = tempfile::tempdir().expect("tempdir");
    let src = dir.path().join("src");
    let inner = src.join("inner");
    fs::create_dir_all(&inner).expect("mkdir inner");
    fs::write(inner.join("mod.rs"), "pub fn leak() -> wasmtime::Engine { todo!() }")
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
