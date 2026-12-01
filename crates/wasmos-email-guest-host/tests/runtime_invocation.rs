//! Full I-01 runtime witness.
//!
//! wasmtime loads the minimal guest, wires the host-side
//! `summary.report` import to a counter, calls the guest's
//! `list-accounts` export, and asserts:
//!
//! - the guest called `report` exactly once with the expected message, and
//! - the guest returned the scripted list of account ids.
//!
//! This is the proof that WIT imports are **linked and invoked**,
//! not merely enumerated.

use std::path::PathBuf;

use wasmos_email_guest_host::invoke_list_accounts;

fn minimal_component_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("wasmos-email-component-indexer")
        .join("minimal-guest")
        .join("target")
        .join("wasm32-wasip2")
        .join("release")
        .join("minimal_email_guest.wasm")
}

#[test]
fn host_impl_of_summary_report_is_invoked_by_guest() {
    let path = minimal_component_path();
    if !path.exists() {
        eprintln!(
            "[guest-host] minimal component not built; skipping. Build:\n\
             cargo build --target wasm32-wasip2 --release \\\n\
             --manifest-path {:?}",
            path.parent().and_then(|p| p.parent()).and_then(|p| p.parent())
        );
        return;
    }
    let (accounts, reports) =
        invoke_list_accounts(&path).expect("wasmtime invoke");
    // The guest returned the scripted list.
    assert_eq!(
        accounts,
        vec![
            "acc-a".to_string(),
            "acc-b".to_string(),
            "acc-c".to_string()
        ]
    );
    // The guest called the host-side `report` exactly once with
    // the expected message.
    assert_eq!(reports, vec!["list-accounts called".to_string()]);
}
