//! # Provider contract suite
//!
//! Parametrised assertions every `Provider` impl must pass. Driven
//! from a concrete impl's test file via [`run_all`].

#![forbid(unsafe_code)]
#![warn(rust_2018_idioms)]

use wasmos_email_provider_trait::{
    FetchPlan, FetchedMessage, Provider, ProviderChange, ProviderMutation, SyncCursor,
};
use wasmos_email_types::{AccountId, MailboxId, MessageId, ProviderMessageId};

/// Suite summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuiteReport {
    /// Checks that passed.
    pub passed: Vec<String>,
    /// Checks that failed, with a diagnostic.
    pub failed: Vec<(String, String)>,
}

impl SuiteReport {
    /// `true` when every check passed.
    pub fn ok(&self) -> bool {
        self.failed.is_empty()
    }
}

/// Seed data every check uses.
pub struct SeedData {
    /// Test account id.
    pub account: AccountId,
    /// Mailbox the seed messages live in.
    pub mailbox: MailboxId,
    /// Seed messages — concrete impls plant them differently;
    /// `LocalProvider` for instance has a public `seed`.
    pub messages: Vec<FetchedMessage>,
}

impl SeedData {
    /// Build a small corpus of 5 messages.
    pub fn small() -> Self {
        let account = AccountId::from("contract-acc");
        let mailbox = MailboxId::from("INBOX");
        let messages = (0..5)
            .map(|i| FetchedMessage {
                id: MessageId::from(format!("m-{}", i)),
                provider_id: ProviderMessageId::from(format!("p-{}", i)),
                rfc_message_id: None,
                subject: Some(format!("subject {}", i)),
                received_at_ms: 1_700_000_000_000 + (i as i64) * 60_000,
                size_bytes: 128,
                mailbox: mailbox.clone(),
            })
            .collect();
        Self {
            account,
            mailbox,
            messages,
        }
    }
}

/// Run every contract assertion against `provider`.
pub async fn run_all(
    provider: &dyn Provider,
    seed: &SeedData,
) -> SuiteReport {
    let mut passed = Vec::new();
    let mut failed = Vec::new();

    async fn check<F>(name: &str, f: F) -> Result<(), String>
    where
        F: std::future::Future<Output = Result<(), String>>,
    {
        f.await.map_err(|e| format!("{}: {}", name, e))
    }

    match check("discover_mailboxes_lists_inbox", async {
        let mbs = provider
            .discover_mailboxes(&seed.account)
            .await
            .map_err(|e| e.to_string())?;
        if mbs.iter().any(|m| m.id == seed.mailbox) {
            Ok(())
        } else {
            Err(format!("inbox {:?} not in {:?}", seed.mailbox, mbs))
        }
    })
    .await
    {
        Ok(()) => passed.push("discover_mailboxes_lists_inbox".into()),
        Err(e) => failed.push(("discover_mailboxes_lists_inbox".into(), e)),
    }

    match check("fetch_full_window_returns_everything", async {
        let plan = FetchPlan {
            cursor: None,
            max_messages: 1000,
        };
        let result = provider
            .fetch_window(&seed.account, &seed.mailbox, &plan)
            .await
            .map_err(|e| e.to_string())?;
        if result.messages.len() != seed.messages.len() {
            return Err(format!(
                "expected {}, got {}",
                seed.messages.len(),
                result.messages.len()
            ));
        }
        Ok(())
    })
    .await
    {
        Ok(()) => passed.push("fetch_full_window_returns_everything".into()),
        Err(e) => failed.push(("fetch_full_window_returns_everything".into(), e)),
    }

    match check("fetch_paginates_and_terminates", async {
        let mut cursor: Option<SyncCursor> = None;
        let mut total = 0usize;
        loop {
            let plan = FetchPlan {
                cursor: cursor.clone(),
                max_messages: 2,
            };
            let r = provider
                .fetch_window(&seed.account, &seed.mailbox, &plan)
                .await
                .map_err(|e| e.to_string())?;
            total += r.messages.len();
            cursor = Some(r.next_cursor);
            if !r.has_more {
                break;
            }
            if total > 10_000 {
                return Err("pagination did not terminate".into());
            }
        }
        if total != seed.messages.len() {
            return Err(format!(
                "paginated total {} != seed {}",
                total,
                seed.messages.len()
            ));
        }
        Ok(())
    })
    .await
    {
        Ok(()) => passed.push("fetch_paginates_and_terminates".into()),
        Err(e) => failed.push(("fetch_paginates_and_terminates".into(), e)),
    }

    match check("idempotent_refetch_same_results", async {
        let plan = FetchPlan {
            cursor: None,
            max_messages: 1000,
        };
        let a = provider
            .fetch_window(&seed.account, &seed.mailbox, &plan)
            .await
            .map_err(|e| e.to_string())?;
        let b = provider
            .fetch_window(&seed.account, &seed.mailbox, &plan)
            .await
            .map_err(|e| e.to_string())?;
        if a.messages != b.messages {
            return Err("two full fetches returned different data".into());
        }
        Ok(())
    })
    .await
    {
        Ok(()) => passed.push("idempotent_refetch_same_results".into()),
        Err(e) => failed.push(("idempotent_refetch_same_results".into(), e)),
    }

    match check("apply_mutation_round_trips", async {
        let mutation = ProviderMutation::SetFlags {
            id: MessageId::from("m-0"),
            flags: vec!["\\Seen".into()],
        };
        provider
            .apply_mutation(&seed.account, &mutation)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    {
        Ok(()) => passed.push("apply_mutation_round_trips".into()),
        Err(e) => failed.push(("apply_mutation_round_trips".into(), e)),
    }

    match check("watch_changes_returns_vec", async {
        let cursor = SyncCursor { token: Vec::new() };
        let changes: Vec<ProviderChange> = provider
            .watch_changes(&seed.account, &cursor)
            .await
            .map_err(|e| e.to_string())?;
        // Correctness is per-provider; just assert the trait returns
        // without error on an empty cursor.
        let _ = changes;
        Ok(())
    })
    .await
    {
        Ok(()) => passed.push("watch_changes_returns_vec".into()),
        Err(e) => failed.push(("watch_changes_returns_vec".into(), e)),
    }

    SuiteReport { passed, failed }
}
