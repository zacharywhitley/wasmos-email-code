//! `authz-policy-server` — the axum backend for the `examples/authz-policy`
//! demo. Loads `examples/policy/document-editor.policy` at startup,
//! wires it as the [`RuntimeAuth`] (in place of
//! [`wasmos_auth::DevProvider`]), and exposes a small pair of
//! `require!`-gated routes that the demo browser (or curl) can hit.
//!
//! Ships as an example binary on `wasmos-policy` rather than as its own
//! workspace member — mirrors the layout of
//! `identity-local/examples/auth_local_server.rs` (D-015 Phase-1) and
//! `identity-oidc/examples/auth_oidc_server.rs` (D-015 Phase-1 PR-5).
//!
//! # Run
//!
//! ```sh
//! cargo run --example authz-policy-server -p wasmos-policy
//! ```
//!
//! Listens on `127.0.0.1:8095`. Uses `identity-local` for
//! authentication so a browser can sign in as `alice` (editor) or
//! `bob` (admin) and exercise the policy.
//!
//! # Policy in effect
//!
//! ```text
//! policy "document-editor" {
//!     allow document.read(id)
//!         if principal.role == "editor" or principal.role == "admin"
//!     allow document.write(id)
//!         if principal.role == "admin"
//!         or (principal.role == "editor" and resource.owner == principal.id)
//!     deny document.write(id) if resource.locked == "true"
//! }
//! ```
//!
//! # Routes
//!
//! - `POST /demo/document/{id}/read` — gated on `document.read`.
//! - `POST /demo/document/{id}/write` — gated on `document.write`.
//!
//! Both routes attach a small [`ContextEntry`] set that names the
//! signed-in user's role (`editor` for alice, `admin` for bob) and the
//! current document's owner + locked flag from an in-memory fixture
//! table. See [`demo_document_context`].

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

const LISTEN_ADDR: &str = "127.0.0.1:8095";
/// Seeded users the frontend / curl-driver nudges the visitor toward
/// on first load. `alice` is an editor and owns `doc-alice`; `bob` is
/// an admin.
const SEED_USERS: &[(&str, &str, &str)] = &[
    ("alice", "sekret", "editor"),
    ("bob", "sekret", "admin"),
];

/// The example fixture "document table" the demo evaluates policy
/// against. Not a real store — a hard-coded triplet of
/// `(id, owner, locked)` rows so a browser can watch the deny-override
/// path fire on `doc-locked`.
const FIXTURE_DOCUMENTS: &[(&str, &str, &str)] = &[
    ("doc-alice", "alice", "false"),
    ("doc-bob", "bob", "false"),
    ("doc-locked", "alice", "true"),
];

/// The compiled DSL — see the module docstring for the source.
const POLICY_SRC: &str = include_str!("policy/document-editor.policy");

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

    // The policy DSL provider — parses + compiles the include_str'd
    // source at startup. A compile failure here aborts the server;
    // a real deployment would hot-reload from disk with a fallback to
    // the last-good policy.
    let policy = PolicyProvider::from_source(POLICY_SRC)?;
    tracing::info!(
        policy = %policy.compiled().policy.name,
        rules = policy.compiled().policy.rules.len(),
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
        .layer(Extension(auth));

    let router = install_local(app_routes, config)
        .layer(cors_for_local_vite())
        .layer(Extension(store))
        .layer(Extension(layer));

    let listener = TcpListener::bind(LISTEN_ADDR).await?;
    tracing::info!("authz-policy-server listening on http://{LISTEN_ADDR}");
    for (name, pw, role) in SEED_USERS {
        tracing::info!("seeded user: {name} / {pw}  (role: {role})");
    }
    for (id, owner, locked) in FIXTURE_DOCUMENTS {
        tracing::info!("fixture doc: {id}  owner={owner}  locked={locked}");
    }
    axum::serve(listener, router).await?;
    Ok(())
}

/// Build the [`ContextEntry`] set the policy predicate reads from —
/// the signed-in principal's `role` claim and the target document's
/// `owner` + `locked` fields. Kept as a helper so tests / a future
/// second route can reuse the mapping.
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

fn cors_for_local_vite() -> tower_http::cors::CorsLayer {
    tower_http::cors::CorsLayer::new()
        .allow_origin("http://localhost:5305".parse::<HeaderValue>().unwrap())
        .allow_credentials(true)
        .allow_headers(tower_http::cors::AllowHeaders::mirror_request())
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
}
