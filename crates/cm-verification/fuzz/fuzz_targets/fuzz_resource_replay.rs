//! Fuzz the resource-lifecycle replay machine against adversarial
//! trace inputs. Pass criterion: no panic. The replay machine should
//! surface `ReplayFailure` for every malformed step rather than
//! unwinding or asserting.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(trace) = serde_json::from_str::<cm_verification::trace::CanonicalTrace>(text) else {
        return;
    };
    if trace.model != "cm.resource-lifecycle" {
        return;
    }
    let mut world = cm_verification::replay::ReplayWorld::new();
    // The replay machine must handle any shape without panicking —
    // malformed steps return ReplayFailure, which fuzz_target drops.
    let _ = world.replay(&trace);
});
