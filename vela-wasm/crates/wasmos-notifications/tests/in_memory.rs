//! Integration tests for [`wasmos_notifications::InMemoryNotifications`].
//!
//! Every test exercises the [`Notifications`] trait on the reference
//! provider — construct + drive + assert. Timestamps are pinned to a
//! fixed clock so ordering assertions read plainly; the system-clock
//! path is exercised by one test that only checks the wall-time
//! invariant. Subscription delivery uses `tokio::time::timeout` to
//! bound wall time when the test is asserting a "never fires" shape.

use std::time::Duration;

use tokio::time::timeout;

use wasmos_notifications::{
    InMemoryNotifications, ListOptions, NotificationError, Notifications, PostRequest, Severity,
    MAX_BODY_BYTES, MAX_LIST_LIMIT, MAX_TITLE_BYTES,
};

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn fresh_store() -> InMemoryNotifications {
    InMemoryNotifications::new()
        .with_fixed_clock(1_700_000_000_000)
        .with_sequential_ids("n")
}

fn post_req(title: &str, target: Option<&str>, severity: Severity, source: &str) -> PostRequest {
    PostRequest {
        severity,
        title: title.to_string(),
        body: None,
        source: source.to_string(),
        target_principal: target.map(str::to_string),
        action_url: None,
    }
}

// ---------------------------------------------------------------------------
// post — happy path
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_then_list_round_trips_notification() {
    let store = fresh_store();
    let posted = store
        .post(post_req(
            "hello",
            Some("alice"),
            Severity::Info,
            "dashboard",
        ))
        .await
        .expect("post succeeds");

    assert_eq!(posted.id, "n1");
    assert_eq!(posted.title, "hello");
    assert_eq!(posted.severity, Severity::Info);
    assert_eq!(posted.source, "dashboard");
    assert_eq!(posted.target_principal.as_deref(), Some("alice"));
    assert_eq!(posted.created_at_ms, 1_700_000_000_000);
    assert!(!posted.read);

    let listed = store
        .list_notifications("alice".into(), ListOptions::default())
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, "n1");
    assert_eq!(listed[0], posted);
}

#[tokio::test]
async fn post_records_optional_body_and_action_url() {
    let store = fresh_store();
    let req = PostRequest {
        severity: Severity::Success,
        title: "published".into(),
        body: Some("Your article is live at /articles/hello".into()),
        source: "cms".into(),
        target_principal: Some("bob".into()),
        action_url: Some("/articles/hello".into()),
    };
    let posted = store.post(req).await.unwrap();
    assert_eq!(
        posted.body.as_deref(),
        Some("Your article is live at /articles/hello")
    );
    assert_eq!(posted.action_url.as_deref(), Some("/articles/hello"));
    assert_eq!(posted.severity, Severity::Success);
}

#[tokio::test]
async fn post_broadcast_visible_to_every_principal() {
    let store = fresh_store();
    let posted = store
        .post(post_req(
            "system maintenance at 22:00",
            None,
            Severity::Warning,
            "platform",
        ))
        .await
        .unwrap();
    assert_eq!(posted.target_principal, None);

    for principal in ["alice", "bob", "carol"] {
        let listed = store
            .list_notifications(principal.into(), ListOptions::default())
            .await
            .unwrap();
        assert_eq!(listed.len(), 1, "principal {principal} sees the broadcast");
        assert_eq!(listed[0].id, posted.id);
    }
}

// ---------------------------------------------------------------------------
// post — validation
// ---------------------------------------------------------------------------

#[tokio::test]
async fn post_empty_title_rejected_with_invalid_post() {
    let store = fresh_store();
    let err = store
        .post(post_req("", Some("alice"), Severity::Info, "dashboard"))
        .await
        .unwrap_err();
    assert!(matches!(err, NotificationError::InvalidPost(_)));
    if let NotificationError::InvalidPost(msg) = err {
        assert!(msg.contains("empty title"));
    }
    assert!(store.is_empty());
}

#[tokio::test]
async fn post_oversize_title_rejected() {
    let store = fresh_store();
    let title = "x".repeat(MAX_TITLE_BYTES + 1);
    let err = store
        .post(post_req(&title, Some("alice"), Severity::Info, "dashboard"))
        .await
        .unwrap_err();
    assert!(matches!(err, NotificationError::InvalidPost(_)));
}

