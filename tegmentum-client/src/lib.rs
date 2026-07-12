//! Native Rust client for `tegmentum-daemon`.
//!
//! Mirrors the `tegmentum:runtime` WIT surface (`Runtime`,
//! `Component`, `Instance`) over an RPC connection so a native
//! embedder that doesn't want to trust the wasm runtime in-process
//! can offload it to the daemon.
//!
//! ## Concurrency model
//!
//! One `Client` owns one Unix-socket connection and one background
//! reader task. Requests borrow a fresh correlation id from the
//! client, send a request frame, and await a oneshot channel that
//! the reader task pushes into when the matching response arrives.
//! This lets multiple in-flight calls interleave on one connection
//! without blocking each other — necessary once we grow
//! `submit_invoke → job-id` and long-running jobs.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::net::unix::OwnedWriteHalf;
use tokio::sync::{Mutex, oneshot};

use tegmentum_rpc_codec::{
    Capability, DaemonStatus, Error as RpcError, ErrorKind, HEADER_LEN, Handle, Header, JobState,
    MethodTag, MsgType, Reader, ResourceLimits, RuntimeInfo, SessionSummary, Value, Writer,
    frame, read_daemon_status, read_error, read_job_state, read_runtime_info,
    read_session_summary, read_value, request as request_bytes, write_capability,
    write_resource_limits, write_value,
};

/// 128 MiB — matches the daemon's ceiling.
const MAX_FRAME: u32 = 128 * 1024 * 1024;

/// Client-facing error surface. Wraps both transport errors and
/// portable daemon errors so callers can `match` on kind.
#[derive(Debug)]
pub enum Error {
    /// Transport-level failure: socket, framing, or protocol shape
    /// bug. The connection is likely dead.
    Transport(String),
    /// Daemon returned an application-layer error.
    Rpc(RpcError),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Transport(m) => write!(f, "transport: {m}"),
            Error::Rpc(e) => write!(f, "rpc {:?}: {}", e.kind, e.message),
        }
    }
}

impl std::error::Error for Error {}

impl From<RpcError> for Error {
    fn from(e: RpcError) -> Error {
        Error::Rpc(e)
    }
}

/// Response types the reader task can produce. Every arm carries the
/// method tag of the request that produced it, mostly for defensive
/// checks — the reader routes by corr-id, not by tag.
#[derive(Debug)]
enum Reply {
    Ok { tag: MethodTag, body: Vec<u8> },
    Err(RpcError),
}

type PendingMap = Mutex<HashMap<u32, oneshot::Sender<Reply>>>;

struct Shared {
    writer: Mutex<OwnedWriteHalf>,
    pending: PendingMap,
    next_corr: Mutex<u32>,
    /// Set to Some when the reader task exits — subsequent calls
    /// fail-fast instead of hanging on a dropped oneshot.
    reader_dead: Mutex<Option<String>>,
}

/// Handle to an authenticated RPC session. Clone-cheap (all state
/// behind Arc); each clone shares the same connection and correlation
/// space.
#[derive(Clone)]
pub struct Client {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}

impl Client {
    /// Connect to `socket_path`, send an `Authenticate` request with
    /// `token`, and return an established `Client`.
    pub async fn connect(socket_path: &Path, token: &str) -> Result<Client, Error> {
        let sock = UnixStream::connect(socket_path)
            .await
            .map_err(|e| Error::Transport(format!("connect {}: {e}", socket_path.display())))?;
        let (r, w) = sock.into_split();
        let shared = Arc::new(Shared {
            writer: Mutex::new(w),
            pending: Mutex::new(HashMap::new()),
            next_corr: Mutex::new(1),
            reader_dead: Mutex::new(None),
        });
        // Spawn reader before sending anything — the handshake reply
        // needs a receiver in place to be picked up.
        let reader_shared = shared.clone();
        tokio::spawn(async move {
            let mut r = BufReader::new(r);
            let cause = reader_loop(&mut r, &reader_shared).await;
            *reader_shared.reader_dead.lock().await = Some(cause);
            // Fail every pending waiter — otherwise a caller await-ing
            // a corr-id whose reply never arrives would hang forever.
            let mut pending = reader_shared.pending.lock().await;
            for (_, tx) in pending.drain() {
                let _ = tx.send(Reply::Err(RpcError {
                    message: "connection closed".into(),
                    kind: ErrorKind::Internal,
                }));
            }
        });

        // Authenticate handshake.
        let client = Client { shared };
        client.authenticate(token).await?;
        Ok(client)
    }

