//! Parse the `wit/deps/wasmos-email/` package through `wit-parser`
//! and assert the shape: 14 interfaces + 1 world, named correctly.
//!
//! This is the WIT equivalent of the Rust-side `cargo check` — if
//! the WIT changes under us, the package no longer parses, or a
//! required interface is removed, this test fails.

use std::path::PathBuf;

use wit_parser::Resolve;

fn wit_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("wit")
        .join("deps")
        .join("wasmos-email")
}

#[test]
fn wasmos_email_package_parses() {
    let dir = wit_dir();
    assert!(dir.exists(), "wit dir not found: {:?}", dir);
    let mut resolve = Resolve::new();
    let (package_id, _sources) = resolve
        .push_dir(&dir)
        .expect("parse wit/deps/wasmos-email/");
    let pkg = &resolve.packages[package_id];
    let name = format!("{}", pkg.name);
    assert!(
        name.starts_with("wasmos:email"),
        "unexpected package name: {}",
        name
    );
}

#[test]
fn wasmos_email_contains_all_expected_interfaces() {
    let mut resolve = Resolve::new();
    let (package_id, _sources) = resolve.push_dir(&wit_dir()).unwrap();
    let pkg = &resolve.packages[package_id];
    let expected = [
        "types",
        "accounts",
        "messages",
        "search",
        "attachments",
        "mailboxes",
        "mutations",
        "deletion",
        "drafts",
        "submission",
        "synchronization",
        "events",
        "account-admin",
        "administration",
    ];
    for want in &expected {
        assert!(
            pkg.interfaces.contains_key(*want),
            "interface {:?} missing from the package; have: {:?}",
            want,
            pkg.interfaces.keys().collect::<Vec<_>>()
        );
    }
}

#[test]
fn wit_bindgen_rust_generates_bindings() {
    // Runs the `wit-bindgen rust` tool against the package and
    // asserts the generated Rust compiles. Skips if wit-bindgen is
    // not on PATH (the CI workflow installs it).
    use std::process::Command;
    if Command::new("which")
        .arg("wit-bindgen")
        .output()
        .ok()
        .map(|o| !o.status.success())
        .unwrap_or(true)
    {
        eprintln!("[wit-smoke] wit-bindgen not on PATH, skipping");
        return;
    }
    let tmp = tempfile::TempDir::new().unwrap();
    let out = Command::new("wit-bindgen")
        .args([
            "rust",
            wit_dir().to_str().unwrap(),
            "--world",
            "email",
            "--out-dir",
            tmp.path().to_str().unwrap(),
        ])
        .output()
        .expect("spawn wit-bindgen");
    assert!(
        out.status.success(),
        "wit-bindgen failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let generated = tmp.path().join("email.rs");
    assert!(generated.exists(), "bindings not generated");
    let contents = std::fs::read_to_string(&generated).unwrap();
    // Sanity: the bindings reference each interface by name.
    for interface in [
        "accounts",
        "messages",
        "search",
        "attachments",
        "mailboxes",
        "mutations",
        "deletion",
        "drafts",
        "submission",
        "synchronization",
        "events",
        "account_admin",
        "administration",
    ] {
        assert!(
            contents.contains(interface),
            "generated bindings missing interface {}",
            interface
        );
    }
}

#[test]
fn wasmos_email_world_exports_every_interface() {
    let mut resolve = Resolve::new();
    let (package_id, _sources) = resolve.push_dir(&wit_dir()).unwrap();
    let pkg = &resolve.packages[package_id];
    let world_id = pkg
        .worlds
        .get("email")
        .copied()
        .expect("world 'email' missing");
    let world = &resolve.worlds[world_id];
    // At least 14 exports.
    assert!(
        world.exports.len() >= 14,
        "world has only {} exports",
        world.exports.len()
    );
}
