//! Per-connection RPC server.
//!
//! A connection begins with an `Authenticate` request whose body is a
//! bearer token (see `token.rs`). The daemon verifies the token,
//! resolves the `session` claim to a `Session` in the registry, and
//! then loops reading frames, dispatching each request to a method
//! handler, and writing back a response.
//!
//! Correlation IDs are echoed but the MVP is strictly request/response
//! per connection — the client's background reader still routes
//! responses by corr-id, so multiplexed calls slot in later without a
//! wire change.

use std::sync::Arc;
use tokio::io::{AsyncWriteExt, BufReader, BufWriter};
use tokio::net::UnixStream;
use tokio::sync::Mutex;

use tegmentum_rpc_codec::{
    DaemonStatus, Error as PortableError, ErrorKind, Header, MethodTag, MsgType, Reader, Writer,
    error as error_msg, frame, read_capability, read_resource_limits, read_value,
    response as response_bytes, write_daemon_status, write_runtime_info, write_session_summary,
    write_value,
};

use crate::session::{Session, Sessions};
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
///
/// Admin methods (`0x80..=0xFF`) are all mapped to `"admin"`. Non-
/// admin methods carry their per-resource scope.
pub fn required_scope(tag: MethodTag) -> Option<&'static str> {
    match tag {
        MethodTag::Authenticate | MethodTag::Bye => None,
        MethodTag::RuntimeNew | MethodTag::RuntimeDrop => Some("runtime"),
        MethodTag::ComponentFromBytes | MethodTag::ComponentDrop => Some("component"),
        MethodTag::InstanceFromComponent | MethodTag::InstanceDrop => Some("instance"),
        MethodTag::InvokeAwait => Some("invoke"),
        MethodTag::GetInfo => Some("info"),
        MethodTag::ListSessions
        | MethodTag::SessionInspect
        | MethodTag::SessionClose
        | MethodTag::DaemonStatus
        | MethodTag::TokenRevoke => Some("admin"),
    }
}

/// Return `Ok` if `scopes` authorizes `tag`, `Err` otherwise. Errors
/// name the required scope (and the token's actual scopes) so an
/// operator debugging a mis-minted token can fix it without needing
/// server-side logs. The token itself is never echoed.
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

/// Per-connection state carried through the dispatch loop. Bundles the
/// per-session handle, the registry (needed for cross-session admin
/// methods), and the verified scope set.
struct ConnState {
    /// This connection's session (from the token's `session` claim).
    session: Arc<Mutex<Session>>,
    /// The whole session registry — admin methods reach across
    /// sessions, so they need this. Non-admin methods stay in
    /// `session`.
    sessions: Arc<Sessions>,
    /// Scopes granted by the token. Consulted per-method via
    /// `check_scope` before body decode.
    scopes: Vec<String>,
}

