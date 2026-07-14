//! Per-connection RPC server.
//!
//! A connection begins with an `Authenticate` request whose body is a
//! bearer token (see `token.rs`). The daemon verifies the token,
//! resolves the `session` claim to a `SessionState` in the registry,
//! and then loops reading frames, dispatching each request to a method
//! handler, and writing back a response.
//!
//! Correlation IDs are echoed but the MVP is strictly request/response
//! per connection — the client's background reader still routes
//! responses by corr-id, so multiplexed calls slot in later without a
//! wire change.
//!
//! Job methods (`InvokeSubmit`, `JobPoll`, `JobAwait`, `JobCancel`,
//! `JobDetach`) touch only `SessionState.jobs`, not the wasm-execution
//! mutex, so they remain responsive while a submitted job is running.

use std::sync::Arc;
use tokio::io::{AsyncWriteExt, BufReader, BufWriter};
use tokio::net::UnixStream;

use tegmentum_rpc_codec::{
    DaemonStatus, Error as PortableError, ErrorKind, Handle, Header, JobState, MethodTag, MsgType,
    Reader, Writer,
    error as error_msg, frame, read_capability, read_resource_limits, read_value,
    response as response_bytes, write_daemon_status, write_job_state, write_runtime_info,
    write_session_summary, write_value,
};

use crate::audit::{AuditEvent, AuditLog};
use crate::session::{JobEntry, JobRegistry, SessionState, Sessions, classify_result};
use crate::token::{self, RevocationList};

/// Ceiling on inbound frames. Component bytes can be a couple MiB;
/// 128 MiB gives head-room for future component-model payloads
/// without letting a forged length prefix balloon.
const MAX_FRAME: u32 = 128 * 1024 * 1024;

/// Wildcard scope. A token whose `scopes` contains this string bypasses
/// every per-method scope check. Reserved for local single-tenant
/// convenience — production tokens should carry an explicit set.
const SCOPE_ALL: &str = "all";

/// Map a `MethodTag` to the scope required to invoke it. `None` means
/// the method is part of the handshake surface (no scope required).
pub fn required_scope(tag: MethodTag) -> Option<&'static str> {
    match tag {
        MethodTag::Authenticate | MethodTag::Bye => None,
        MethodTag::RuntimeNew | MethodTag::RuntimeDrop => Some("runtime"),
        MethodTag::ComponentFromBytes | MethodTag::ComponentDrop => Some("component"),
        MethodTag::InstanceFromComponent | MethodTag::InstanceDrop => Some("instance"),
        MethodTag::InvokeAwait
        | MethodTag::InvokeSubmit
        | MethodTag::JobPoll
        | MethodTag::JobAwait
        | MethodTag::JobCancel
        | MethodTag::JobDetach => Some("invoke"),
        MethodTag::GetInfo => Some("info"),
        MethodTag::ListSessions
        | MethodTag::SessionInspect
        | MethodTag::SessionClose
        | MethodTag::DaemonStatus
        | MethodTag::TokenRevoke => Some("admin"),
    }
}

/// Return `Ok` if `scopes` authorizes `tag`, `Err` otherwise. Errors
/// name the required scope (and the token's actual scopes).
fn check_scope(tag: MethodTag, scopes: &[String]) -> Result<(), PortableError> {
    let Some(required) = required_scope(tag) else {
        return Ok(());
    };
    if scopes.iter().any(|s| s == SCOPE_ALL || s == required) {
        return Ok(());
    }
    Err(PortableError {
        message: format!(
            "method {tag:?} requires scope \"{required}\" (token has: {scopes:?})"
        ),
        kind: ErrorKind::PermissionDenied,
    })
}

/// Per-connection state: the session's aggregate state (session mutex
/// + job registry), the shared registry for admin cross-session
/// methods, the token's scope set, and the daemon-wide audit log for
/// security-relevant events.
struct ConnState {
    session: Arc<SessionState>,
    sessions: Arc<Sessions>,
    scopes: Vec<String>,
    /// Session name from the authenticated token. Held explicitly so
    /// audit events can attribute actions without re-reading the
    /// claims.
    session_name: String,
    /// Handle to the tamper-evident audit log. Clone-cheap.
    audit: AuditLog,
}

/// Drive one client connection to completion.
pub async fn serve_connection(
    sock: UnixStream,
    secret: Arc<[u8; 32]>,
    sessions: Arc<Sessions>,
    revocation: Arc<RevocationList>,
    audit: AuditLog,
) -> anyhow::Result<()> {
    let (r, w) = sock.into_split();
    let mut r = BufReader::new(r);
    let mut w = BufWriter::new(w);

    let conn = do_authenticate(&mut r, &mut w, &secret, &sessions, &revocation, &audit).await?;

    loop {
        let payload = match frame::read_frame(&mut r, MAX_FRAME).await {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(e) => return Err(anyhow::anyhow!("read frame: {e}")),
        };
        let out = dispatch(&payload, &conn, &revocation).await;
        frame::write_frame(&mut w, &out)
            .await
            .map_err(|e| anyhow::anyhow!("write frame: {e}"))?;
        w.flush().await?;
    }
    Ok(())
}

