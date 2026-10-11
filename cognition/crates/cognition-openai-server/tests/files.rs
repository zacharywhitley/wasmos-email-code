//! /v1/files integration tests. All exercise the
//! InMemoryFileStore that ServerState carries by default.

use std::sync::Arc;

use axum::body::to_bytes;
use axum::http::{header, Request, StatusCode};
use cognition_openai_server::{router, FileDeletionResponse, FileListResponse, FileObject, ServerState};
use serde_json::Value;
use tower::ServiceExt;

fn empty_state() -> Arc<ServerState> {
    Arc::new(ServerState::new())
}

/// Build a valid multipart/form-data body for a file upload:
/// two parts (`file` + `purpose`) with a stable boundary
/// tests can compose against.
fn multipart_body(
    boundary: &str,
    file_bytes: &[u8],
    filename: &str,
    file_content_type: &str,
    purpose: &str,
) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(format!("Content-Type: {file_content_type}\r\n\r\n").as_bytes());
    body.extend_from_slice(file_bytes);
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"purpose\"\r\n\r\n",
    );
    body.extend_from_slice(purpose.as_bytes());
    body.extend_from_slice(b"\r\n");
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}

async fn upload(
    app: axum::Router,
    bytes: &[u8],
    filename: &str,
    content_type: &str,
    purpose: &str,
) -> (StatusCode, Value) {
    let boundary = "boundary-alpha";
    let body = multipart_body(boundary, bytes, filename, content_type, purpose);
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/files")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let body_bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    let parsed: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
    (status, parsed)
}

async fn get_json(app: axum::Router, path: &str) -> (StatusCode, Value) {
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(path)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let body = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

async fn delete_json(app: axum::Router, path: &str) -> (StatusCode, Value) {
    let resp = app
        .oneshot(
            Request::builder()
                .method("DELETE")
                .uri(path)
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let status = resp.status();
    let body = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    (status, serde_json::from_slice(&body).unwrap_or(Value::Null))
}

#[tokio::test]
async fn upload_returns_file_object_with_generated_id() {
    let state = empty_state();
    let app = router(state);
    let (status, body) = upload(
        app,
        b"hello world",
        "example.txt",
        "text/plain",
        "assistants",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let f: FileObject = serde_json::from_value(body).unwrap();
    assert!(f.id.starts_with("file-"), "id must be file-<uuid>: {}", f.id);
    assert_eq!(f.object, "file");
    assert_eq!(f.bytes, 11);
    assert_eq!(f.filename, "example.txt");
    assert_eq!(f.purpose, "assistants");
}

#[tokio::test]
async fn upload_without_file_part_returns_400() {
    let state = empty_state();
    let app = router(state);
    let boundary = "b";
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"purpose\"\r\n\r\n",
    );
    body.extend_from_slice(b"assistants\r\n");
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/files")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(resp.into_body(), 4096).await.unwrap();
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    let msg = parsed
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(msg.contains("file"), "err must name missing part: {msg}");
}

#[tokio::test]
async fn upload_without_purpose_part_returns_400() {
    let state = empty_state();
    let app = router(state);
    let boundary = "b";
    let mut body = Vec::new();
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"file\"; filename=\"a.txt\"\r\nContent-Type: text/plain\r\n\r\nhi\r\n",
    );
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/files")
                .header(
                    header::CONTENT_TYPE,
                    format!("multipart/form-data; boundary={boundary}"),
                )
                .body(axum::body::Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(resp.into_body(), 4096).await.unwrap();
    let parsed: Value = serde_json::from_slice(&body).unwrap();
    let msg = parsed
        .get("error")
        .and_then(|e| e.get("message"))
        .and_then(|v| v.as_str())
        .unwrap_or("");
    assert!(msg.contains("purpose"), "err must name missing part: {msg}");
}

#[tokio::test]
async fn list_returns_uploaded_files() {
    let state = empty_state();
    let app = router(state);
    upload(app.clone(), b"one", "a.txt", "text/plain", "assistants").await;
    upload(app.clone(), b"two", "b.txt", "text/plain", "assistants").await;
    let (status, body) = get_json(app, "/v1/files").await;
    assert_eq!(status, StatusCode::OK);
    let list: FileListResponse = serde_json::from_value(body).unwrap();
    assert_eq!(list.object, "list");
    assert_eq!(list.data.len(), 2);
}

#[tokio::test]
async fn list_respects_purpose_filter() {
    let state = empty_state();
    let app = router(state);
    upload(app.clone(), b"one", "a.txt", "text/plain", "assistants").await;
    upload(app.clone(), b"two", "b.txt", "text/plain", "fine-tune").await;
    let (_, body) = get_json(app.clone(), "/v1/files?purpose=assistants").await;
    let list: FileListResponse = serde_json::from_value(body).unwrap();
    assert_eq!(list.data.len(), 1);
    assert_eq!(list.data[0].purpose, "assistants");
    let (_, body2) = get_json(app, "/v1/files?purpose=fine-tune").await;
    let list2: FileListResponse = serde_json::from_value(body2).unwrap();
    assert_eq!(list2.data.len(), 1);
    assert_eq!(list2.data[0].purpose, "fine-tune");
}

#[tokio::test]
async fn retrieve_returns_metadata_for_existing_id() {
    let state = empty_state();
    let app = router(state);
    let (_, upload_body) = upload(
        app.clone(),
        b"hello",
        "greet.txt",
        "text/plain",
        "assistants",
    )
    .await;
    let uploaded: FileObject = serde_json::from_value(upload_body).unwrap();

    let (status, body) = get_json(app, &format!("/v1/files/{}", uploaded.id)).await;
    assert_eq!(status, StatusCode::OK);
    let retrieved: FileObject = serde_json::from_value(body).unwrap();
    assert_eq!(retrieved.id, uploaded.id);
    assert_eq!(retrieved.filename, "greet.txt");
}

#[tokio::test]
async fn retrieve_returns_404_for_unknown_id() {
    let state = empty_state();
    let app = router(state);
    let (status, body) = get_json(app, "/v1/files/file-does-not-exist").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body.get("error")
            .and_then(|e| e.get("code"))
            .and_then(|v| v.as_str()),
        Some("file_not_found")
    );
}

#[tokio::test]
async fn content_returns_raw_bytes_with_declared_content_type() {
    let state = empty_state();
    let app = router(state);
    let (_, upload_body) = upload(
        app.clone(),
        b"raw bytes payload",
        "raw.bin",
        "application/octet-stream",
        "user_data",
    )
    .await;
    let uploaded: FileObject = serde_json::from_value(upload_body).unwrap();

    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri(format!("/v1/files/{}/content", uploaded.id))
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(ct, "application/octet-stream");
    let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024).await.unwrap();
    assert_eq!(bytes.as_ref(), b"raw bytes payload");
}

