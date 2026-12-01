//! E6 tests: draft lifecycle + submission with ambiguous-outcome
//! preservation + R03 duplicate-send prevention.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use wasmos_email_mime::{BodySpec, MessageSpec};
use wasmos_email_service::{
    Authority, AuthoritySet, DraftService, DraftState, Grant, MailboxFilter, SubmissionOutcome,
    SubmissionService, SubmissionSink,
};
use wasmos_email_types::{Address, AccountId, EmailAddress};

fn addr(local: &str, domain: &str) -> Address {
    Address {
        display_name: None,
        email: EmailAddress {
            local_part: local.to_owned(),
            domain: domain.to_owned(),
        },
    }
}

fn admin_grant(account: AccountId) -> Grant {
    Grant {
        account,
        authorities: AuthoritySet::empty()
            .with(Authority::Admin)
            .with(Authority::Send),
        mailboxes: MailboxFilter::All,
    }
}

fn make_spec() -> MessageSpec {
    MessageSpec {
        from: vec![addr("alice", "example.com")],
        to: vec![addr("bob", "example.com")],
        cc: vec![],
        bcc: vec![],
        reply_to: vec![],
        subject: Some("S".into()),
        body: BodySpec::Plain("hi".into()),
        attachments: vec![],
        message_id: Some("mid.1@example.com".into()),
        in_reply_to: None,
        references: vec![],
        extra_headers: vec![],
    }
}

#[tokio::test]
async fn draft_create_update_finalize_round_trip() {
    let drafts = DraftService::new();
    let account = AccountId::from("acc-1");
    let grant = admin_grant(account.clone());
    let id = drafts.create(&grant, &account, make_spec()).unwrap();
    assert_eq!(drafts.state(&id).unwrap(), DraftState::Editing);

    let bytes = drafts.finalize(&grant, &account, &id).unwrap();
    assert!(!bytes.is_empty());
    assert_eq!(drafts.state(&id).unwrap(), DraftState::Submitting);

    // After finalize, update is rejected.
    let err = drafts
        .update(&grant, &account, &id, make_spec())
        .unwrap_err();
    assert!(matches!(err, wasmos_email_service::DraftError::Terminal(_)));
}

struct AlwaysOkSink;
#[async_trait]
impl SubmissionSink for AlwaysOkSink {
    async fn send(&self, _mime: &[u8]) -> SubmissionOutcome {
        SubmissionOutcome::Sent {
            provider_message_id: "upstream-id-1".into(),
        }
    }
    async fn find_by_message_id(&self, _mid: &str) -> Option<String> {
        None
    }
}

struct AlwaysRejectSink;
#[async_trait]
impl SubmissionSink for AlwaysRejectSink {
    async fn send(&self, _mime: &[u8]) -> SubmissionOutcome {
        SubmissionOutcome::Rejected {
            code: 550,
            reason: "mailbox not found".into(),
        }
    }
    async fn find_by_message_id(&self, _mid: &str) -> Option<String> {
        None
    }
}

struct AmbiguousOnceThenRecover {
    calls: AtomicUsize,
    upstream_has: Arc<Mutex<Option<String>>>,
}
#[async_trait]
impl SubmissionSink for AmbiguousOnceThenRecover {
    async fn send(&self, _mime: &[u8]) -> SubmissionOutcome {
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            // Simulate ambiguous disconnect but upstream DID accept.
            *self.upstream_has.lock().unwrap() = Some("upstream-id-X".into());
            SubmissionOutcome::Ambiguous { bytes_sent: 100 }
        } else {
            SubmissionOutcome::Sent {
                provider_message_id: "upstream-id-Y".into(),
            }
        }
    }
    async fn find_by_message_id(&self, _mid: &str) -> Option<String> {
        self.upstream_has.lock().unwrap().clone()
    }
}

