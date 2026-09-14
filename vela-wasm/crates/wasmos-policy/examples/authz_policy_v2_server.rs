//! `authz-policy-v2-server` — the axum backend for a D-017 Phase-2
//! demo. Sibling to `authz-policy-server` (the Phase-1 example on port
//! 8095); exercises the Phase-2 grammar extensions from
//! `examples/policy/document-editor-v2.policy`:
//!
//!   - Per-policy versioning (`policy "..." version "..."`)
//!   - Import of the auto-registered `std/roles` predicate library
//!   - Richer wildcards (`document.*(*)` for the emergency-override rule)
//!   - Temporal caveats (`until 24h`, `until "2030-01-01T00:00:00Z"`,
//!     `while context.online == true`)
//!
//! # Run
//!
//! ```sh
//! cargo run --example authz-policy-v2-server -p wasmos-policy
//! ```
//!
//! Listens on `127.0.0.1:8096` (Phase-1 server sits on 8095). Uses
//! `identity-local` for authentication so a browser can sign in as
//! `alice` (editor) or `bob` (admin) and exercise the Phase-2 policy.
//!
//! # Routes
//!
//! - `POST /demo/document/{id}/read` — gated on `document.read`.
//! - `POST /demo/document/{id}/write` — gated on `document.write`.
//! - `POST /demo/document/{id}/approve` — gated on `document.approve`
//!   (only the wildcard emergency-override rule matches this operation).

use std::sync::Arc;

use axum::{
    extract::{Extension, Path},
    http::{HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde_json::json;
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

use identity_local::{install_local, InMemoryStore, LocalConfig, LocalIdentityStore};
use wasmos_auth::{
    require,
    session::{SessionLayer, SigningKey},
    ContextEntry, Principal, SharedAuth,
};
use wasmos_policy::PolicyProvider;

const LISTEN_ADDR: &str = "127.0.0.1:8096";

/// Seeded users. `alice` is an editor and owns `doc-alice`; `bob` is
/// an admin; `carol` is an admin in "emergency" mode to exercise the
/// `until 24h` break-glass rule.
const SEED_USERS: &[(&str, &str, &str)] = &[
    ("alice", "sekret", "editor"),
    ("bob", "sekret", "admin"),
    ("carol", "sekret", "emergency"),
];

/// Fixture document table: `(id, owner, locked)`. `doc-locked` is
/// locked so the `deny document.write(id) if resource.locked ==
/// "true"` deny-override fires.
const FIXTURE_DOCUMENTS: &[(&str, &str, &str)] = &[
    ("doc-alice", "alice", "false"),
    ("doc-bob", "bob", "false"),
    ("doc-locked", "alice", "true"),
];

const POLICY_SRC: &str = include_str!("policy/document-editor-v2.policy");

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let store = Arc::new(InMemoryStore::default());
    for (name, pw, role) in SEED_USERS {
        match store.create_user(name, pw).await {
            Ok(_) => tracing::info!(user = name, role = role, "seeded user"),
            Err(identity_local::IdentityError::AlreadyExists(_)) => {}
            Err(e) => return Err(format!("failed to seed user {name}: {e}").into()),
        }
    }

    let layer = SessionLayer::new(SigningKey::generate()).insecure_for_local_dev();

    let policy = PolicyProvider::from_source(POLICY_SRC)?;
    tracing::info!(
        policy = %policy.compiled().policy.name,
        version = %policy.version().unwrap_or("<none>"),
        rules = policy.compiled().policy.rules.len(),
        imports = policy.compiled().policy.imports.len(),
        "policy loaded"
    );
    let auth: SharedAuth = Arc::new(policy);

    let config = LocalConfig {
        store: store.clone(),
        layer: layer.clone(),
        dev_mode: true,
    };

    let app_routes = Router::new()
        .route("/demo/document/{id}/read", post(read_handler))
        .route("/demo/document/{id}/write", post(write_handler))
        .route("/demo/document/{id}/approve", post(approve_handler))
        .layer(Extension(auth));

    let router = install_local(app_routes, config)
        .layer(cors_for_local_vite())
        .layer(Extension(store))
        .layer(Extension(layer));

    let listener = TcpListener::bind(LISTEN_ADDR).await?;
    tracing::info!("authz-policy-v2-server listening on http://{LISTEN_ADDR}");
    for (name, pw, role) in SEED_USERS {
        tracing::info!("seeded user: {name} / {pw}  (role: {role})");
    }
    for (id, owner, locked) in FIXTURE_DOCUMENTS {
        tracing::info!("fixture doc: {id}  owner={owner}  locked={locked}");
    }
    axum::serve(listener, router).await?;
    Ok(())
}

/// Build the [`ContextEntry`] set the Phase-2 policy reads: role,
/// resource owner + locked flag, and the session-liveness marker the
/// `while context.online == true` clause gates on.
fn demo_document_context(role: &str, owner: &str, locked: &str) -> Vec<ContextEntry> {
    vec![
        ContextEntry {
            key: Arc::from("principal.role"),
            value: Arc::from(role),
        },
        ContextEntry {
            key: Arc::from("resource.owner"),
            value: Arc::from(owner),
        },
        ContextEntry {
            key: Arc::from("resource.locked"),
            value: Arc::from(locked),
        },
        ContextEntry {
            key: Arc::from("online"),
            value: Arc::from("true"),
        },
    ]
}

fn user_role(id: &str) -> &'static str {
    for (name, _, role) in SEED_USERS {
        if *name == id {
            return role;
        }
    }
    "viewer"
}

