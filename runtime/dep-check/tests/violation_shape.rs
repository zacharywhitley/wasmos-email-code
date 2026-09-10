//! Unit tests for the [`Violation`] type. These do not run against
//! the real workspace — they construct violations by hand to prove
//! both directions of drift render correctly.

use std::collections::{BTreeMap, BTreeSet};

use wasmos_runtime_dep_check::Violation;

#[test]
fn clean_violation_is_recognised() {
    let violation = Violation {
        unexpected: BTreeMap::new(),
        obsolete_exceptions: BTreeSet::new(),
    };
    assert!(violation.is_clean());
    // Display renders nothing when clean.
    assert_eq!(format!("{violation}"), "");
}

#[test]
fn unexpected_consumer_is_named_with_shortest_path() {
    let mut unexpected = BTreeMap::new();
    unexpected.insert(
        "new-crate".to_string(),
        "new-crate -> wasmos-runtime -> wasmtime".to_string(),
    );
    let violation = Violation {
        unexpected,
        obsolete_exceptions: BTreeSet::new(),
    };

    assert!(!violation.is_clean());
    let rendered = format!("{violation}");
    assert!(rendered.contains("Unexpected wasmtime consumers"));
    assert!(rendered.contains("new-crate: new-crate -> wasmos-runtime -> wasmtime"));
}

#[test]
fn obsolete_exception_is_named_for_removal() {
    let mut obsolete = BTreeSet::new();
    obsolete.insert("some-migrated-crate".to_string());
    let violation = Violation {
        unexpected: BTreeMap::new(),
        obsolete_exceptions: obsolete,
    };

    assert!(!violation.is_clean());
    let rendered = format!("{violation}");
    assert!(rendered.contains("Obsolete migration exceptions"));
    assert!(rendered.contains("some-migrated-crate"));
}

#[test]
fn both_directions_of_drift_render_together() {
    let mut unexpected = BTreeMap::new();
    unexpected.insert(
        "regression".to_string(),
        "regression -> wasmtime".to_string(),
    );
    let mut obsolete = BTreeSet::new();
    obsolete.insert("victory".to_string());
    let violation = Violation {
        unexpected,
        obsolete_exceptions: obsolete,
    };

    let rendered = format!("{violation}");
    // Both sections present in a single failure message.
    assert!(rendered.contains("Unexpected wasmtime consumers"));
    assert!(rendered.contains("Obsolete migration exceptions"));
    assert!(rendered.contains("regression"));
    assert!(rendered.contains("victory"));
}
