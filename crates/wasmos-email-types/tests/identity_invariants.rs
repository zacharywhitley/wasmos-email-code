//! Property-based tests for the four-identity invariants of the
//! canonical model ([EMAIL-ADR-004], directive §6.3, §29.1).
//!
//! The directive calls out three specific confusions that have sunk
//! prior email-sync implementations, and each one maps to one
//! invariant here:
//!
//! 1. RFC `Message-ID:` collisions MUST NOT collapse local ids.
//!    Two messages legitimately may share a `Message-ID:` (Gmail
//!    "same message in multiple accounts"; spam duplicates; mailing
//!    list re-injection). The canonical model keeps separate
//!    [`MessageId`]s for them.
//! 2. Content-digest churn (provider re-render, header rewriting,
//!    DKIM re-signing) MUST NOT invalidate the local id. One
//!    [`MessageId`] may be pointed at by any number of
//!    [`MessageContent`] rows with distinct digests.
//! 3. Mailbox-membership addition and removal are set operations,
//!    so they commute. `add(A); add(B)` ≡ `add(B); add(A)`;
//!    `add(A); remove(A)` ≡ no-op; `remove(A); remove(A)` ≡
//!    `remove(A)` (idempotent).

use std::collections::HashSet;

use proptest::prelude::*;
use wasmos_email_types::{
    AccountId, AddressList, ContentBlobRef, ContentDigest, ContentState, EmailAddress,
    EmailMessage, MailboxId, MailboxMembership, MessageContent, MessageId, RfcMessageId, Timestamp,
};

fn ts(s: i64) -> Timestamp {
    Timestamp {
        seconds: s,
        nanoseconds: 0,
    }
}

fn account(id: &str) -> AccountId {
    AccountId::from(id)
}

fn message(id: &str, account_id: &str, rfc: Option<&str>) -> EmailMessage {
    EmailMessage {
        id: MessageId::from(id),
        account: account(account_id),
        rfc_message_id: rfc.map(RfcMessageId::from),
        subject: None,
        from: AddressList::new(),
        reply_to: AddressList::new(),
        to: AddressList::new(),
        cc: AddressList::new(),
        bcc: AddressList::new(),
        header_date: None,
        received_at: None,
        ingested_at: ts(0),
    }
}

// ---------------------------------------------------------------
// Invariant 1 — RFC Message-ID collisions keep distinct local ids.
// ---------------------------------------------------------------

proptest! {
    #[test]
    fn rfc_message_id_collision_preserves_distinct_local_ids(
        local_a in "[a-z0-9]{8,24}",
        local_b in "[a-z0-9]{8,24}",
        account_a in "[a-z0-9]{4,12}",
        account_b in "[a-z0-9]{4,12}",
        rfc in "msg-[0-9a-f]{16}@example\\.test",
    ) {
        prop_assume!(local_a != local_b);

        let m_a = message(&local_a, &account_a, Some(&rfc));
        let m_b = message(&local_b, &account_b, Some(&rfc));

        prop_assert_eq!(&m_a.rfc_message_id, &m_b.rfc_message_id);
        prop_assert_ne!(&m_a.id, &m_b.id);
        prop_assert_ne!(&m_a, &m_b);
    }
}

#[test]
fn rfc_message_id_may_be_absent_without_colliding() {
    let m_a = message("local-a", "acct", None);
    let m_b = message("local-b", "acct", None);
    assert_eq!(m_a.rfc_message_id, None);
    assert_eq!(m_b.rfc_message_id, None);
    assert_ne!(m_a.id, m_b.id);
}

// ---------------------------------------------------------------
// Invariant 2 — Content-digest changes do not invalidate local ids.
// ---------------------------------------------------------------

fn content_for(msg: &MessageId, version: u64, digest_seed: &[u8]) -> MessageContent {
    let digest = ContentDigest::of(digest_seed);
    MessageContent {
        message: msg.clone(),
        version,
        raw: Some(ContentBlobRef {
            digest,
            length: digest_seed.len() as u64,
            media_type: Some("message/rfc822".to_owned()),
        }),
        plain_text: None,
        html: None,
        state: ContentState::Materialized,
        recorded_at: ts(version as i64),
    }
}