/// Drive one client connection to completion. Exits cleanly on a
/// client-side EOF at the frame boundary; any other IO error surfaces
/// to the caller for logging.
pub async fn serve_connection(
    sock: UnixStream,
    secret: Arc<[u8; 32]>,
    sessions: Arc<Sessions>,
    revocation: Arc<RevocationList>,
) -> anyhow::Result<()> {
    let (r, w) = sock.into_split();
    let mut r = BufReader::new(r);
    let mut w = BufWriter::new(w);

    let conn = do_authenticate(&mut r, &mut w, &secret, &sessions, &revocation).await?;

    loop {
        let payload = match frame::read_frame(&mut r, MAX_FRAME).await {
            Ok(Some(p)) => p,
            Ok(None) => break, // clean client disconnect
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

/// Consume the Authenticate handshake and return the per-connection
/// state. Sends its own response frame before returning.
///
/// Scopes from the verified claims travel with the returned
/// `ConnState` — dispatch reads them (never the raw token) when
/// deciding whether a method may proceed.
async fn do_authenticate<R, W>(
    r: &mut R,
    w: &mut W,
    secret: &[u8; 32],
    sessions: &Arc<Sessions>,
    revocation: &RevocationList,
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
            anyhow::bail!("authenticate failed: {e}");
        }
    };

    let session = sessions.get_or_create(&verified.claims.session).await;

    // Ack echoes the resolved session name. Clients typically ignore
    // it (they already know the name they asked for) but it's useful
    // for debugging `whoami`-style tooling.
    let mut ack = response_bytes(hdr.corr_id, MethodTag::Authenticate);
    ack.string(&verified.claims.session);
    write_response(w, &ack.into_bytes()).await?;
    Ok(ConnState {
        session,
        sessions: sessions.clone(),
        scopes: verified.claims.scopes,
    })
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

/// Decode one request frame and produce the response payload bytes
/// (already including header). Errors are always turned into an
/// on-wire `Error` message rather than propagated — a bad request
/// doesn't kill the connection.
async fn dispatch(payload: &[u8], conn: &ConnState, revocation: &RevocationList) -> Vec<u8> {
    let mut r = Reader::new(payload);
    let hdr = match Header::read(&mut r) {
        Ok(h) => h,
        Err(e) => {
            // No corr-id / method-tag known — best we can do is
            // echo a synthetic error tagged as Bye.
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
    // Scope check runs before any body decode so a token missing a
    // scope can't wastefully deserialize a big component payload
    // before hitting the wall.
    if let Err(err) = check_scope(tag, &conn.scopes) {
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

/// Per-method body handler. Returns a `Writer` holding just the
/// method-specific body; the caller stitches the response header on
/// top.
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
            let mut s = session.lock().await;
            s.touch();
            let h = s.runtime_new(limits);
            let mut w = Writer::new();
            w.u64(h);
            Ok(w)
        }
        MethodTag::RuntimeDrop => {
            let h = r.u64().map_err(codec_err)?;
            let mut s = session.lock().await;
            s.touch();
            s.runtime_drop(h)?;
            Ok(Writer::new())
        }
        MethodTag::ComponentFromBytes => {
            let rt = r.u64().map_err(codec_err)?;
            let bytes = r.bytes().map_err(codec_err)?;
            let mut s = session.lock().await;
            s.touch();
            let h = s.module_from_bytes(rt, &bytes)?;
            let mut w = Writer::new();
            w.u64(h);
            Ok(w)
        }
        MethodTag::ComponentDrop => {
            let h = r.u64().map_err(codec_err)?;
            let mut s = session.lock().await;
            s.touch();
            s.module_drop(h)?;
            Ok(Writer::new())
        }
        MethodTag::InstanceFromComponent => {
            let rt = r.u64().map_err(codec_err)?;
            let cm = r.u64().map_err(codec_err)?;
            let caps = r.list(read_capability).map_err(codec_err)?;
            let mut s = session.lock().await;
            s.touch();
            let h = s.instance_from_module(rt, cm, &caps)?;
            let mut w = Writer::new();
            w.u64(h);
            Ok(w)
        }
        MethodTag::InstanceDrop => {
            let h = r.u64().map_err(codec_err)?;
            let mut s = session.lock().await;
            s.touch();
            s.instance_drop(h)?;
            Ok(Writer::new())
        }
        MethodTag::InvokeAwait => {
            let inst = r.u64().map_err(codec_err)?;
            let name = r.string().map_err(codec_err)?;
            let args = r.list(read_value).map_err(codec_err)?;
            let out = {
                let mut s = session.lock().await;
                s.touch();
                s.invoke_await(inst, &name, &args)?
            };
            let mut w = Writer::new();
            w.list(&out, |w, v| write_value(w, v));
            Ok(w)
        }
        MethodTag::GetInfo => {
            let mut s = session.lock().await;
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
            // Touch the caller's session too — an admin using their
            // session to issue a revoke is still activity on it.
            session.lock().await.touch();
            revocation.revoke(jti).map_err(|e| PortableError {
                message: format!("persist revocation: {e}"),
                kind: ErrorKind::Internal,
            })?;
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

fn codec_err(e: tegmentum_rpc_codec::CodecError) -> PortableError {
    PortableError {
        message: format!("decode: {e}"),
        kind: ErrorKind::InvalidArgument,
    }
}