#[tokio::test]
async fn delete_removes_file_and_returns_deletion_confirmation() {
    let state = empty_state();
    let app = router(state);
    let (_, upload_body) = upload(
        app.clone(),
        b"delete me",
        "goodbye.txt",
        "text/plain",
        "assistants",
    )
    .await;
    let uploaded: FileObject = serde_json::from_value(upload_body).unwrap();

    let (status, body) = delete_json(app.clone(), &format!("/v1/files/{}", uploaded.id)).await;
    assert_eq!(status, StatusCode::OK);
    let deletion: FileDeletionResponse = serde_json::from_value(body).unwrap();
    assert_eq!(deletion.id, uploaded.id);
    assert_eq!(deletion.object, "file");
    assert!(deletion.deleted);

    // Retrieve now 404s.
    let (retrieved_status, _) = get_json(app, &format!("/v1/files/{}", uploaded.id)).await;
    assert_eq!(retrieved_status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn delete_returns_404_for_unknown_id() {
    let state = empty_state();
    let app = router(state);
    let (status, body) = delete_json(app, "/v1/files/file-does-not-exist").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(
        body.get("error")
            .and_then(|e| e.get("code"))
            .and_then(|v| v.as_str()),
        Some("file_not_found")
    );
}

#[tokio::test]
async fn oversized_upload_returns_file_too_large() {
    // 32 MiB + 1 byte hits the hard cap.
    let state = empty_state();
    let app = router(state);
    let big = vec![0u8; 32 * 1024 * 1024 + 1];
    let (status, body) = upload(
        app,
        &big,
        "big.bin",
        "application/octet-stream",
        "user_data",
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body.get("error")
            .and_then(|e| e.get("code"))
            .and_then(|v| v.as_str()),
        Some("file_too_large")
    );
}

#[tokio::test]
async fn files_endpoint_respects_auth_middleware() {
    // With Bearer auth on, /v1/files must gate.
    use cognition_openai_server::AuthPolicy;
    let state = Arc::new(ServerState::new().with_auth(AuthPolicy::bearer(["sk-good".into()])));
    let app = router(state);
    // No token — reject.
    let resp = app
        .oneshot(
            Request::builder()
                .method("GET")
                .uri("/v1/files")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
}
