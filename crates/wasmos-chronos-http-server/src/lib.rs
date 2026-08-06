//! HTTP server counterpart to
//! [`wasmos_chronos_browser_delegate::wasi_http::WasiHttpBackend`],
//! serving the wire format defined in
//! [`wasmos_chronos_browser_delegate::wire`] (ADR-0015 §Rollout S7
//! real-transport landing). A remote WasmOS node stands this up in
//! front of a local [`ChronosStore`] and browser-side callers reach
//! it via `POST <endpoint>/<procedure>` — same envelope on both
//! sides, no ceremony beyond `axum::serve`.
//!
//! # Wire contract
//!
//! Owned entirely by
//! [`wasmos_chronos_browser_delegate::wire`]. This crate re-exports
//! it as [`wire`] for callers who only want the schema:
//!
//! - `POST /create-job` — [`wire::CreateJobRequest`] →
//!   [`wire::CreateJobResponse`]. `SchedulerError` in the body
//!   projects to the status from [`wire::status_for_error`].
//! - `POST /get-job` — [`wire::GetJobRequest`] →
//!   [`wire::GetJobResponse`] (`job: None` when the id is unknown;
//!   `200 OK` still, not `404`).
//! - `POST /list-jobs` — [`wire::ListJobsRequest`] →
//!   [`wire::ListJobsResponse`].
//!
//! Additional procedures on the delegate's `RemoteChronosBackend`
//! trait (`update-job`, `pause-job`, `resume-job`, `delete-job`,
//! `cancel-execution`) return `501 Not Implemented` today — see
//! the crate README §Deferred; they wire up once the delegate side
//! adds their wire types.
//!
//! # Booting the server
//!
//! ```no_run
//! use std::sync::Arc;
//! use wasmos_chronos::store::InMemoryStore;
//!
//! # async fn boot() -> std::io::Result<()> {
//! let store = Arc::new(InMemoryStore::new());
//! let listener = tokio::net::TcpListener::bind("127.0.0.1:9871").await?;
//! wasmos_chronos_http_server::serve(store, listener).await
//! # }
//! ```
//!
//! # Backend choice
//!
//! [`serve`] / [`router`] accept `Arc<dyn ChronosStore>` — plug in
//! [`InMemoryStore`](wasmos_chronos::store::InMemoryStore) for
//! ephemeral tests, `SqliteStore` for a persistent single-node
//! flavor, or `OpenRaftChronosStore` (from
//! `wasmos-chronos-openraft-store`) for a replicated one. This
//! crate has no opinion about durability — it's a thin projection
//! of the store surface onto the wire.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};

use wasmos_chronos::store::{ChronosStore, JobsFilter};
use wasmos_chronos::types::SchedulerError;

// Re-exports so a server-side embedder only needs this one crate.
pub use wasmos_chronos_browser_delegate::wire;

/// Router carrying every procedure route (`/create-job`, `/get-job`,
/// `/list-jobs`, …) backed by `store`. Compose with your own
/// middleware / auth layer via [`axum::Router::layer`] before
/// serving.
///
/// # State
///
/// The router holds `Arc<dyn ChronosStore>` internally. Clones share
/// the same underlying store — safe under concurrent axum-worker
/// dispatch because [`ChronosStore`] is `Send + Sync`.
#[must_use]
pub fn router(store: Arc<dyn ChronosStore>) -> Router {
    Router::new()
        .route("/create-job", post(handle_create_job))
        .route("/get-job", post(handle_get_job))
        .route("/list-jobs", post(handle_list_jobs))
        // Deferred procedures (see crate README §Deferred): return
        // 501 with a structured `SchedulerError::UnsupportedGuarantee`
        // so the client-side WasiHttpBackend's status-mapping table
        // surfaces a stable variant + reason.
        .route("/update-job", post(handle_unimplemented))
        .route("/pause-job", post(handle_unimplemented))
        .route("/resume-job", post(handle_unimplemented))
        .route("/delete-job", post(handle_unimplemented))
        .route("/cancel-execution", post(handle_unimplemented))
        // Same fall-through for any other unrecognized procedure name
        // a client might POST — better than axum's default 404 HTML
        // page because it carries the wire-format error envelope.
        .fallback(post(handle_unknown_procedure))
        .with_state(store)
}

/// Bind + serve a fully wired router on `listener`. Runs until the
/// listener drops or the process exits. See [`router`] for a shape
/// that composes with other axum middleware.
pub async fn serve(
    store: Arc<dyn ChronosStore>,
    listener: tokio::net::TcpListener,
) -> std::io::Result<()> {
    axum::serve(listener, router(store)).await
}

// ---------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------

async fn handle_create_job(
    State(store): State<Arc<dyn ChronosStore>>,
    Json(req): Json<wire::CreateJobRequest>,
) -> Response {
    match store.create_job(req.spec, req.created_by, req.now) {
        Ok(job) => Json(wire::CreateJobResponse { job }).into_response(),
        Err(err) => error_response(&err),
    }
}

async fn handle_get_job(
    State(store): State<Arc<dyn ChronosStore>>,
    Json(req): Json<wire::GetJobRequest>,
) -> Response {
    match store.get_job(req.id) {
        Ok(job) => Json(wire::GetJobResponse { job }).into_response(),
        Err(err) => error_response(&err),
    }
}

async fn handle_list_jobs(
    State(store): State<Arc<dyn ChronosStore>>,
    Json(req): Json<wire::ListJobsRequest>,
) -> Response {
    let filter: JobsFilter = req.into();
    match store.list_jobs(filter) {
        Ok(page) => Json(wire::ListJobsResponse {
            jobs: page.jobs,
            page: page.page,
        })
        .into_response(),
        Err(err) => error_response(&err),
    }
}

async fn handle_unimplemented() -> Response {
    error_response(&SchedulerError::UnsupportedGuarantee(
        "chronos-http-server: this procedure is not wired in the current \
         landing (see crate README §Deferred); no wire-format types are \
         published for it in wasmos-chronos-browser-delegate::wire yet."
            .into(),
    ))
}

async fn handle_unknown_procedure() -> Response {
    error_response(&SchedulerError::UnsupportedGuarantee(
        "chronos-http-server: unknown procedure — the wire spec only \
         defines create-job / get-job / list-jobs (see \
         wasmos-chronos-browser-delegate::wire)."
            .into(),
    ))
}

/// Encode a [`SchedulerError`] into an HTTP response using the
/// symmetric status-mapping table
/// [`wire::status_for_error`]. Body is the `SchedulerError` itself
/// (serde-tagged), matching the shape the client-side
/// [`wasmos_chronos_browser_delegate::wasi_http::WasiHttpBackend`]
/// expects for structured decode.
fn error_response(err: &SchedulerError) -> Response {
    let status = StatusCode::from_u16(wire::status_for_error(err))
        .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(err.clone())).into_response()
}