    async fn authenticate(&self, token: &str) -> Result<(), Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::Authenticate);
        req.string(token);
        let reply = self.send_and_wait(corr, req.into_bytes()).await?;
        match reply {
            Reply::Ok { tag, body } if tag == MethodTag::Authenticate => {
                let mut r = Reader::new(&body);
                let _session_ack = r.string().map_err(codec_transport)?;
                Ok(())
            }
            Reply::Ok { tag, .. } => Err(Error::Transport(format!(
                "authenticate reply had wrong tag: {tag:?}"
            ))),
            Reply::Err(e) => Err(Error::Rpc(e)),
        }
    }

    async fn next_corr(&self) -> u32 {
        let mut c = self.shared.next_corr.lock().await;
        let v = *c;
        *c = c.wrapping_add(1).max(1); // avoid 0
        v
    }

    async fn send_and_wait(&self, corr: u32, bytes: Vec<u8>) -> Result<Reply, Error> {
        if let Some(cause) = self.shared.reader_dead.lock().await.clone() {
            return Err(Error::Transport(cause));
        }
        let (tx, rx) = oneshot::channel();
        self.shared.pending.lock().await.insert(corr, tx);
        {
            let mut w = self.shared.writer.lock().await;
            frame::write_frame(&mut *w, &bytes)
                .await
                .map_err(|e| Error::Transport(format!("send: {e}")))?;
            w.flush()
                .await
                .map_err(|e| Error::Transport(format!("flush: {e}")))?;
        }
        rx.await
            .map_err(|_| Error::Transport("reader dropped".into()))
    }

    /// Create a runtime on the daemon side. Returns a typed
    /// `RuntimeHandle` that carries the resource type in its Rust
    /// type — client-side compile-time protection against calling
    /// `component.from_bytes` with an instance handle.
    pub async fn runtime_new(&self, limits: ResourceLimits) -> Result<RuntimeHandle, Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::RuntimeNew);
        write_resource_limits(&mut req, &limits);
        let body = self.unary(corr, req, MethodTag::RuntimeNew).await?;
        let mut r = Reader::new(&body);
        let h = r.u64().map_err(codec_transport)?;
        Ok(RuntimeHandle(h))
    }

    /// Compile bytes into a component (core-wasm module in MVP).
    pub async fn component_from_bytes(
        &self,
        runtime: RuntimeHandle,
        bytes: &[u8],
    ) -> Result<ComponentHandle, Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::ComponentFromBytes);
        req.u64(runtime.0);
        req.bytes(bytes);
        let body = self
            .unary(corr, req, MethodTag::ComponentFromBytes)
            .await?;
        let mut r = Reader::new(&body);
        let h = r.u64().map_err(codec_transport)?;
        Ok(ComponentHandle(h))
    }

    /// Instantiate a component.
    pub async fn instance_from_component(
        &self,
        runtime: RuntimeHandle,
        component: ComponentHandle,
        caps: &[Capability],
    ) -> Result<InstanceHandle, Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::InstanceFromComponent);
        req.u64(runtime.0);
        req.u64(component.0);
        req.list(caps, |w, c| write_capability(w, c));
        let body = self
            .unary(corr, req, MethodTag::InstanceFromComponent)
            .await?;
        let mut r = Reader::new(&body);
        let h = r.u64().map_err(codec_transport)?;
        Ok(InstanceHandle(h))
    }

    /// Synchronously invoke `export_name` and await results.
    pub async fn invoke_await(
        &self,
        instance: InstanceHandle,
        export_name: &str,
        args: &[Value],
    ) -> Result<Vec<Value>, Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::InvokeAwait);
        req.u64(instance.0);
        req.string(export_name);
        req.list(args, |w, v| write_value(w, v));
        let body = self.unary(corr, req, MethodTag::InvokeAwait).await?;
        let mut r = Reader::new(&body);
        let out = r.list(read_value).map_err(codec_transport)?;
        Ok(out)
    }

    /// Start a background invocation. Returns a `JobHandle` that the
    /// client can poll, await, cancel, or detach. The wire shape is
    /// identical to `invoke_await` — same arg encoding — so `client.
    /// submit_invoke(...)` is a drop-in for callers who want the guest
    /// to keep running after they walk away.
    pub async fn submit_invoke(
        &self,
        instance: InstanceHandle,
        export_name: &str,
        args: &[Value],
    ) -> Result<JobHandle, Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::InvokeSubmit);
        req.u64(instance.0);
        req.string(export_name);
        req.list(args, |w, v| write_value(w, v));
        let body = self.unary(corr, req, MethodTag::InvokeSubmit).await?;
        let mut r = Reader::new(&body);
        let h = r.u64().map_err(codec_transport)?;
        Ok(JobHandle(h))
    }

    /// Non-blocking peek at a job's current state.
    pub async fn job_poll(&self, job: JobHandle) -> Result<JobState, Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::JobPoll);
        req.u64(job.0);
        let body = self.unary(corr, req, MethodTag::JobPoll).await?;
        let mut r = Reader::new(&body);
        read_job_state(&mut r).map_err(codec_transport)
    }

    /// Block until the job reaches a terminal state, then return the
    /// results (or propagate the failure / cancellation as a client-
    /// side `Error`). This is the "finish what submit started" call.
    pub async fn job_await(&self, job: JobHandle) -> Result<Vec<Value>, Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::JobAwait);
        req.u64(job.0);
        let body = self.unary(corr, req, MethodTag::JobAwait).await?;
        let mut r = Reader::new(&body);
        match read_job_state(&mut r).map_err(codec_transport)? {
            JobState::Finished(vs) => Ok(vs),
            JobState::Failed(e) => Err(Error::Rpc(e)),
            JobState::Cancelled => Err(Error::Rpc(RpcError {
                message: "job cancelled".into(),
                kind: ErrorKind::PermissionDenied,
            })),
            JobState::Running => Err(Error::Transport(
                "job_await returned Running — daemon bug".into(),
            )),
        }
    }

    /// Signal cooperative cancellation. Returns as soon as the request
    /// is acked; the daemon flips the cancel bit and bumps the engine
    /// epoch, which trips the guest at its next epoch check.
    pub async fn job_cancel(&self, job: JobHandle) -> Result<(), Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::JobCancel);
        req.u64(job.0);
        self.unary(corr, req, MethodTag::JobCancel).await?;
        Ok(())
    }

    /// Tell the daemon this client is walking away. The job keeps
    /// running and its result is held until a subsequent `job_await`
    /// consumes it — from any client sharing the session token.
    pub async fn job_detach(&self, job: JobHandle) -> Result<(), Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::JobDetach);
        req.u64(job.0);
        self.unary(corr, req, MethodTag::JobDetach).await?;
        Ok(())
    }

    /// Fetch the daemon's `RuntimeInfo`.
    pub async fn get_info(&self) -> Result<RuntimeInfo, Error> {
        let corr = self.next_corr().await;
        let req = request_bytes(corr, MethodTag::GetInfo);
        let body = self.unary(corr, req, MethodTag::GetInfo).await?;
        let mut r = Reader::new(&body);
        read_runtime_info(&mut r).map_err(codec_transport)
    }

    /// Drop a runtime. Cascades to modules and instances on the
    /// daemon side.
    pub async fn runtime_drop(&self, h: RuntimeHandle) -> Result<(), Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::RuntimeDrop);
        req.u64(h.0);
        self.unary(corr, req, MethodTag::RuntimeDrop).await?;
        Ok(())
    }

    /// Drop a component.
    pub async fn component_drop(&self, h: ComponentHandle) -> Result<(), Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::ComponentDrop);
        req.u64(h.0);
        self.unary(corr, req, MethodTag::ComponentDrop).await?;
        Ok(())
    }

    /// Drop an instance.
    pub async fn instance_drop(&self, h: InstanceHandle) -> Result<(), Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::InstanceDrop);
        req.u64(h.0);
        self.unary(corr, req, MethodTag::InstanceDrop).await?;
        Ok(())
    }

    /// Admin: list every active session on the daemon.
    ///
    /// Requires the token to carry the `admin` scope; without it the
    /// daemon responds with `PermissionDenied` and this call returns
    /// `Error::Rpc` with the matching kind.
    pub async fn admin_list_sessions(&self) -> Result<Vec<SessionSummary>, Error> {
        let corr = self.next_corr().await;
        let req = request_bytes(corr, MethodTag::ListSessions);
        let body = self.unary(corr, req, MethodTag::ListSessions).await?;
        let mut r = Reader::new(&body);
        let out = r.list(read_session_summary).map_err(codec_transport)?;
        Ok(out)
    }

    /// Admin: fetch a single session's resource-count summary.
    pub async fn admin_session_inspect(&self, name: &str) -> Result<SessionSummary, Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::SessionInspect);
        req.string(name);
        let body = self.unary(corr, req, MethodTag::SessionInspect).await?;
        let mut r = Reader::new(&body);
        read_session_summary(&mut r).map_err(codec_transport)
    }

    /// Admin: drop a session from the registry.
    pub async fn admin_session_close(&self, name: &str) -> Result<(), Error> {
        let corr = self.next_corr().await;
        let mut req = request_bytes(corr, MethodTag::SessionClose);
        req.string(name);
        self.unary(corr, req, MethodTag::SessionClose).await?;
        Ok(())
    }

    /// Admin: daemon health probe. Cheap; safe to poll for status
    /// panels.
    pub async fn admin_daemon_status(&self) -> Result<DaemonStatus, Error> {
        let corr = self.next_corr().await;
        let req = request_bytes(corr, MethodTag::DaemonStatus);
        let body = self.unary(corr, req, MethodTag::DaemonStatus).await?;
        let mut r = Reader::new(&body);
        read_daemon_status(&mut r).map_err(codec_transport)
    }

    async fn unary(
        &self,
        corr: u32,
        req: Writer,
        want: MethodTag,
    ) -> Result<Vec<u8>, Error> {
        match self.send_and_wait(corr, req.into_bytes()).await? {
            Reply::Ok { tag, body } if tag == want => Ok(body),
            Reply::Ok { tag, .. } => Err(Error::Transport(format!(
                "reply tag mismatch: got {tag:?}, want {want:?}"
            ))),
            Reply::Err(e) => Err(Error::Rpc(e)),
        }
    }
}

