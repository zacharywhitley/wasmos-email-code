//! Parity guard between `wit/vision.wit` and the Rust type
//! surface in `src/*.rs`.
//!
//! The guard is deliberately shallow — it verifies the WIT file
//! declares the expected package + interface names and lists
//! every record / enum the crate ships.  It does NOT type-check
//! the field lists field-by-field (WIT and Rust field names
//! differ in case), so a mismatch on nested field shapes would
//! slip through.  A deeper structural check would need a WIT
//! parser dependency; the shallow guard keeps churn low.
//!
//! What this catches:
//!
//! - A new Rust type without a matching WIT record.
//! - A renamed / removed WIT type without an updated Rust
//!   surface.
//! - Drift in the package or interface identifiers between the
//!   Rust `PACKAGE` / `INTERFACE` constants and the WIT header.

use cognition_vision::{INTERFACE, PACKAGE};

fn wit_source() -> String {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/wit/vision.wit");
    std::fs::read_to_string(path).expect("wit/vision.wit must be readable")
}

fn read_wit(name: &str) -> String {
    let path = format!("{}/wit/{}.wit", env!("CARGO_MANIFEST_DIR"), name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("wit/{name}.wit must be readable"))
}

#[test]
fn wit_declares_the_advertised_package() {
    let src = wit_source();
    let needle = format!("package {PACKAGE}");
    assert!(
        src.contains(&needle),
        "wit/vision.wit missing `package {PACKAGE}` (found package header \
         didn't match the Rust PACKAGE constant)",
    );
}

#[test]
fn wit_declares_the_advertised_interface() {
    let src = wit_source();
    let needle = format!("interface {INTERFACE} {{");
    assert!(
        src.contains(&needle),
        "wit/vision.wit missing `interface {INTERFACE} {{` header",
    );
}

/// Every record / enum the Rust surface ships must appear as a
/// declared type inside the WIT interface.
#[test]
fn wit_lists_every_ruststamped_type() {
    let src = wit_source();
    let expected = [
        ("enum",   "pixel-format"),
        ("record", "image"),
        ("record", "bounding-box"),
        ("record", "detection"),
        ("record", "detection-list"),
        ("record", "landmark"),
        ("record", "landmark-list"),
        ("record", "classification"),
        ("record", "classification-list"),
    ];
    let mut missing = Vec::new();
    for (kind, name) in expected {
        let needle = format!("{kind} {name} {{");
        if !src.contains(&needle) {
            missing.push(needle);
        }
    }
    assert!(
        missing.is_empty(),
        "wit/vision.wit missing these declarations: {missing:?}",
    );
}

/// Every §17 task-interface WIT file must declare the same
/// package (they extend the shared cognition-vision package) and
/// must declare exactly the expected task interface.
#[test]
fn task_interface_wit_files_declare_expected_interfaces() {
    let cases = [
        ("classify", "classify", "classify: func"),
        ("detect", "detect", "detect: func"),
        ("segment", "segment", "segment: func"),
        ("pose", "pose", "estimate: func"),
        ("landmarks", "landmarks", "detect: func"),
    ];
    for (file, interface, verb) in cases {
        let src = read_wit(file);
        let pkg_line = format!("package {PACKAGE}");
        assert!(
            src.contains(&pkg_line),
            "wit/{file}.wit must declare `{pkg_line}`",
        );
        let iface_line = format!("interface {interface} {{");
        assert!(
            src.contains(&iface_line),
            "wit/{file}.wit must declare `{iface_line}`",
        );
        assert!(
            src.contains(verb),
            "wit/{file}.wit must declare the task verb: `{verb}`",
        );
    }
}

/// Every task-interface WIT must `use types.{...}` — the shared
/// vision.wit is the source of truth for the record + enum types
/// each task interface consumes.
#[test]
fn task_interfaces_import_shared_types() {
    for file in ["classify", "detect", "segment", "pose", "landmarks"] {
        let src = read_wit(file);
        assert!(
            src.contains("use types."),
            "wit/{file}.wit must import from the shared `types` interface via `use types.{{...}}`",
        );
    }
}

/// The `type_tag()` helpers under `feature = "pipeline-types"`
/// stamp TypeTag values whose `package` matches the constant.
/// Verifying the constants agree with the WIT header keeps the
/// three tiers (WIT file, Rust constants, TypeTag helpers) in
/// sync.
#[test]
fn package_and_interface_constants_are_wit_wellformed() {
    // WIT package identifier: namespace:name@version
    let colon = PACKAGE.find(':').expect("PACKAGE must contain a namespace colon");
    let at = PACKAGE.rfind('@').expect("PACKAGE must contain a version tag");
    assert!(
        colon < at,
        "PACKAGE '{PACKAGE}' must have namespace:name@version shape (colon before @)",
    );
    assert!(!INTERFACE.is_empty(), "INTERFACE constant must not be empty");
    assert!(
        !INTERFACE.contains(char::is_whitespace),
        "INTERFACE '{INTERFACE}' must not contain whitespace",
    );
}