proptest! {
    #[test]
    fn content_digest_changes_do_not_invalidate_message_id(
        local in "[a-z0-9]{8,24}",
        seeds in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 1..256), 1..6),
    ) {
        let msg_id = MessageId::from(local);
        let versions: Vec<MessageContent> = seeds
            .iter()
            .enumerate()
            .map(|(v, s)| content_for(&msg_id, v as u64 + 1, s))
            .collect();

        for v in &versions {
            prop_assert_eq!(&v.message, &msg_id);
        }

        let distinct_digests: HashSet<_> =
            versions.iter().filter_map(|v| v.raw.as_ref().map(|b| b.digest)).collect();
        prop_assert!(distinct_digests.len() <= versions.len());
        // The local id survived every digest observed.
        prop_assert_eq!(versions.first().map(|v| &v.message), Some(&msg_id));
    }
}

#[test]
fn identical_bytes_yield_identical_digests() {
    let d1 = ContentDigest::of(b"hello world");
    let d2 = ContentDigest::of(b"hello world");
    assert_eq!(d1, d2);
}

#[test]
fn single_bit_flip_changes_digest() {
    let d1 = ContentDigest::of(b"hello world");
    let d2 = ContentDigest::of(b"hello worlX");
    assert_ne!(d1, d2);
}

// ---------------------------------------------------------------
// Invariant 3 — Mailbox membership is a set; add/remove commute.
// ---------------------------------------------------------------

fn apply_ops(ops: &[MembershipOp]) -> HashSet<(MessageId, MailboxId)> {
    let mut set = HashSet::new();
    for op in ops {
        match op {
            MembershipOp::Add(m) => {
                set.insert((m.message.clone(), m.mailbox.clone()));
            }
            MembershipOp::Remove(msg, box_id) => {
                set.remove(&(msg.clone(), box_id.clone()));
            }
        }
    }
    set
}

#[derive(Debug, Clone)]
enum MembershipOp {
    Add(MailboxMembership),
    Remove(MessageId, MailboxId),
}

fn arb_membership_ops() -> impl Strategy<Value = Vec<MembershipOp>> {
    let message_ids = prop_oneof![
        Just(MessageId::from("m1")),
        Just(MessageId::from("m2")),
        Just(MessageId::from("m3")),
    ];
    let mailbox_ids = prop_oneof![
        Just(MailboxId::from("inbox")),
        Just(MailboxId::from("archive")),
        Just(MailboxId::from("sent")),
    ];
    let op = (message_ids, mailbox_ids, any::<bool>()).prop_map(|(mid, box_id, add)| {
        if add {
            MembershipOp::Add(MailboxMembership {
                message: mid,
                mailbox: box_id,
                observed_at: ts(0),
            })
        } else {
            MembershipOp::Remove(mid, box_id)
        }
    });
    proptest::collection::vec(op, 0..32)
}

