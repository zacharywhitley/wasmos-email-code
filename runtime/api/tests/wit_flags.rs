//! Integration tests for `#[derive(WitFlags)]` — the WIT
//! `flags` type ↔ Rust struct with all-bool fields bridge.

use wasmos_runtime_api::{Value, WitBridge, WitFlags, WitRecord};

// ─── Derive shape tests ──────────────────────────────────────

#[derive(Debug, Default, PartialEq, WitFlags)]
struct FileMode {
    read: bool,
    write: bool,
    execute: bool,
    #[wit_flag("shared-lock")]
    shared: bool,
}

#[test]
fn all_false_emits_empty_flags() {
    let m = FileMode::default();
    assert_eq!(m.to_value(), Value::Flags(vec![]));
}

#[test]
fn every_true_emits_all_flag_names_in_declaration_order() {
    let m = FileMode {
        read: true,
        write: true,
        execute: true,
        shared: true,
    };
    assert_eq!(
        m.to_value(),
        Value::Flags(vec![
            "read".into(),
            "write".into(),
            "execute".into(),
            "shared-lock".into(),
        ])
    );
}

#[test]
fn partial_set_only_emits_the_true_names() {
    let m = FileMode {
        read: true,
        write: false,
        execute: true,
        shared: false,
    };
    assert_eq!(
        m.to_value(),
        Value::Flags(vec!["read".into(), "execute".into()])
    );
}

#[test]
fn explicit_wit_flag_override_wins() {
    let m = FileMode {
        read: false,
        write: false,
        execute: false,
        shared: true,
    };
    let Value::Flags(names) = m.to_value() else {
        panic!()
    };
    assert_eq!(names, vec!["shared-lock".to_string()]);
    // Default kebab form ("shared") is NOT emitted.
    assert!(!names.contains(&"shared".to_string()));
}

#[test]
fn snake_case_field_kebabs_on_wire() {
    #[derive(Debug, Default, WitFlags)]
    struct Modes {
        can_read: bool,
        can_write: bool,
    }
    let m = Modes {
        can_read: true,
        can_write: true,
    };
    assert_eq!(
        m.to_value(),
        Value::Flags(vec!["can-read".into(), "can-write".into()])
    );
}

// ─── from_value round-trip ───────────────────────────────────

#[test]
fn from_value_flips_matching_fields_true() {
    let v = Value::Flags(vec!["read".into(), "execute".into()]);
    let m = FileMode::from_value(v).unwrap();
    assert_eq!(
        m,
        FileMode {
            read: true,
            write: false,
            execute: true,
            shared: false
        }
    );
}

#[test]
fn from_value_empty_gives_default() {
    let v = Value::Flags(vec![]);
    let m = FileMode::from_value(v).unwrap();
    assert_eq!(m, FileMode::default());
}

#[test]
fn from_value_all_flags_set_gives_all_true() {
    let v = Value::Flags(vec![
        "read".into(),
        "write".into(),
        "execute".into(),
        "shared-lock".into(),
    ]);
    let m = FileMode::from_value(v).unwrap();
    assert_eq!(
        m,
        FileMode {
            read: true,
            write: true,
            execute: true,
            shared: true
        }
    );
}

#[test]
fn from_value_wire_order_ignored_because_flags_are_a_set() {
    // Same result regardless of the input list order.
    let v = Value::Flags(vec!["execute".into(), "read".into()]);
    let m = FileMode::from_value(v).unwrap();
    assert_eq!(
        m,
        FileMode {
            read: true,
            write: false,
            execute: true,
            shared: false
        }
    );
}

#[test]
fn from_value_duplicate_wire_flag_still_lifts_cleanly() {
    // Wire duplicates are the caller's fault; the derive is
    // idempotent — setting a bool to true twice is a no-op.
    let v = Value::Flags(vec!["read".into(), "read".into()]);
    let m = FileMode::from_value(v).unwrap();
    assert!(m.read);
    assert!(!m.write);
}

// ─── Error paths ─────────────────────────────────────────────

#[test]
fn from_value_wrong_outer_variant_errors_naming_type() {
    let e = FileMode::from_value(Value::U32(1)).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("FileMode"), "err missing type: {msg}");
    assert!(msg.contains("Value::Flags"), "err missing expected: {msg}");
}

#[test]
fn from_value_unknown_flag_errors_naming_expected_set() {
    let v = Value::Flags(vec!["read".into(), "unknown-flag".into()]);
    let e = FileMode::from_value(v).unwrap_err();
    let msg = e.to_string();
    assert!(msg.contains("unknown-flag"), "err missing offending: {msg}");
    // Expected set should list at least a few known names.
    assert!(msg.contains("read"), "err missing expected set: {msg}");
    assert!(
        msg.contains("shared-lock"),
        "err missing expected set: {msg}"
    );
}

// ─── Composition inside WitRecord ────────────────────────────

#[derive(Debug, Default, PartialEq, WitRecord)]
struct FileEntry {
    name: String,
    mode: FileMode,
}

#[test]
fn wit_flags_composes_inside_wit_record() {
    let e = FileEntry {
        name: "foo.txt".into(),
        mode: FileMode {
            read: true,
            write: true,
            execute: false,
            shared: false,
        },
    };
    let v = e.to_value();
    let Value::Record(pairs) = &v else {
        panic!("expected Record")
    };
    let mode_v = &pairs.iter().find(|(n, _)| n == "mode").unwrap().1;
    assert_eq!(mode_v, &Value::Flags(vec!["read".into(), "write".into()]));
    let lifted = FileEntry::from_value(v).unwrap();
    assert_eq!(lifted, e);
}
