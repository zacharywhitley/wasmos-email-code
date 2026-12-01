//! Minimal WASI Preview 2 guest component.
//!
//! - Imports `local:minimal-indexer/summary.report` from the host
//!   and calls it with a status string.
//! - Exports `list-accounts` which returns a list of account id
//!   strings. The host state determines what the host sees back
//!   from the call plus what it sees via the `summary.report`
//!   import — proof that the guest's imports **and** exports are
//!   linked and invoked at runtime by wasmtime.

wit_bindgen::generate!({
    world: "minimal-indexer",
    path: "wit",
});

struct Impl;

impl Guest for Impl {
    fn list_accounts() -> Vec<String> {
        // Call the host-side `report` import. The host counts how
        // many times this is invoked.
        let _ = local::minimal_indexer::summary::report("list-accounts called");
        vec![
            "acc-a".to_string(),
            "acc-b".to_string(),
            "acc-c".to_string(),
        ]
    }
}

export!(Impl);