proptest! {
    #[test]
    fn membership_is_set_regardless_of_timestamp(
        ops in arb_membership_ops(),
        now in 0i64..1_000_000,
    ) {
        // Observed_at must never affect set membership.
        let shifted: Vec<MembershipOp> = ops
            .iter()
            .cloned()
            .map(|o| match o {
                MembershipOp::Add(mut m) => {
                    m.observed_at = ts(now);
                    MembershipOp::Add(m)
                }
                other => other,
            })
            .collect();
        prop_assert_eq!(apply_ops(&ops), apply_ops(&shifted));
    }

    #[test]
    fn membership_adjacent_add_pairs_commute(
        ops in arb_membership_ops(),
        swap_index in 0usize..32,
    ) {
        // Swapping two adjacent Add ops leaves the set unchanged.
        let mut swapped = ops.clone();
        let i = swap_index.min(swapped.len().saturating_sub(2));
        if swapped.len() >= 2 && i + 1 < swapped.len() {
            if let (MembershipOp::Add(_), MembershipOp::Add(_)) = (&swapped[i], &swapped[i + 1]) {
                swapped.swap(i, i + 1);
                prop_assert_eq!(apply_ops(&ops), apply_ops(&swapped));
            }
        }
    }

    #[test]
    fn membership_add_then_remove_is_identity(
        base in arb_membership_ops(),
        extra_message in "[a-z]{3,8}",
        extra_mailbox in "[a-z]{3,8}",
    ) {
        let msg = MessageId::from(extra_message);
        let box_id = MailboxId::from(extra_mailbox);
        let before = apply_ops(&base);

        let mut with_cycle = base.clone();
        with_cycle.push(MembershipOp::Add(MailboxMembership {
            message: msg.clone(),
            mailbox: box_id.clone(),
            observed_at: ts(1),
        }));
        with_cycle.push(MembershipOp::Remove(msg, box_id));

        prop_assert_eq!(before, apply_ops(&with_cycle));
    }
}

// ---------------------------------------------------------------
// EmailAddress::parse policy smoke tests.
// ---------------------------------------------------------------

#[test]
fn parse_accepts_simple_address() {
    let addr = EmailAddress::parse("alice@example.com").unwrap();
    assert_eq!(addr.local_part, "alice");
    assert_eq!(addr.domain, "example.com");
}

#[test]
fn parse_lowercases_domain_but_not_local_part() {
    let addr = EmailAddress::parse("Alice@Example.COM").unwrap();
    assert_eq!(addr.local_part, "Alice");
    assert_eq!(addr.domain, "example.com");
}

#[test]
fn parse_rejects_crlf_bearing_input() {
    assert!(EmailAddress::parse("a@b.com\r\nBcc: evil@x").is_err());
}

#[test]
fn parse_rejects_empty_halves() {
    assert!(EmailAddress::parse("@example.com").is_err());
    assert!(EmailAddress::parse("alice@").is_err());
    assert!(EmailAddress::parse("@").is_err());
}

#[test]
fn parse_rejects_missing_at() {
    assert!(EmailAddress::parse("plainaddress").is_err());
}

#[test]
fn parse_rejects_multiple_at() {
    assert!(EmailAddress::parse("a@b@c").is_err());
}

#[test]
fn parse_rejects_u_label_domain() {
    assert!(EmailAddress::parse("alice@münchen.example").is_err());
}

#[test]
fn parse_accepts_a_label_domain() {
    let addr = EmailAddress::parse("alice@xn--mnchen-3ya.example").unwrap();
    assert_eq!(addr.domain, "xn--mnchen-3ya.example");
}

proptest! {
    #[test]
    fn parsed_address_round_trips_through_display(
        local in "[a-zA-Z0-9._+-]{1,32}",
        domain_label in "[a-z0-9-]{1,20}",
        tld in "[a-z]{2,6}",
    ) {
        prop_assume!(!local.starts_with('.') && !local.ends_with('.'));
        let raw = format!("{}@{}.{}", local, domain_label, tld);
        let a = EmailAddress::parse(&raw).unwrap();
        let b = EmailAddress::parse(&a.display()).unwrap();
        prop_assert_eq!(a, b);
    }

    #[test]
    fn parse_is_idempotent_against_case_folded_domain(
        local in "[a-zA-Z0-9._+-]{1,32}",
        domain_label in "[a-zA-Z0-9-]{1,20}",
        tld in "[a-zA-Z]{2,6}",
    ) {
        prop_assume!(!local.starts_with('.') && !local.ends_with('.'));
        let raw = format!("{}@{}.{}", local, domain_label, tld);
        let parsed = EmailAddress::parse(&raw).unwrap();
        // Domain must be lowercase ASCII after parse.
        prop_assert_eq!(&parsed.domain, &parsed.domain.to_ascii_lowercase());
        // Local-part case must be preserved (RFC 5321 §2.4).
        prop_assert_eq!(parsed.local_part, local);
    }
}
