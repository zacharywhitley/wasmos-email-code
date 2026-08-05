//! Boot sequence + HTTP handlers for the G1 daemon skeleton.
//!
//! `serve` spins the runtime via `wasmos_runtime::bootstrap::init`,
//! binds an [`axum`] router to a Unix socket, and blocks until a
//! SIGINT / SIGTERM lands. The router surface at G1 is deliberately
//! minimal:
//!
//!   - `GET /` — health check returning the runtime id + state.
//!   - Everything else — 404 with a body naming G1 as the reason.
//!
//! G2 wires the real procedure surface through
//! `wasmos-component-manager` at `POST /procedures/:name`; G3 adds
//! capability-authority-backed token validation in front of the
//! router. G1 accepts every request.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json};
use axum::routing::{get, post};
use axum::Router;
use serde::Serialize;
use tokio::net::UnixListener;
use tokio::signal::unix::{signal, SignalKind};
use tracing::{info, warn};
use wasmos_runtime::bootstrap::{self, System, SystemState};
use wasmos_sql_types::procedures::{InvocationContext, ProcedureResult};
use wasmos_sql_types::Value;

/// Environment variable that overrides both the CLI `--socket` flag
/// and the XDG default. Historical daemon consulted the same var; kept
/// here so scripts pinning `WASMOS_SOCKET=/path/to.sock` keep working.
pub const SOCKET_ENV_VAR: &str = "WASMOS_SOCKET";

/// Fallback socket path used only when `XDG_RUNTIME_DIR` is unset. The
/// XDG-honoring default lives in [`crate::paths::default_socket_path`];
/// this constant documents the last-resort location for a socket the
/// operator hasn't chosen.
pub const FALLBACK_SOCKET_PATH: &str = "/tmp/tegmentum.sock";

/// Shared handler state. Wraps the runtime `System` in an
/// `Arc<Mutex<..>>` because `System` holds a `duckdb::Connection`
/// (interior `RefCell`s) and is therefore `Send` but not `Sync` —
/// axum requires state types to be `Send + Sync + 'static`. The
/// health handler locks only briefly (id read + state copy) and never
/// awaits while holding the guard, so this stays cheap.
///
/// G2 procedure handlers will reach through this to
/// `system.components()`; G3 handlers to `system.authority()`. Both
/// pull the manager / authority `Arc` out under the lock and drop the
/// guard before awaiting.
#[derive(Clone)]
pub struct AppState {
    system: Arc<Mutex<System>>,
}

impl AppState {
    /// Wrap a live `System` for use as axum state.
    pub fn new(system: System) -> Self {
        Self {
            system: Arc::new(Mutex::new(system)),
        }
    }

    /// Snapshot of the two fields the health endpoint reports. Locks
    /// only for the duration of the read; guard is dropped before
    /// return so downstream handlers see immediate availability.
    pub fn health_snapshot(&self) -> (String, SystemState) {
        let guard = self
            .system
            .lock()
            .expect("wasmos-daemon system mutex poisoned");
        (guard.id().to_string(), guard.state())
    }

    /// Raw access to the `Arc<Mutex<System>>` for downstream stages.
    /// G2 will pull `system.components()` out under the guard; G3
    /// will pull `system.authority()`. G1 has no consumer.
    pub fn system(&self) -> &Arc<Mutex<System>> {
        &self.system
    }
}

/// Body of `GET /`. Small, stable shape: an ops probe wants to grep
/// `"status":"ok"` and nothing else, and the runtime block is there
/// so a curl during triage answers "which runtime am I looking at?".
#[derive(Debug, Serialize)]
pub struct HealthBody {
    pub status: &'static str,
    pub runtime: RuntimeInfo,
}

#[derive(Debug, Serialize)]
pub struct RuntimeInfo {
    pub id: String,
    pub state: &'static str,
}

/// Body of every 404 the G1 router returns. Names the missing surface
/// as a stage marker so a client hitting a not-yet-wired endpoint sees
/// "this isn't a bug, it's the wrong stage" rather than a generic 404.
#[derive(Debug, Serialize)]
pub struct NotImplementedBody {
    pub error: &'static str,
    pub stage: &'static str,
}

/// Build the axum router the daemon serves. Exposed for tests +
/// downstream harnesses that want to drive the surface without a
/// listener.
///
/// Routes:
///   - `GET  /`                          — health snapshot (G1).
///   - `POST /procedures/<full.name>`    — dispatch a CALL through the
///     runtime's `SqlService`; body `{"args": [...]}`. Landed in G2.
///   - anything else                     — 404 with a stage-marked body.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(health))
        .route(
            "/procedures/{name}",
            post(crate::procedures::call_procedure),
        )
        .fallback(not_implemented)
        .with_state(state)
}

