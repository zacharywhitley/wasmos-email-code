//! Gmail Pub/Sub push webhook parsing.

use wasmos_email_provider_gmail::parse_push_envelope;

#[test]
fn decodes_standard_pubsub_envelope() {
    // Realistic envelope:
    //   { "message": { "data": "base64(inner)", "messageId": "123" },
    //     "subscription": "projects/foo/subscriptions/bar" }
    // where inner = {"emailAddress":"me@example.com","historyId":"42"}
    let inner = br#"{"emailAddress":"me@example.com","historyId":"42"}"#;
    use base64::Engine as _;
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(inner);
    let env = serde_json::json!({
        "message": {
            "data": data_b64,
            "messageId": "123",
        },
        "subscription": "projects/foo/subscriptions/bar",
    });
    let body = serde_json::to_vec(&env).unwrap();
    let notif = parse_push_envelope(&body).expect("parse");
    assert_eq!(notif.email_address, "me@example.com");
    assert_eq!(notif.history_id, "42");
}

#[test]
fn decodes_envelope_with_numeric_history_id() {
    let inner = br#"{"emailAddress":"a@b","historyId":9876}"#;
    use base64::Engine as _;
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(inner);
    let env = serde_json::json!({ "message": { "data": data_b64 } });
    let body = serde_json::to_vec(&env).unwrap();
    let notif = parse_push_envelope(&body).unwrap();
    assert_eq!(notif.history_id, "9876");
}

#[test]
fn rejects_missing_message_field() {
    let body = br#"{"subscription":"x"}"#;
    assert!(parse_push_envelope(body).is_err());
}

#[tokio::test]
async fn webhook_dispatch_records_notification_in_sink() {
    use wasmos_email_provider_gmail::{dispatch_webhook, RecordingSink};
    let inner = br#"{"emailAddress":"x@y","historyId":"1"}"#;
    use base64::Engine as _;
    let data_b64 = base64::engine::general_purpose::STANDARD.encode(inner);
    let env = serde_json::json!({ "message": { "data": data_b64 } });
    let body = serde_json::to_vec(&env).unwrap();
    let sink = RecordingSink::default();
    let status = dispatch_webhook(&body, &sink).await;
    assert_eq!(status, http::StatusCode::NO_CONTENT);
    let recorded = sink.notifications.lock().await;
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].email_address, "x@y");
    assert_eq!(recorded[0].history_id, "1");
}

#[tokio::test]
async fn webhook_dispatch_returns_400_on_bad_envelope() {
    use wasmos_email_provider_gmail::{dispatch_webhook, RecordingSink};
    let sink = RecordingSink::default();
    let status = dispatch_webhook(b"not json", &sink).await;
    assert_eq!(status, http::StatusCode::BAD_REQUEST);
    assert_eq!(sink.notifications.lock().await.len(), 0);
}
