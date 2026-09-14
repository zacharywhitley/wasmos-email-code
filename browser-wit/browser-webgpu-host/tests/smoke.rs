//! Smoke tests. Empty at scaffold — real coverage lands in M18.8
//! (per-method unit tests) and M18.9 (composed-component regression
//! against cognition's inference lane).

#[test]
fn crate_links() {
    // A minimal test that proves the crate's public surface compiles
    // and imports resolve. No behavioural assertion yet.
    let _state = browser_webgpu_host::HostState::new();
}