fn document_fixture(id: &str) -> Option<(&'static str, &'static str)> {
    for (doc_id, owner, locked) in FIXTURE_DOCUMENTS {
        if *doc_id == id {
            return Some((owner, locked));
        }
    }
    None
}

async fn read_handler(
    principal: Principal,
    Extension(auth): Extension<SharedAuth>,
    Path(id): Path<String>,
) -> Response {
    let role = user_role(&principal.id);
    let Some((owner, locked)) = document_fixture(&id) else {
        return (StatusCode::NOT_FOUND, format!("no such document: {id}")).into_response();
    };
    let context = demo_document_context(role, owner, locked);
    require!(auth, principal.0, "document.read", id.as_str(), context);
    Json(json!({
        "op": "read",
        "document": id,
        "role": role,
        "owner": owner,
        "locked": locked,
    }))
    .into_response()
}

async fn write_handler(
    principal: Principal,
    Extension(auth): Extension<SharedAuth>,
    Path(id): Path<String>,
) -> Response {
    let role = user_role(&principal.id);
    let Some((owner, locked)) = document_fixture(&id) else {
        return (StatusCode::NOT_FOUND, format!("no such document: {id}")).into_response();
    };
    let context = demo_document_context(role, owner, locked);
    require!(auth, principal.0, "document.write", id.as_str(), context);
    Json(json!({
        "op": "write",
        "document": id,
        "role": role,
        "owner": owner,
        "locked": locked,
    }))
    .into_response()
}

/// `document.approve` isn't matched by the standard read/write rules —
/// it only fires the Phase-2 wildcard-operation emergency rule
/// (`allow document.*(*) if roles.is_admin and principal.role ==
/// "emergency" until 24h`).
async fn approve_handler(
    principal: Principal,
    Extension(auth): Extension<SharedAuth>,
    Path(id): Path<String>,
) -> Response {
    let role = user_role(&principal.id);
    let Some((owner, locked)) = document_fixture(&id) else {
        return (StatusCode::NOT_FOUND, format!("no such document: {id}")).into_response();
    };
    let context = demo_document_context(role, owner, locked);
    require!(auth, principal.0, "document.approve", id.as_str(), context);
    Json(json!({
        "op": "approve",
        "document": id,
        "role": role,
        "owner": owner,
        "locked": locked,
    }))
    .into_response()
}

fn cors_for_local_vite() -> tower_http::cors::CorsLayer {
    tower_http::cors::CorsLayer::new()
        .allow_origin("http://localhost:5305".parse::<HeaderValue>().unwrap())
        .allow_credentials(true)
        .allow_headers(tower_http::cors::AllowHeaders::mirror_request())
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
}
