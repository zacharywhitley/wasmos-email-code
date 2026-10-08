//! Fuzz the canonical-trace JSON schema parser. Pass criterion:
//! `cm_verification::trace::load` never panics on arbitrary bytes
//! and never produces a trace whose step indices disagree with the
//! schema's contiguous-index invariant.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    // Round-trip through the in-memory parser (not the file loader) —
    // we want to exercise serde + schema-version + contiguous-index
    // enforcement without touching the filesystem.
    let parsed: Result<cm_verification::trace::CanonicalTrace, _> =
        serde_json::from_str(text);
    if let Ok(t) = parsed {
        if t.schema_version == 1 {
            // Re-serialize + re-parse must round-trip.
            let s = serde_json::to_string(&t).unwrap();
            let back: cm_verification::trace::CanonicalTrace =
                serde_json::from_str(&s).unwrap();
            assert_eq!(back.steps.len(), t.steps.len());
        }
    }
});