async fn do_authenticate<R, W>(
    r: &mut R,
    w: &mut W,
    secret: &[u8; 32],
    sessions: &Arc<Sessions>,
    revocation: &RevocationList,
    audit: &AuditLog,
) -> anyhow::Result<ConnState>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let payload = frame::read_frame(r, MAX_FRAME)
        .await
        .map_err(|e| anyhow::anyhow!("read handshake frame: {e}"))?
        .ok_or_else(|| anyhow::anyhow!("client closed before handshake"))?;

    let mut rdr = Reader::new(&payload);
    let hdr = Header::read(&mut rdr).map_err(|e| anyhow::anyhow!("decode header: {e}"))?;
    if hdr.method_tag != MethodTag::Authenticate || hdr.msg_type != MsgType::Request {
        anyhow::bail!("first frame must be Authenticate request, got {:?}", hdr);
    }
    let token = match rdr.string() {
        Ok(t) => t,
        Err(e) => {
            let err = PortableError {
                message: format!("decode token: {e}"),
                kind: ErrorKind::InvalidArgument,
            };
            write_response(w, &error_msg(hdr.corr_id, MethodTag::Authenticate, &err)).await?;
            record_audit(
                audit,
                AuditEvent::AuthFail {
                    reason: format!("malformed authenticate frame: {e}"),
                },
            );
            anyhow::bail!("client sent malformed authenticate");
        }
    };

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let verified = match token::verify(&token, secret, now, revocation) {
        Ok(v) => v,
        Err(e) => {
            let err = PortableError {
                message: format!("authenticate: {e}"),
                kind: ErrorKind::PermissionDenied,
            };
            write_response(w, &error_msg(hdr.corr_id, MethodTag::Authenticate, &err)).await?;
            record_audit(
                audit,
                AuditEvent::AuthFail {
                    reason: e.to_string(),
                },
            );
            anyhow::bail!("authenticate failed: {e}");
        }
    };

    let session_name = verified.claims.session.clone();
    let jti_hex = token::jti_to_hex(&verified.claims.jti);
    let session = sessions.get_or_create(&session_name).await;

    let mut ack = response_bytes(hdr.corr_id, MethodTag::Authenticate);
    ack.string(&session_name);
    write_response(w, &ack.into_bytes()).await?;
    record_audit(
        audit,
        AuditEvent::AuthSuccess {
            session: session_name.clone(),
            jti_hex,
        },
    );
    Ok(ConnState {
        session,
        sessions: sessions.clone(),
        scopes: verified.claims.scopes,
        session_name,
        audit: audit.clone(),
    })
}

/// Best-effort audit append. A backend failure logs to stderr but
/// doesn't derail the RPC path — refusing a client because the audit
/// DB is misbehaving would be a bigger operational hazard than the
/// short gap in the tamper-evident stream. Deployments that treat
/// audit gaps as fatal can wire a monitor on `AuditLog::verify`.
fn record_audit(audit: &AuditLog, event: AuditEvent) {
    if let Err(e) = audit.record(event) {
        eprintln!("tegmentum-daemon: audit append failed: {e}");
    }
}

async fn write_response<W>(w: &mut W, payload: &[u8]) -> anyhow::Result<()>
where
    W: tokio::io::AsyncWrite + Unpin,
{
    frame::write_frame(w, payload)
        .await
        .map_err(|e| anyhow::anyhow!("write response: {e}"))?;
    w.flush().await?;
    Ok(())
}

async fn dispatch(payload: &[u8], conn: &ConnState, revocation: &RevocationList) -> Vec<u8> {
    let mut r = Reader::new(payload);
    let hdr = match Header::read(&mut r) {
        Ok(h) => h,
        Err(e) => {
            let err = PortableError {
                message: format!("decode header: {e}"),
                kind: ErrorKind::InvalidArgument,
            };
            return error_msg(0, MethodTag::Bye, &err);
        }
    };
    if hdr.msg_type != MsgType::Request {
        let err = PortableError {
            message: format!("expected request, got {:?}", hdr.msg_type),
            kind: ErrorKind::InvalidArgument,
        };
        return error_msg(hdr.corr_id, hdr.method_tag, &err);
    }

    let corr = hdr.corr_id;
    let tag = hdr.method_tag;
    if let Err(err) = check_scope(tag, &conn.scopes) {
        record_audit(
            &conn.audit,
            AuditEvent::PermissionDenied {
                session: conn.session_name.clone(),
                method: format!("{tag:?}"),
                required: required_scope(tag).unwrap_or("").to_string(),
            },
        );
        return error_msg(corr, tag, &err);
    }
    match handle_request(tag, &mut r, conn, revocation).await {
        Ok(body) => {
            let mut out = response_bytes(corr, tag);
            out.extend_from_slice(&body.into_bytes());
            out.into_bytes()
        }
        Err(err) => error_msg(corr, tag, &err),
    }
}