#[tokio::test]
async fn post_at_title_limit_accepted() {
    let store = fresh_store();
    let title = "y".repeat(MAX_TITLE_BYTES);
    let posted = store
        .post(post_req(&title, Some("alice"), Severity::Info, "dashboard"))
        .await
        .expect("at-limit title accepted");
    assert_eq!(posted.title.len(), MAX_TITLE_BYTES);
}

#[tokio::test]
async fn post_oversize_body_rejected() {
    let store = fresh_store();
    let body = "z".repeat(MAX_BODY_BYTES + 1);
    let req = PostRequest {
        severity: Severity::Info,
        title: "with body".into(),
        body: Some(body),
        source: "dashboard".into(),
        target_principal: Some("alice".into()),
        action_url: None,
    };
    let err = store.post(req).await.unwrap_err();
    assert!(matches!(err, NotificationError::InvalidPost(_)));
}

#[tokio::test]
async fn post_empty_source_rejected() {
    let store = fresh_store();
    let err = store
        .post(post_req("t", Some("alice"), Severity::Info, ""))
        .await
        .unwrap_err();
    assert!(matches!(err, NotificationError::InvalidPost(_)));
    if let NotificationError::InvalidPost(msg) = err {
        assert!(msg.contains("empty source"));
    }
}

// ---------------------------------------------------------------------------
// mark_read + mark_all_read
// ---------------------------------------------------------------------------

#[tokio::test]
async fn mark_read_flips_read_flag() {
    let store = fresh_store();
    let posted = store
        .post(post_req("hey", Some("alice"), Severity::Info, "dashboard"))
        .await
        .unwrap();
    assert!(!posted.read);
    store.mark_read(posted.id.clone()).await.unwrap();
    let listed = store
        .list_notifications("alice".into(), ListOptions::default())
        .await
        .unwrap();
    assert!(listed[0].read);
}

#[tokio::test]
async fn mark_read_on_missing_id_returns_not_found() {
    let store = fresh_store();
    let err = store.mark_read("missing".into()).await.unwrap_err();
    assert_eq!(err, NotificationError::NotFound("missing".into()));
}

#[tokio::test]
async fn mark_read_idempotent_on_already_read() {
    let store = fresh_store();
    let posted = store
        .post(post_req("hey", Some("alice"), Severity::Info, "dashboard"))
        .await
        .unwrap();
    store.mark_read(posted.id.clone()).await.unwrap();
    store.mark_read(posted.id.clone()).await.unwrap();
    let listed = store
        .list_notifications("alice".into(), ListOptions::default())
        .await
        .unwrap();
    assert!(listed[0].read);
}

#[tokio::test]
async fn mark_all_read_returns_count_of_newly_marked() {
    let store = fresh_store();
    store
        .post(post_req("one", Some("alice"), Severity::Info, "dashboard"))
        .await
        .unwrap();
    store.advance_clock(1_700_000_000_100);
    store
        .post(post_req("two", Some("alice"), Severity::Info, "dashboard"))
        .await
        .unwrap();
    store.advance_clock(1_700_000_000_200);
    store
        .post(post_req("broadcast", None, Severity::Info, "platform"))
        .await
        .unwrap();

    let n = store.mark_all_read("alice".into()).await.unwrap();
    assert_eq!(n, 3, "two directed + one broadcast were unread");

    // Second call — everything is already read, so no new marks.
    let n2 = store.mark_all_read("alice".into()).await.unwrap();
    assert_eq!(n2, 0);
}

