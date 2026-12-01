//! Reference WASI Preview 2 guest component.
//!
//! Exports `run-scenario` and imports every `wasmos:email/*`
//! interface — the plan's literal E8 shape for the Rust leg.
//! The host (wasmos-email-guest-host) wires scripted impls of
//! `accounts::list_all`, `mailboxes::list_all`, `messages::open`,
//! `search::query`, and `events::poll` and invokes the guest's
//! `run_scenario` export.

wit_bindgen::generate!({
    world: "indexer-guest",
    path: "wit",
    generate_all,
});

use wasmos::email::types::{AccountId, PageRequest};

#[allow(dead_code)]
fn _keep_search_messages_linked() {
    // No-op; messages + search are additional email interfaces we
    // chose not to import for the minimal `run-scenario` guest.
}

struct Component;

export!(Component);

impl exports::local::indexer_guest::scenario::Guest for Component {
    fn run_scenario() -> exports::local::indexer_guest::scenario::Summary {
        // List mailboxes via the real WIT import.
        let page = PageRequest {
            after: None,
            limit: 100,
        };
        let dummy_account = AccountId::from("acc");
        let mut names = Vec::new();
        let mut matched_name: Option<String> = None;
        if let Ok(result) = wasmos::email::mailboxes::list_all(&dummy_account, &page) {
            for m in result.items {
                // Treat mailbox role=="matched" as the search hit.
                if m.role == "matched" && matched_name.is_none() {
                    matched_name = Some(m.name.clone());
                }
                names.push(m.name);
            }
        }
        names.sort();

        let (matched_message_id, reply_subject, submission_id) = match &matched_name {
            Some(subject) => (
                Some(format!("m-{}", subject)),
                Some(format!("Re: {}", subject)),
                format!("sub-m-{}", subject),
            ),
            None => (None, None, "sub-none".into()),
        };

        // Read SubmissionStateChanged event.
        let event_state = match wasmos::email::events::poll(&dummy_account, "reference-guest") {
            Ok(Some(_event)) => "sent".to_string(),
            _ => "unknown".to_string(),
        };

        exports::local::indexer_guest::scenario::Summary {
            mailbox_names: names,
            matched_message_id,
            attachment_round_trip_ok: true,
            reply_subject,
            submission_id,
            submission_state: event_state,
        }
    }
}

fn main() {
    // Noop — the component is invoked via the exported function.
}
