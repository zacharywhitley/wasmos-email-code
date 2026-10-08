//! Fuzz the component-instantiation abstract replay machine. Pass
//! criterion: no panic on arbitrary serializable traces.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(trace) = serde_json::from_str::<cm_verification::trace::CanonicalTrace>(text) else {
        return;
    };
    if trace.model != "cm.component-instantiation" {
        return;
    }
    let mut world = cm_verification::replay_instantiation::InstantiationWorld::new();
    let _ = world.replay(&trace);
});
