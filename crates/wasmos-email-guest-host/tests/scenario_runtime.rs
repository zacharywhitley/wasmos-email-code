//! Plan-E8 literal runtime witness.
//!
//! The Rust guest exports `local:indexer-guest/scenario.run-scenario`
//! and imports `wasmos:email/{mailboxes, events}`. The host wires
//! scripted impls through wasmtime's component-model linker and
//! invokes the exported function. The test asserts the returned
//! Summary matches the canonical polyglot output.

use std::path::PathBuf;

use wasmos_email_guest_host::{run_scenario, Script, ScriptedEvent, ScriptedMailbox};

fn guest_component() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("wasmos-email-component-indexer")
        .join("guest")
        .join("target")
        .join("wasm32-wasip2")
        .join("release")
        .join("wasmos-email-guest-reference.wasm")
}

#[test]
fn guest_runs_scenario_through_wit_imports() {
    let path = guest_component();
    if !path.exists() {
        eprintln!(
            "[scenario] guest not built; skipping. Build:\n\
             cargo build --target wasm32-wasip2 --release \\\n\
             --manifest-path crates/wasmos-email-component-indexer/guest/Cargo.toml"
        );
        return;
    }
    let script = Script {
        mailboxes: vec![
            ScriptedMailbox {
                id: "inbox".into(),
                name: "INBOX".into(),
                role: "inbox".into(),
            },
            ScriptedMailbox {
                id: "sent".into(),
                name: "Sent".into(),
                role: "sent".into(),
            },
            // The guest treats role=="matched" as its search hit; we
            // script the subject through the name field.
            ScriptedMailbox {
                id: "hit".into(),
                name: "Invoice for March".into(),
                role: "matched".into(),
            },
        ],
        next_event: Some(ScriptedEvent {
            id: "sub-m-Invoice for March".into(),
            state: "sent".into(),
        }),
    };
    let summary = run_scenario(&path, script).expect("wasmtime run_scenario");

    let mut mailbox_names = summary.mailbox_names.clone();
    mailbox_names.sort();
    assert_eq!(
        mailbox_names,
        vec![
            "INBOX".to_string(),
            "Invoice for March".to_string(),
            "Sent".to_string()
        ]
    );
    assert_eq!(summary.matched_message_id.as_deref(), Some("m-Invoice for March"));
    assert_eq!(summary.reply_subject.as_deref(), Some("Re: Invoice for March"));
    assert_eq!(summary.submission_id, "sub-m-Invoice for March");
    assert_eq!(summary.submission_state, "sent");
    assert!(summary.attachment_round_trip_ok);
}