async fn handle_request(
    tag: MethodTag,
    r: &mut Reader<'_>,
    conn: &ConnState,
    revocation: &RevocationList,
) -> Result<Writer, PortableError> {
    let session = &conn.session;
    match tag {
        MethodTag::Authenticate | MethodTag::Bye => Err(PortableError {
            message: "handshake methods invalid on established stream".into(),
            kind: ErrorKind::InvalidArgument,
        }),
        MethodTag::RuntimeNew => {
            let limits = read_resource_limits(r).map_err(codec_err)?;
            let mut s = session.inner.lock().await;
            s.touch();
            let h = s.runtime_new(limits);
            let mut w = Writer::new();
            w.u64(h);
            Ok(w)
        }
        MethodTag::RuntimeDrop => {
            let h = r.u64().map_err(codec_err)?;
            let mut s = session.inner.lock().await;
            s.touch();
            s.runtime_drop(h)?;
            Ok(Writer::new())
        }
        MethodTag::ComponentFromBytes => {
            let rt = r.u64().map_err(codec_err)?;
            let bytes = r.bytes().map_err(codec_err)?;
            let mut s = session.inner.lock().await;
            s.touch();
            let h = s.module_from_bytes(rt, &bytes)?;
            let mut w = Writer::new();
            w.u64(h);
            Ok(w)
        }
        MethodTag::ComponentDrop => {
            let h = r.u64().map_err(codec_err)?;
            let mut s = session.inner.lock().await;
            s.touch();
            s.module_drop(h)?;
            Ok(Writer::new())
        }
        MethodTag::InstanceFromComponent => {
            let rt = r.u64().map_err(codec_err)?;
            let cm = r.u64().map_err(codec_err)?;
            let caps = r.list(read_capability).map_err(codec_err)?;
            let h = {
                let mut s = session.inner.lock().await;
                s.touch();
                s.instance_from_module(rt, cm, &caps).await?
            };
            let mut w = Writer::new();
            w.u64(h);
            Ok(w)
        }
        MethodTag::InstanceDrop => {
            let h = r.u64().map_err(codec_err)?;
            let mut s = session.inner.lock().await;
            s.touch();
            s.instance_drop(h)?;
            Ok(Writer::new())
        }
        MethodTag::InvokeAwait => {
            // Fast path: skips the job table so callers who don't
            // need jobs pay no per-call cost. Wire shape unchanged.
            let inst = r.u64().map_err(codec_err)?;
            let name = r.string().map_err(codec_err)?;
            let args = r.list(read_value).map_err(codec_err)?;
            let out = {
                let mut s = session.inner.lock().await;
                s.touch();
                s.invoke_await(inst, &name, &args).await?
            };
            let mut w = Writer::new();
            w.list(&out, |w, v| write_value(w, v));
            Ok(w)
        }
        MethodTag::InvokeSubmit => {
            let inst = r.u64().map_err(codec_err)?;
            let name = r.string().map_err(codec_err)?;
            let args = r.list(read_value).map_err(codec_err)?;
            let job_h = submit_invoke(session, inst, name, args).await?;
            let mut w = Writer::new();
            w.u64(job_h);
            Ok(w)
        }
        MethodTag::JobPoll => {
            let h = r.u64().map_err(codec_err)?;
            let state = job_or_err(&session.jobs, h)?.snapshot();
            let mut w = Writer::new();
            write_job_state(&mut w, &state);
            Ok(w)
        }
        MethodTag::JobAwait => {
            let h = r.u64().map_err(codec_err)?;
            let entry = job_or_err(&session.jobs, h)?;
            let state = await_terminal(entry).await;
            let mut w = Writer::new();
            write_job_state(&mut w, &state);
            Ok(w)
        }
        MethodTag::JobCancel => {
            let h = r.u64().map_err(codec_err)?;
            let entry = job_or_err(&session.jobs, h)?;
            let _ = entry.cancel_tx.send(true);
            Ok(Writer::new())
        }
        MethodTag::JobDetach => {
            let h = r.u64().map_err(codec_err)?;
            let _ = job_or_err(&session.jobs, h)?;
            Ok(Writer::new())
        }
        MethodTag::GetInfo => {
            let mut s = session.inner.lock().await;
            s.touch();
            let info = s.get_info();
            let mut w = Writer::new();
            write_runtime_info(&mut w, &info);
            Ok(w)
        }
        MethodTag::TokenRevoke => {
            let mut jti = [0u8; 16];
            for b in &mut jti {
                *b = r.u8().map_err(codec_err)?;
            }
            session.inner.lock().await.touch();
            revocation.revoke(jti).map_err(|e| PortableError {
                message: format!("persist revocation: {e}"),
                kind: ErrorKind::Internal,
            })?;
            record_audit(
                &conn.audit,
                AuditEvent::TokenRevoke {
                    by_session: conn.session_name.clone(),
                    revoked_jti_hex: token::jti_to_hex(&jti),
                },
            );
            Ok(Writer::new())
        }
        MethodTag::ListSessions => {
            let summaries = conn.sessions.list_summaries().await;
            let mut w = Writer::new();
            w.list(&summaries, |w, s| write_session_summary(w, s));
            Ok(w)
        }
        MethodTag::SessionInspect => {
            let name = r.string().map_err(codec_err)?;
            let summary = conn.sessions.inspect(&name).await?;
            let mut w = Writer::new();
            write_session_summary(&mut w, &summary);
            Ok(w)
        }
        MethodTag::SessionClose => {
            let name = r.string().map_err(codec_err)?;
            conn.sessions.close(&name).await?;
            record_audit(
                &conn.audit,
                AuditEvent::SessionClose {
                    by_session: conn.session_name.clone(),
                    closed: name,
                },
            );
            Ok(Writer::new())
        }
        MethodTag::DaemonStatus => {
            let status = DaemonStatus {
                daemon_version: env!("CARGO_PKG_VERSION").into(),
                session_count: conn.sessions.count().await as u32,
                uptime_seconds: conn.sessions.uptime_seconds(),
            };
            let mut w = Writer::new();
            write_daemon_status(&mut w, &status);
            Ok(w)
        }
    }
}

