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

use crate::audit::{
    self, RequestAuditRecord, RequestAuditor, DEFAULT_TENANT, REQUEST_EVENT_KIND,
};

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
    /// G4 — request-level audit emitter. Every `POST /procedures/*`
    /// call assembles a [`RequestAuditRecord`] and hands it here for
    /// sealing to the daemon's SecureLog stream
    /// (`{tenant}:audit:wasmos.daemon`). `None` on constructors that
    /// pre-date G4 (unit-test paths that don't observe audit) — the
    /// procedure handler skips emission when absent, keeping the
    /// legacy shape a valid partial-composition point for tests that
    /// only care about dispatch.
    auditor: Option<RequestAuditor>,
}

impl AppState {
    /// Wrap a live `System` for use as axum state. G4-preserved
    /// shortcut for callers that do not care about the audit
    /// surface (unit tests, historical G1..G3 boot paths); prefer
    /// [`AppState::with_auditor`] once you have a [`RequestAuditor`]
    /// in hand.
    pub fn new(system: System) -> Self {
        Self {
            system: Arc::new(Mutex::new(system)),
            auditor: None,
        }
    }

    /// Wrap a live `System` + a request auditor. The G4
    /// [`serve`] boot sequence uses this once
    /// [`RequestAuditor::open_at`] has succeeded — the auditor's
    /// underlying [`wasmos_audit::SecureLogSink`] is `Send + Sync`
    /// (per the [`AuditSink`](wasmos_audit::AuditSink) trait), so
    /// clones through axum's `State` extractor cost only an Arc bump.
    pub fn with_auditor(system: System, auditor: RequestAuditor) -> Self {
        Self {
            system: Arc::new(Mutex::new(system)),
            auditor: Some(auditor),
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

    /// Handle to the G4 request auditor, if one was installed at
    /// construction. Procedure handlers reach through this to seal
    /// per-request audit records; the health handler ignores it.
    pub fn auditor(&self) -> Option<&RequestAuditor> {
        self.auditor.as_ref()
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

/// Wall-clock nanoseconds — same shape [`crate::auth::now_ns`] uses.
/// Duplicated here rather than importing so `server.rs` stays free
/// of `auth` reach-throughs (a future extraction of the audit boot
/// event into its own module reuses this without a re-import).
fn audit_now_ns() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
        .unwrap_or(0)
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
///   1. G4 — publish the resolved audit path into
///      [`AUDIT_PATH_ENV_VAR`](crate::audit::AUDIT_PATH_ENV_VAR) so
///      [`wasmos_runtime::bootstrap::init`] picks up the same file
///      for its own per-consumer scoped sinks (Chronos,
///      capability-authority, `SqlService::execute_call`). Quiets
///      the `no [audit].storage_path configured` bootstrap WARN.
///   2. Init the runtime via `bootstrap::init`.
///   3. G4 — open a [`RequestAuditor`] over the same path so the
///      daemon's HTTP surface seals records to the same SecureLog
///      chain the runtime consumers write to (one file, one place
///      to grep for post-hoc correlation).
///   4. G3 — mint a bootstrap-admin grant via
///      `CALL wasmos.capabilities.grant(...)` and write its id to
///      the bootstrap-token file (0600). The CLI `issue-token` /
///      `revoke-token` subcommands read the file so operators can
///      run them against a fresh daemon without any prior `export`.
///      G4 — emits an audit record for the issuance so the
///      operator sees the bootstrap-token birth in the audit
///      chain, not just in the tracing log.
///   5. Unlink any stale socket at `socket_path`, mkdir the parent.
///   6. Bind a `UnixListener`, chmod the socket file to 0600.
///   7. Serve the router until SIGINT / SIGTERM lands, then unlink.
///
/// `_session_ttl` and `_revocation_path` are accepted so `serve` has
/// the CLI surface downstream stages expect; both are inert at G3
/// (session sweep + revocation state live inside capability-authority
/// now — see the crate docstring).
pub async fn serve(
    socket_path: PathBuf,
    _session_ttl_secs: u64,
    _revocation_path: Option<PathBuf>,
    audit_path: PathBuf,
) -> anyhow::Result<()> {
    // G4 step 1 — plumb the audit path into the runtime bootstrap.
    // set_var is safe here: we are on the single-threaded startup
    // path before bootstrap::init awaits (tokio's worker threads are
    // idle until the first `.await` that touches them).
    audit::publish_audit_path_env(&audit_path);
    info!(
        path = %audit_path.display(),
        env = crate::audit::AUDIT_PATH_ENV_VAR,
        "wasmos-daemon audit path published to runtime bootstrap",
    );

    let system = bootstrap::init()
        .await
        .map_err(|e| anyhow::anyhow!("runtime bootstrap failed: {e}"))?;
    info!(
        runtime_id = %system.id(),
        runtime_state = system_state_str(system.state()),
        "wasmos-runtime bootstrap complete"
    );

    // F5 — env-driven platform-crate discovery. Both underlying calls
    // are idempotent, so a repeat boot on the same env produces the
    // same rows without accumulating duplicates. Task #21 closed the
    // registration seam: the discovered rows now flow into the
    // runtime-owned `wasmos_capability::ProviderRegistry` carried on
    // `System` via `System::register_providers`, and become
    // queryable via `SELECT * FROM "wasmos.providers.discovered"`.
    // The rows are also stamped into the boot trace via
    // `log_discovery_summary` so operators watching `journalctl` see
    // one line per boot with `provider_count = <n>` and the
    // discovered provider ids alongside the registered_count.
    let platform_rows = crate::platform::discover_platform_providers();
    let registered_count = system.register_providers(platform_rows.clone());
    crate::platform::log_discovery_summary(&platform_rows);
    tracing::info!(
        registered_count,
        provider_count = platform_rows.len(),
        "wasmos-daemon platform providers registered in shared runtime registry \
         (queryable via SELECT * FROM \"wasmos.providers.discovered\")"
    );

    // G4 step 3 — open the daemon-side audit sink against the same
    // sqlite file the runtime consumers now target. The tenant lands
    // on `DEFAULT_TENANT` (`"default"`) unless the operator overrode
    // it via `WASMOS_AUDIT_TENANT`; the runtime bootstrap resolved
    // its own tenant via the same helper, so both sides land on the
    // same identity.
    let tenant = std::env::var("WASMOS_AUDIT_TENANT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_TENANT.to_string());
    let auditor = RequestAuditor::open_at(&audit_path, &tenant).map_err(|e| {
        anyhow::anyhow!(
            "failed to open daemon audit sink at {}: {e}",
            audit_path.display()
        )
    })?;
    info!(
        stream = %auditor.stream_id(),
        path = %audit_path.display(),
        tenant = %tenant,
        "wasmos-daemon audit sink ready ({REQUEST_EVENT_KIND} records land here)",
    );

    // G3 — mint the bootstrap admin grant so `wasmos-daemon
    // issue-token` from another shell can talk to us. Dispatch runs
    // as `service:wasmos-runtime`, which the authority blanket-
    // permits for `wasmos:capability-authority/*` via the bootstrap-
    // paradox seed. The check runs regardless of the enforce_flag
    // because the seed path fires ahead of the index lock.
    let bootstrap_token_path = crate::paths::default_bootstrap_token_path();
    // G4c — the mint dispatches CALL wasmos.capabilities.grant, which
    // reaches capability-authority's provider; the provider emits a
    // wasmos.capabilities.grant.create audit event via SecureLogSink,
    // which WARNs on missing ambient AuditContext. Wrap here so the
    // event carries a stable `bootstrap-mint` invocation-id (same
    // shape G4b's per-request scope uses in procedures.rs::finalize).
    let bootstrap_grant_id =
        wasmos_audit::AuditContext::scope(
            wasmos_audit::AuditContext::new("bootstrap-mint"),
            || mint_bootstrap_admin_grant(&system),
        )
        .map_err(|e| {
            anyhow::anyhow!("failed to mint bootstrap admin grant: {e}")
        })?;
    write_bootstrap_token(&bootstrap_token_path, &bootstrap_grant_id)?;
    info!(
        path = %bootstrap_token_path.display(),
        "wasmos-daemon bootstrap admin token written; CLI subcommands read this file"
    );

    // G4 — emit a boot-time audit record so the audit log carries a
    // ground-truth event for the bootstrap-token issuance rather
    // than an operator having to correlate the tracing log with the
    // audit chain to prove the token existed. `procedure` reads as
    // the CALL that minted it (matches the shape a runtime
    // capability-authority scoped sink would emit had it been
    // wired to receive it); `principal` is the runtime's bootstrap
    // paradox identity.
    let bootstrap_record = RequestAuditRecord {
        timestamp_ns: audit_now_ns(),
        principal: "service:wasmos-daemon-bootstrap".into(),
        grant_id: Some(bootstrap_grant_id.clone()),
        procedure: "wasmos.capabilities.grant".into(),
        args_hash: audit::hash_args_body(b""),
        result_kind: "ok".into(),
        duration_ns: 0,
        method: "BOOT".into(),
        path: "/bootstrap/mint-admin-grant".into(),
        status: 200,
    };
    // Same AuditContext::scope wrapper as the per-request handler in
    // procedures.rs — populates the SecureLog envelope's `invocation-id`
    // so the boot-time record correlates with the same `bootstrap:...`
    // shape as future runtime-side capability-authority emissions.
    wasmos_audit::AuditContext::scope(
        wasmos_audit::AuditContext::new(format!("bootstrap:{}", bootstrap_grant_id)),
        || auditor.record_request(&bootstrap_record),
    );

    prepare_socket(&socket_path).await?;
    let listener = UnixListener::bind(&socket_path)
        .map_err(|e| anyhow::anyhow!("bind {}: {e}", socket_path.display()))?;
    // Socket chmod is soft — some filesystems (macOS APFS shared under
    // colima/OrbStack bind mounts) don't support the Linux chmod
    // syscall on files. Access control falls back to parent-directory
    // permissions in that case; the parent dir MUST be secured by the
    // operator when the socket lives on such a filesystem. F1a in
    // deploy/container/base/README.md documents the gotcha.
    chmod_0600_soft(&socket_path, "listener socket");
    info!(socket = %socket_path.display(), "wasmos-daemon listening");

    let state = AppState::with_auditor(system, auditor);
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

/// Strict chmod 0600 — errors on failure. Use for files whose access
/// control is BEARER-shaped (e.g. the bootstrap token file, which is a
/// literal secret). If the underlying filesystem rejects chmod, the
/// file may be world-readable, which for a bearer-token file is a
/// security failure and must abort startup.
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

/// Soft chmod 0600 — logs WARN and continues on failure. Use for files
/// whose access control is REGISTRY-shaped: a per-file mode is
/// belt-and-suspenders on top of the parent-directory permissions.
/// If chmod fails the daemon MUST NOT die — some filesystems
/// (colima/OrbStack shared macOS APFS bind mounts) don't support the
/// Linux chmod syscall on files, and the daemon still needs to serve
/// on those hosts. The parent-directory permissions become the sole
/// access-control layer in that case; the operator is responsible for
/// securing the parent, and the WARN makes the fallback visible.
///
/// The `purpose` arg is a short human label (e.g. `"listener socket"`)
/// stamped into the WARN message.
#[cfg(unix)]
fn chmod_0600_soft(path: &Path, purpose: &'static str) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(err) =
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    {
        tracing::warn!(
            path = %path.display(),
            purpose,
            errno = %err,
            "chmod 0600 failed — filesystem may not support the Linux chmod \
             syscall on files (e.g. macOS APFS under colima/OrbStack bind \
             mounts). Access control now falls back to parent-directory \
             permissions; secure the parent."
        );
    }
}

#[cfg(not(unix))]
fn chmod_0600_soft(_path: &Path, _purpose: &'static str) {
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