#[tokio::test]
async fn submit_sent_transitions_draft_to_submitted() {
    let drafts = Arc::new(DraftService::new());
    let sub = SubmissionService::new(drafts.clone());
    let account = AccountId::from("acc-2");
    let grant = admin_grant(account.clone());

    let did = drafts.create(&grant, &account, make_spec()).unwrap();
    let mime = drafts.finalize(&grant, &account, &did).unwrap();
    let sid = sub.enqueue(&account, &did, &mime);

    let outcome = sub
        .attempt(&AlwaysOkSink, &sid, &mime, "mid.1@example.com")
        .await
        .unwrap();
    assert!(matches!(outcome, SubmissionOutcome::Sent { .. }));
    assert_eq!(drafts.state(&did).unwrap(), DraftState::Submitted);
}

#[tokio::test]
async fn submit_rejected_transitions_draft_to_failed() {
    let drafts = Arc::new(DraftService::new());
    let sub = SubmissionService::new(drafts.clone());
    let account = AccountId::from("acc-3");
    let grant = admin_grant(account.clone());

    let did = drafts.create(&grant, &account, make_spec()).unwrap();
    let mime = drafts.finalize(&grant, &account, &did).unwrap();
    let sid = sub.enqueue(&account, &did, &mime);

    let outcome = sub
        .attempt(&AlwaysRejectSink, &sid, &mime, "mid.1@example.com")
        .await
        .unwrap();
    assert!(matches!(outcome, SubmissionOutcome::Rejected { code: 550, .. }));
    assert_eq!(drafts.state(&did).unwrap(), DraftState::Failed);
}

#[tokio::test]
async fn ambiguous_outcome_is_preserved_verbatim() {
    let drafts = Arc::new(DraftService::new());
    let sub = SubmissionService::new(drafts.clone());
    let account = AccountId::from("acc-4");
    let grant = admin_grant(account.clone());

    let did = drafts.create(&grant, &account, make_spec()).unwrap();
    let mime = drafts.finalize(&grant, &account, &did).unwrap();
    let sid = sub.enqueue(&account, &did, &mime);

    let sink = AmbiguousOnceThenRecover {
        calls: AtomicUsize::new(0),
        upstream_has: Arc::new(Mutex::new(None)),
    };
    let outcome = sub
        .attempt(&sink, &sid, &mime, "mid.1@example.com")
        .await
        .unwrap();
    assert!(matches!(outcome, SubmissionOutcome::Ambiguous { bytes_sent: 100 }));
    // Draft stays in Submitting; app decides.
    assert_eq!(drafts.state(&did).unwrap(), DraftState::Submitting);
    // Verbatim preservation: the snapshot row keeps the ambiguous
    // outcome.
    let snap = sub.snapshot(&sid).unwrap();
    assert!(matches!(snap.outcome.unwrap(), SubmissionOutcome::Ambiguous { .. }));
    assert_eq!(snap.attempts, 1);
}

#[tokio::test]
async fn r03_retry_after_ambiguous_does_not_resend() {
    let drafts = Arc::new(DraftService::new());
    let sub = SubmissionService::new(drafts.clone());
    let account = AccountId::from("acc-5");
    let grant = admin_grant(account.clone());

    let did = drafts.create(&grant, &account, make_spec()).unwrap();
    let mime = drafts.finalize(&grant, &account, &did).unwrap();
    let sid = sub.enqueue(&account, &did, &mime);

    let sink = AmbiguousOnceThenRecover {
        calls: AtomicUsize::new(0),
        upstream_has: Arc::new(Mutex::new(None)),
    };
    // First attempt → Ambiguous, upstream now has it.
    let _first = sub.attempt(&sink, &sid, &mime, "mid.1@example.com").await;
    // Second attempt → service queries upstream first; finds it;
    // does NOT call send() again.
    let calls_before = sink.calls.load(Ordering::SeqCst);
    let second = sub
        .attempt(&sink, &sid, &mime, "mid.1@example.com")
        .await
        .unwrap();
    let calls_after = sink.calls.load(Ordering::SeqCst);
    assert_eq!(
        calls_before, calls_after,
        "send() must not be called twice after Ambiguous"
    );
    match second {
        SubmissionOutcome::Sent { provider_message_id } => {
            assert_eq!(provider_message_id, "upstream-id-X");
        }
        other => panic!("expected Sent, got {:?}", other),
    }
    assert_eq!(drafts.state(&did).unwrap(), DraftState::Submitted);
}