/// Spawn the wasm-execution + cancellation-supervisor pair for a new
/// job.
async fn submit_invoke(
    session: &Arc<SessionState>,
    instance: Handle,
    name: String,
    args: Vec<tegmentum_rpc_codec::Value>,
) -> Result<Handle, PortableError> {
    let (job_h, engine) = {
        let mut s = session.inner.lock().await;
        s.touch();
        let runtime_h = s.runtime_of_instance(instance)?;
        let engine = s.engine_for(runtime_h)?;
        let h = s.allocate_handle();
        (h, engine)
    };

    let entry = std::sync::Arc::new(JobEntry::new_running());
    session.jobs.insert(job_h, entry.clone());

    spawn_supervisor(entry.clone(), engine);
    spawn_worker(session.clone(), instance, name, args, entry);

    Ok(job_h)
}

fn spawn_supervisor(entry: std::sync::Arc<JobEntry>, engine: wasmtime::Engine) {
    let mut rx = entry.cancel_tx.subscribe();
    tokio::spawn(async move {
        loop {
            if *rx.borrow_and_update() {
                engine.increment_epoch();
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    });
}

fn spawn_worker(
    session: Arc<SessionState>,
    instance: Handle,
    name: String,
    args: Vec<tegmentum_rpc_codec::Value>,
    entry: std::sync::Arc<JobEntry>,
) {
    tokio::spawn(async move {
        // `invoke_await` is now async (component-model uses
        // `call_async`), so we drop `block_in_place` — the runtime
        // handles suspension correctly. The session mutex is still
        // held across the call, matching the jobs design.
        let result = {
            let mut s = session.inner.lock().await;
            s.touch();
            s.invoke_await(instance, &name, &args).await
        };
        let cancelled = entry.cancel_requested();
        entry.set_terminal(classify_result(result, cancelled));
    });
}

async fn await_terminal(entry: std::sync::Arc<JobEntry>) -> JobState {
    let mut rx = entry.state_tx.subscribe();
    loop {
        {
            let snap = rx.borrow_and_update().clone();
            if !matches!(snap, JobState::Running) {
                return snap;
            }
        }
        if rx.changed().await.is_err() {
            return JobState::Cancelled;
        }
    }
}

fn job_or_err(jobs: &JobRegistry, h: Handle) -> Result<std::sync::Arc<JobEntry>, PortableError> {
    jobs.get(h).ok_or_else(|| PortableError {
        message: format!("job handle {h} not found"),
        kind: ErrorKind::NotFound,
    })
}

fn codec_err(e: tegmentum_rpc_codec::CodecError) -> PortableError {
    PortableError {
        message: format!("decode: {e}"),
        kind: ErrorKind::InvalidArgument,
    }
}