/// GET / — 200 + JSON `{"status":"ok","runtime":{"id":..,"state":..}}`.
pub async fn health(State(state): State<AppState>) -> Json<HealthBody> {
    let (id, sys_state) = state.health_snapshot();
    Json(HealthBody {
        status: "ok",
        runtime: RuntimeInfo {
            id,
            state: system_state_str(sys_state),
        },
    })
}

/// Fallback handler. Every route other than `GET /` lands here at G1.
pub async fn not_implemented() -> impl IntoResponse {
    (
        StatusCode::NOT_FOUND,
        Json(NotImplementedBody {
            error: "not-yet-implemented",
            stage: "G1",
        }),
    )
}

fn system_state_str(state: SystemState) -> &'static str {
    match state {
        SystemState::Bootstrapping => "bootstrapping",
        SystemState::Ready => "ready",
        SystemState::Degraded => "degraded",
        SystemState::Failed => "failed",
        SystemState::ShuttingDown => "shutting-down",
        SystemState::Stopped => "stopped",
    }
}

/// Resolve the effective socket path from (env-var, CLI arg, XDG
/// default) in that precedence order. Historical daemon read
/// `WASMOS_SOCKET` before falling back to the CLI flag; preserved here
/// so scripts pinning the env var keep working across the rewrite.
pub fn resolve_socket_path(cli: Option<PathBuf>) -> PathBuf {
    if let Ok(env) = std::env::var(SOCKET_ENV_VAR) {
        return PathBuf::from(env);
    }
    if let Some(p) = cli {
        return p;
    }
    if std::env::var_os("XDG_RUNTIME_DIR").is_some() {
        return crate::paths::default_socket_path();
    }
    PathBuf::from(FALLBACK_SOCKET_PATH)
}

/// Full boot sequence for `wasmos-daemon serve`:
///
///   1. Init the runtime via `bootstrap::init`.
///   2. G3 — mint a bootstrap-admin grant via
///      `CALL wasmos.capabilities.grant(...)` and write its id to
///      the bootstrap-token file (0600). The CLI `issue-token` /
///      `revoke-token` subcommands read the file so operators can
///      run them against a fresh daemon without any prior `export`.
///   3. Unlink any stale socket at `socket_path`, mkdir the parent.
///   4. Bind a `UnixListener`, chmod the socket file to 0600.
///   5. Serve the router until SIGINT / SIGTERM lands, then unlink.
///
/// `_session_ttl` and `_revocation_path` are accepted so `serve` has
/// the CLI surface downstream stages expect; both are inert at G3
/// (session sweep + revocation state live inside capability-authority
/// now — see the crate docstring).
pub async fn serve(
    socket_path: PathBuf,
    _session_ttl_secs: u64,
    _revocation_path: Option<PathBuf>,
) -> anyhow::Result<()> {
    let system = bootstrap::init()
        .await
        .map_err(|e| anyhow::anyhow!("runtime bootstrap failed: {e}"))?;
    info!(
        runtime_id = %system.id(),
        runtime_state = system_state_str(system.state()),
        "wasmos-runtime bootstrap complete"
    );

    // G3 — mint the bootstrap admin grant so `wasmos-daemon
    // issue-token` from another shell can talk to us. Dispatch runs
    // as `service:wasmos-runtime`, which the authority blanket-
    // permits for `wasmos:capability-authority/*` via the bootstrap-
    // paradox seed. The check runs regardless of the enforce_flag
    // because the seed path fires ahead of the index lock.
    let bootstrap_token_path = crate::paths::default_bootstrap_token_path();
    let bootstrap_grant_id =
        mint_bootstrap_admin_grant(&system).map_err(|e| {
            anyhow::anyhow!("failed to mint bootstrap admin grant: {e}")
        })?;
    write_bootstrap_token(&bootstrap_token_path, &bootstrap_grant_id)?;
    info!(
        path = %bootstrap_token_path.display(),
        "wasmos-daemon bootstrap admin token written; CLI subcommands read this file"
    );

    prepare_socket(&socket_path).await?;
    let listener = UnixListener::bind(&socket_path)
        .map_err(|e| anyhow::anyhow!("bind {}: {e}", socket_path.display()))?;
    chmod_0600(&socket_path)?;
    info!(socket = %socket_path.display(), "wasmos-daemon listening");

    let state = AppState::new(system);
    let app = build_router(state);

    let serve_result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;

    // Best-effort unlink — a follow-on serve on the same path
    // shouldn't have to fight a leftover from a clean shutdown.
    if let Err(e) = std::fs::remove_file(&socket_path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            warn!(error = %e, socket = %socket_path.display(), "socket cleanup failed");
        }
    }
    // Same treatment for the bootstrap-token file — it names an
    // in-memory grant that dies with the process, so leaving it
    // behind would mislead a follow-on CLI invocation.
    if let Err(e) = std::fs::remove_file(&bootstrap_token_path) {
        if e.kind() != std::io::ErrorKind::NotFound {
            warn!(
                error = %e,
                path = %bootstrap_token_path.display(),
                "bootstrap token cleanup failed",
            );
        }
    }

    serve_result.map_err(|e| anyhow::anyhow!("axum serve: {e}"))?;
    Ok(())
}