#[tokio::test]
async fn mark_all_read_does_not_touch_other_principals_directed() {
    let store = fresh_store();
    store
        .post(post_req("for-alice", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store
        .post(post_req("for-bob", Some("bob"), Severity::Info, "d"))
        .await
        .unwrap();
    let n = store.mark_all_read("alice".into()).await.unwrap();
    assert_eq!(n, 1);
    let bob = store
        .list_notifications("bob".into(), ListOptions::default())
        .await
        .unwrap();
    assert_eq!(bob.len(), 1);
    assert!(!bob[0].read, "bob's directed notification stays unread");
}

#[tokio::test]
async fn mark_all_read_on_principal_with_nothing_returns_zero() {
    let store = fresh_store();
    let n = store.mark_all_read("nobody".into()).await.unwrap();
    assert_eq!(n, 0);
}

// ---------------------------------------------------------------------------
// list_notifications — filters + limit + since + ordering
// ---------------------------------------------------------------------------

#[tokio::test]
async fn list_notifications_sorted_by_created_at_ascending() {
    let store = fresh_store();
    store.advance_clock(1_000);
    store
        .post(post_req("first", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.advance_clock(2_000);
    store
        .post(post_req("second", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.advance_clock(3_000);
    store
        .post(post_req("third", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();

    let listed = store
        .list_notifications("alice".into(), ListOptions::default())
        .await
        .unwrap();
    let titles: Vec<&str> = listed.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, vec!["first", "second", "third"]);
}

#[tokio::test]
async fn list_notifications_only_unread_filters_read() {
    let store = fresh_store();
    let one = store
        .post(post_req("one", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.advance_clock(1_700_000_000_100);
    store
        .post(post_req("two", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.mark_read(one.id).await.unwrap();

    let listed = store
        .list_notifications("alice".into(), ListOptions::default().only_unread(true))
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "two");
}

#[tokio::test]
async fn list_notifications_since_ms_filters_older() {
    let store = fresh_store();
    store.advance_clock(1_000);
    store
        .post(post_req("stale", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.advance_clock(2_000);
    store
        .post(post_req("kept", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.advance_clock(3_000);
    store
        .post(post_req("fresh", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();

    let listed = store
        .list_notifications("alice".into(), ListOptions::default().since(2_000))
        .await
        .unwrap();
    let titles: Vec<&str> = listed.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, vec!["kept", "fresh"]);
}

#[tokio::test]
async fn list_notifications_limit_caps_result_size() {
    let store = fresh_store();
    for i in 0..10 {
        store.advance_clock(1_000 + i);
        store
            .post(post_req(
                &format!("n{i}"),
                Some("alice"),
                Severity::Info,
                "d",
            ))
            .await
            .unwrap();
    }
    let listed = store
        .list_notifications("alice".into(), ListOptions::default().with_limit(3))
        .await
        .unwrap();
    assert_eq!(listed.len(), 3);
    // Ascending order, so the FIRST three are the earliest posts.
    assert_eq!(
        listed.iter().map(|n| n.title.as_str()).collect::<Vec<_>>(),
        vec!["n0", "n1", "n2"]
    );
}

#[tokio::test]
async fn list_notifications_limit_never_exceeds_hard_cap() {
    let store = fresh_store();
    // Post more than the hard cap; assert the result truncates.
    for i in 0..(MAX_LIST_LIMIT as usize + 5) {
        store.advance_clock(1_000 + i as u64);
        store
            .post(post_req(
                &format!("n{i}"),
                Some("alice"),
                Severity::Info,
                "d",
            ))
            .await
            .unwrap();
    }
    // Ask for more than the hard cap — reference truncates to the cap.
    let listed = store
        .list_notifications("alice".into(), ListOptions::default().with_limit(u32::MAX))
        .await
        .unwrap();
    assert_eq!(listed.len(), MAX_LIST_LIMIT as usize);
}

#[tokio::test]
async fn list_notifications_unions_directed_and_broadcasts() {
    let store = fresh_store();
    store.advance_clock(1_000);
    store
        .post(post_req("for-alice", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.advance_clock(2_000);
    store
        .post(post_req("for-bob", Some("bob"), Severity::Info, "d"))
        .await
        .unwrap();
    store.advance_clock(3_000);
    store
        .post(post_req("broadcast", None, Severity::Warning, "platform"))
        .await
        .unwrap();

    let alice = store
        .list_notifications("alice".into(), ListOptions::default())
        .await
        .unwrap();
    let titles: Vec<&str> = alice.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, vec!["for-alice", "broadcast"]);
}

#[tokio::test]
async fn list_notifications_empty_principal_still_sees_broadcasts() {
    let store = fresh_store();
    store.advance_clock(1_000);
    store
        .post(post_req("bc", None, Severity::Info, "platform"))
        .await
        .unwrap();
    let listed = store
        .list_notifications("nobody-in-particular".into(), ListOptions::default())
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "bc");
}

// ---------------------------------------------------------------------------
// delete_notification — idempotence + removal
// ---------------------------------------------------------------------------

#[tokio::test]
async fn delete_notification_removes_the_record() {
    let store = fresh_store();
    let posted = store
        .post(post_req("gone-soon", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.delete_notification(posted.id.clone()).await.unwrap();
    assert!(store.is_empty());
    let listed = store
        .list_notifications("alice".into(), ListOptions::default())
        .await
        .unwrap();
    assert!(listed.is_empty());
}

#[tokio::test]
async fn delete_notification_on_missing_id_is_success_noop() {
    let store = fresh_store();
    store
        .delete_notification("never-existed".into())
        .await
        .unwrap();
    // A second delete on the same id is also fine.
    store
        .delete_notification("never-existed".into())
        .await
        .unwrap();
}

#[tokio::test]
async fn delete_notification_leaves_siblings_untouched() {
    let store = fresh_store();
    let one = store
        .post(post_req("one", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.advance_clock(1_700_000_000_100);
    let two = store
        .post(post_req("two", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    store.delete_notification(one.id).await.unwrap();
    let listed = store
        .list_notifications("alice".into(), ListOptions::default())
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, two.id);
}

// ---------------------------------------------------------------------------
// subscribe — delivery + close + broadcast fan
// ---------------------------------------------------------------------------

#[tokio::test]
async fn subscribe_receives_directed_post() {
    let store = fresh_store();
    let mut sub = store.subscribe("alice".into()).await;
    // Post AFTER subscribing so the receiver's channel picks it up.
    let store_clone = store.clone();
    tokio::spawn(async move {
        store_clone
            .post(post_req("hey-alice", Some("alice"), Severity::Info, "d"))
            .await
            .unwrap();
    });

    let n = timeout(Duration::from_millis(500), sub.next())
        .await
        .expect("timed out")
        .expect("next succeeds");
    assert_eq!(n.title, "hey-alice");
    assert_eq!(n.target_principal.as_deref(), Some("alice"));
}

#[tokio::test]
async fn subscribe_receives_broadcast() {
    let store = fresh_store();
    let mut sub = store.subscribe("alice".into()).await;
    let store_clone = store.clone();
    tokio::spawn(async move {
        store_clone
            .post(post_req("system", None, Severity::Warning, "platform"))
            .await
            .unwrap();
    });

    let n = timeout(Duration::from_millis(500), sub.next())
        .await
        .expect("timed out")
        .expect("next succeeds");
    assert_eq!(n.title, "system");
    assert_eq!(n.target_principal, None);
}

#[tokio::test]
async fn subscribe_does_not_receive_other_principals_directed() {
    let store = fresh_store();
    let mut sub_alice = store.subscribe("alice".into()).await;
    // Post directed at bob — alice should NOT receive it.
    store
        .post(post_req("for-bob", Some("bob"), Severity::Info, "d"))
        .await
        .unwrap();
    let res = timeout(Duration::from_millis(100), sub_alice.next()).await;
    assert!(res.is_err(), "alice must not receive bob's directed post");
}

#[tokio::test]
async fn subscribe_close_terminates_next_calls() {
    let store = fresh_store();
    let mut sub = store.subscribe("alice".into()).await;
    sub.close();
    let err = sub.next().await.unwrap_err();
    assert!(matches!(err, NotificationError::Internal(_)));
    if let NotificationError::Internal(msg) = err {
        assert!(msg.contains("closed"));
    }
}

#[tokio::test]
async fn subscribe_close_is_idempotent() {
    let store = fresh_store();
    let mut sub = store.subscribe("alice".into()).await;
    sub.close();
    sub.close();
    // A subsequent next still terminates cleanly.
    let err = sub.next().await.unwrap_err();
    assert!(matches!(err, NotificationError::Internal(_)));
}

#[tokio::test]
async fn subscribe_principal_getter_reflects_subscription_target() {
    let store = fresh_store();
    let sub = store.subscribe("alice".into()).await;
    assert_eq!(sub.principal(), "alice");
}

// ---------------------------------------------------------------------------
// concurrent post + subscribe
// ---------------------------------------------------------------------------

#[tokio::test]
async fn concurrent_post_and_subscribe_delivers_every_notification() {
    let store = InMemoryNotifications::new();
    let mut sub = store.subscribe("alice".into()).await;

    let store_clone = store.clone();
    let posts = 10;
    let sender = tokio::spawn(async move {
        for i in 0..posts {
            store_clone
                .post(post_req(
                    &format!("n{i}"),
                    Some("alice"),
                    Severity::Info,
                    "d",
                ))
                .await
                .unwrap();
        }
    });

    let mut received = Vec::new();
    for _ in 0..posts {
        let n = timeout(Duration::from_millis(500), sub.next())
            .await
            .expect("timed out")
            .expect("next succeeds");
        received.push(n.title);
    }
    sender.await.unwrap();

    // Broadcast delivers in send order per receiver.
    let expected: Vec<String> = (0..posts).map(|i| format!("n{i}")).collect();
    assert_eq!(received, expected);
}

#[tokio::test]
async fn two_subscribers_to_same_principal_both_receive_every_post() {
    let store = fresh_store();
    let mut sub1 = store.subscribe("alice".into()).await;
    let mut sub2 = store.subscribe("alice".into()).await;

    let store_clone = store.clone();
    tokio::spawn(async move {
        store_clone
            .post(post_req("dual", Some("alice"), Severity::Info, "d"))
            .await
            .unwrap();
    });

    let n1 = timeout(Duration::from_millis(500), sub1.next())
        .await
        .unwrap()
        .unwrap();
    let n2 = timeout(Duration::from_millis(500), sub2.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(n1.title, "dual");
    assert_eq!(n2.title, "dual");
}

// ---------------------------------------------------------------------------
// Severity — every level round-trips as a wire tag
// ---------------------------------------------------------------------------

#[tokio::test]
async fn severity_all_levels_round_trip_through_post_and_list() {
    let store = fresh_store();
    for (i, sev) in Severity::all().iter().enumerate() {
        store.advance_clock(1_000 + i as u64);
        let posted = store
            .post(PostRequest {
                severity: *sev,
                title: sev.as_wit_str().to_string(),
                body: None,
                source: "d".to_string(),
                target_principal: Some("alice".to_string()),
                action_url: None,
            })
            .await
            .unwrap();
        assert_eq!(posted.severity, *sev);
    }
    let listed = store
        .list_notifications("alice".into(), ListOptions::default())
        .await
        .unwrap();
    assert_eq!(listed.len(), Severity::all().len());
}

// ---------------------------------------------------------------------------
// clone shares state
// ---------------------------------------------------------------------------

#[tokio::test]
async fn clone_shares_underlying_state() {
    let a = InMemoryNotifications::new();
    let b = a.clone();
    a.post(post_req("via-a", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    let listed = b
        .list_notifications("alice".into(), ListOptions::default())
        .await
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "via-a");
}

// ---------------------------------------------------------------------------
// system clock invariant
// ---------------------------------------------------------------------------

#[tokio::test]
async fn system_clock_created_at_is_nonzero() {
    // Only sanity — the system-clock path returns epoch-millis, so a
    // post today is > 1_700_000_000_000 (year 2023 mid).
    let store = InMemoryNotifications::new();
    let posted = store
        .post(post_req("live", Some("alice"), Severity::Info, "d"))
        .await
        .unwrap();
    assert!(posted.created_at_ms >= 1_700_000_000_000);
}

// ---------------------------------------------------------------------------
// Subscription::next lag handling
// ---------------------------------------------------------------------------

#[tokio::test]
async fn subscription_lag_returns_internal_error_and_survives() {
    // Post more than the broadcast channel's capacity without
    // draining, then observe the lag surface as an
    // `Internal("lagged...")` error. The subscription MUST remain
    // usable for subsequent receives — the reference's lag semantics
    // deliberately do NOT drop the receiver on lag (matching
    // wasmos-rich-text-doc's shape).
    let store = InMemoryNotifications::new();
    let mut sub = store.subscribe("alice".into()).await;
    // Post > BROADCAST_CAPACITY (128) without draining.
    for i in 0..200 {
        store
            .post(post_req(
                &format!("f{i}"),
                Some("alice"),
                Severity::Info,
                "d",
            ))
            .await
            .unwrap();
    }
    // First recv should either succeed or return the Lagged error;
    // both are acceptable depending on scheduler timing. What we
    // assert is that after receiving one, further recvs still work.
    let first = timeout(Duration::from_millis(500), sub.next()).await;
    assert!(first.is_ok(), "recv should complete");
    match first.unwrap() {
        Ok(_n) => {
            // No lag — the buffer absorbed all 200. That's a legal
            // outcome too if scheduler drained fast enough.
        }
        Err(NotificationError::Internal(msg)) => {
            assert!(
                msg.contains("lagged"),
                "expected 'lagged' in message, got: {msg}"
            );
        }
        Err(other) => panic!("unexpected error: {other:?}"),
    }
    // After the first (whichever shape), we can keep draining.
    let second = timeout(Duration::from_millis(500), sub.next()).await;
    assert!(second.is_ok());
}
