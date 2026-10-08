//! Phase 2.5 hook-coverage test — asserts that every added
//! verification-hook phase actually fires during a real
//! `Runtime::instantiate` call against a representative fixture.
//!
//! Catches regressions where a future refactor of
//! `instantiate_with_ref_imports` moves code past a hook point
//! without migrating the `fire(Phase)` call with it.

use std::path::PathBuf;
use std::sync::Mutex;

use cm_verification::instantiation_observer::{
    instantiate_observed, InstantiateEvent, RecordingObserver,
};

static SERIALIZE: Mutex<()> = Mutex::new(());

fn fixture_bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("wasm-cm")
        .join("tests")
        .join("fixtures")
        .join(name)
        .join("component.wasm");
    std::fs::read(&p).unwrap_or_else(|e| panic!("could not read {}: {e}", p.display()))
}

fn observe(fixture: &str) -> Vec<InstantiateEvent> {
    let _lock = SERIALIZE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let bytes = fixture_bytes(fixture);
    let mut obs = RecordingObserver::default();
    instantiate_observed(&bytes, &mut obs).expect("observe");
    obs.events
}

#[test]
fn every_runtime_hook_phase_fires_on_01_scalar() {
    let events = observe("01-scalar");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, InstantiateEvent::RuntimeImportsResolved)),
        "RuntimeImportsResolved never fired: {events:?}"
    );
    assert!(
        events.iter().any(
            |e| matches!(e, InstantiateEvent::RuntimeCoreModulesCompiled { count } if *count >= 1)
        ),
        "RuntimeCoreModulesCompiled with count >= 1 never fired: {events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, InstantiateEvent::RuntimeInstanceAllocated)),
        "RuntimeInstanceAllocated never fired"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, InstantiateEvent::RuntimeExportsBound { count } if *count >= 1)),
        "RuntimeExportsBound with count >= 1 never fired"
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, InstantiateEvent::RuntimeInstanceInitialized)),
        "RuntimeInstanceInitialized never fired"
    );
}

#[test]
fn hooks_fire_in_canonical_order() {
    // The 5 Runtime* events must come in a specific order:
    // ImportsResolved → CoreModulesCompiled → InstanceAllocated →
    // ExportsBound → InstanceInitialized.
    // Nested-component fixtures (e.g. 13-composition) re-fire the
    // inner phases; we only check the OUTER frame's first
    // occurrence of each.
    let events = observe("01-scalar");
    let mut idx = |label: &str| -> usize {
        events
            .iter()
            .position(|e| match (label, e) {
                ("ImportsResolved", InstantiateEvent::RuntimeImportsResolved) => true,
                ("CoreModulesCompiled", InstantiateEvent::RuntimeCoreModulesCompiled { .. }) => {
                    true
                }
                ("InstanceAllocated", InstantiateEvent::RuntimeInstanceAllocated) => true,
                ("ExportsBound", InstantiateEvent::RuntimeExportsBound { .. }) => true,
                ("InstanceInitialized", InstantiateEvent::RuntimeInstanceInitialized) => true,
                _ => false,
            })
            .unwrap_or_else(|| panic!("{label} never fired"))
    };
    let i_imp = idx("ImportsResolved");
    let i_mods = idx("CoreModulesCompiled");
    let i_alloc = idx("InstanceAllocated");
    let i_bind = idx("ExportsBound");
    let i_init = idx("InstanceInitialized");
    assert!(
        i_imp < i_mods,
        "ImportsResolved must precede CoreModulesCompiled"
    );
    assert!(
        i_mods < i_alloc,
        "CoreModulesCompiled must precede InstanceAllocated"
    );
    assert!(
        i_alloc < i_bind,
        "InstanceAllocated must precede ExportsBound"
    );
    assert!(
        i_bind < i_init,
        "ExportsBound must precede InstanceInitialized"
    );
}

#[test]
fn empty_component_fires_exports_bound_count_zero() {
    let events = observe("00-empty");
    let found = events
        .iter()
        .any(|e| matches!(e, InstantiateEvent::RuntimeExportsBound { count: 0 }));
    assert!(found, "RuntimeExportsBound(0) not fired: {events:?}");
}