/// Typed handle for a daemon-side runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeHandle(Handle);

/// Typed handle for a daemon-side component (core-wasm module today).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentHandle(Handle);

/// Typed handle for a daemon-side instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstanceHandle(Handle);

/// Typed handle for a daemon-side background job. Distinct from
/// `InstanceHandle` so the compiler catches "polled a runtime instead
/// of a job" mixups at the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobHandle(pub Handle);

impl JobHandle {
    /// The raw wire handle. Exposed for admin tooling that needs to
    /// stringify a job id (the client's own API doesn't need this).
    pub fn raw(self) -> Handle {
        self.0
    }
}

fn codec_transport(e: tegmentum_rpc_codec::CodecError) -> Error {
    Error::Transport(format!("decode: {e}"))
}

async fn reader_loop<R>(r: &mut R, shared: &Shared) -> String
where
    R: tokio::io::AsyncRead + Unpin,
{
    loop {
        let payload = match frame::read_frame(r, MAX_FRAME).await {
            Ok(Some(p)) => p,
            Ok(None) => return "eof".into(),
            Err(e) => return format!("read frame: {e}"),
        };
        let mut rdr = Reader::new(&payload);
        let hdr = match Header::read(&mut rdr) {
            Ok(h) => h,
            Err(e) => return format!("decode header: {e}"),
        };
        let reply = match hdr.msg_type {
            MsgType::Response => Reply::Ok {
                tag: hdr.method_tag,
                body: payload[HEADER_LEN..].to_vec(),
            },
            MsgType::Error => match read_error(&mut rdr) {
                Ok(e) => Reply::Err(e),
                Err(e) => return format!("decode error body: {e}"),
            },
            MsgType::Request => return "server sent a Request".into(),
            MsgType::Event => {
                // Events are not part of the MVP surface. Silently
                // drop; a real event stream would demux by corr-id
                // or event-id here.
                continue;
            }
        };
        if let Some(tx) = shared.pending.lock().await.remove(&hdr.corr_id) {
            let _ = tx.send(reply);
        }
        // Else: a spurious response for a corr-id we didn't register.
        // Drop it — this is a benign server bug, not fatal.
    }
}