/// Mint the bootstrap-admin grant by dispatching through the same
/// CALL surface the runtime + CLI both use. The grant's principal
/// is `service:wasmos-daemon-bootstrap` and the capability is
/// `wasmos:capability-authority/admin` — exactly what the CLI needs
/// to mint further grants. TTL is `None`: the grant lives for the
/// process lifetime, and the token file is unlinked on graceful
/// shutdown so the string cannot outlive the in-memory state that
/// backs it.
fn mint_bootstrap_admin_grant(system: &System) -> Result<String, String> {
    let ctx = InvocationContext {
        // Bootstrap-paradox principal — the authority blanket-
        // permits `service:wasmos-runtime` for its own admin
        // capability, so this dispatch never fails on the
        // `enforce_capabilities=true` code path either.
        principal: "service:wasmos-runtime".into(),
        capabilities: vec!["wasmos:capability-authority/admin".into()],
        correlation_id: "daemon-bootstrap".into(),
        operation_id: None,
        cancel: Default::default(),
    };
    let result = system
        .sql()
        .dispatch_procedure(
            "wasmos.capabilities",
            "grant",
            &[
                Value::String("service:wasmos-daemon-bootstrap".into()),
                Value::String("wasmos:capability-authority/admin".into()),
                Value::String("[]".into()),
            ],
            &ctx,
        )
        .map_err(|e| format!("dispatch failed: {e}"))?;
    let ProcedureResult::Rows(rows) = result else {
        return Err(format!("grant returned unexpected shape: {result:?}"));
    };
    let Some(Value::String(id)) = rows.first() else {
        return Err(format!("grant returned unexpected rows: {rows:?}"));
    };
    Ok(id.clone())
}

/// Write the bootstrap grant id to a file readable by the same
/// operator that owns the socket. Directory precedence mirrors
/// [`crate::paths::default_bootstrap_token_path`]; permissions are
/// 0600 so no other local user can steal the token.
fn write_bootstrap_token(path: &Path, token: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                anyhow::anyhow!("mkdir bootstrap token parent {}: {e}", parent.display())
            })?;
        }
    }
    std::fs::write(path, format!("{token}\n"))
        .map_err(|e| anyhow::anyhow!("write bootstrap token {}: {e}", path.display()))?;
    chmod_0600(path)?;
    Ok(())
}

/// Idempotent prep of the socket file:
///
///   - If a live daemon is listening on `path` already, refuse — the
///     historical daemon would have unlinked and clobbered it, which
///     is worse than a loud error.
///   - Otherwise unlink any stale file so `bind` succeeds.
///   - Ensure the parent directory exists.
async fn prepare_socket(path: &Path) -> anyhow::Result<()> {
    if path.exists() {
        match tokio::net::UnixStream::connect(path).await {
            Ok(_) => {
                anyhow::bail!(
                    "another daemon appears to be listening on {}",
                    path.display()
                );
            }
            Err(_) => {
                std::fs::remove_file(path)
                    .map_err(|e| anyhow::anyhow!("remove stale socket: {e}"))?;
            }
        }
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .map_err(|e| anyhow::anyhow!("mkdir socket parent {}: {e}", parent.display()))?;
        }
    }
    Ok(())
}

/// Chmod the freshly-bound socket to 0600 so only the current user can
/// connect. Single-tenant default — multi-user access is a separate
/// design choice for a later stage.
#[cfg(unix)]
fn chmod_0600(path: &Path) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .map_err(|e| anyhow::anyhow!("chmod 0600 {}: {e}", path.display()))?;
    Ok(())
}

#[cfg(not(unix))]
fn chmod_0600(_path: &Path) -> anyhow::Result<()> {
    Ok(())
}

/// Resolve the first of {SIGINT, SIGTERM} to arrive. Both are graceful
/// shutdown signals — SIGINT covers ctrl-c on a foreground `just`
/// invocation, SIGTERM covers `systemctl stop` and any process
/// supervisor.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            warn!(error = %e, "SIGINT listener failed");
        }
    };

    let terminate = async {
        match signal(SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(e) => {
                warn!(error = %e, "SIGTERM listener failed");
            }
        }
    };

    tokio::select! {
        _ = ctrl_c => info!("SIGINT received, shutting down"),
        _ = terminate => info!("SIGTERM received, shutting down"),
    }
}
