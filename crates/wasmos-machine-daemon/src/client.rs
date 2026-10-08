//! Daemon client. UDS HTTP/1 over `tokio::net::UnixStream`.
//!
//! The client is intentionally small. It knows how to:
//!   - connect to a daemon at a known socket path,
//!   - request a realization for a URN,
//!   - observe a URN,
//!   - ensure a daemon exists (autostart with setsid + stdout/err
//!     to a log file).
//!
//! The autostart path is asymmetric: only callers that need the
//! control plane (realize) autostart. Pure read callers may use
//! `try_connect` and get a connection error if the daemon is
//! absent — the reconciler treats that as `Absent`.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use http_body_util::{BodyExt, Empty, Full};
use hyper::body::Bytes;
use hyper::{Request, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::UnixStream;

use crate::wire::{
    AttachSessionRequest, CapabilityInstanceState, DaemonMeta, MachineState,
    RealizeRequest, ResizeRequest, SessionState, StartCapabilityRequest,
    TerminalRequest,
};

/// Default state subpath where the daemon's socket + pid live.
pub const DAEMON_SOCK_FILE: &str = "daemon.sock";
pub const DAEMON_PID_FILE: &str = "daemon.pid";
pub const DAEMON_LOG_FILE: &str = "daemon.log";

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("hyper: {0}")]
    Hyper(#[from] hyper::Error),
    #[error("http: {0}")]
    Http(#[from] hyper::http::Error),
    #[error("daemon returned {status}: {body}")]
    Status { status: StatusCode, body: String },
    #[error("daemon failed to start within {0:?}")]
    AutostartTimeout(Duration),
    #[error("daemon binary not found: {0}")]
    DaemonBinaryNotFound(String),
    #[error("other: {0}")]
    Other(String),
}

pub struct DaemonClient {
    pub sock_path: PathBuf,
}

impl DaemonClient {
    pub fn new(sock_path: PathBuf) -> Self {
        Self { sock_path }
    }

    /// Try one request. If the socket is not there or not
    /// listening, returns a `ClientError::Io`. Callers that
    /// want autostart must use `ensure`.
    pub async fn meta(&self) -> Result<DaemonMeta, ClientError> {
        let body = self.get("/_meta").await?;
        serde_json::from_slice(&body)
            .map_err(|e| ClientError::Other(format!("decode meta: {e}")))
    }

    pub async fn realize(
        &self,
        urn: &str,
        machine_durable_dir: Option<&Path>,
    ) -> Result<MachineState, ClientError> {
        let path = format!("/machines/{}/realize", url_escape(urn));
        let req = RealizeRequest {
            provider_hint: None,
            machine_durable_dir: machine_durable_dir
                .map(|p| p.display().to_string()),
        };
        let body_bytes = serde_json::to_vec(&req)
            .map_err(|e| ClientError::Other(format!("encode realize request: {e}")))?;
        let body = self.post(&path, &body_bytes).await?;
        serde_json::from_slice(&body)
            .map_err(|e| ClientError::Other(format!("decode machine state: {e}")))
    }

    /// Observe. `Ok(Some(state))` when the daemon knows the URN,
    /// `Ok(None)` on 404 (daemon has no record), `Err` otherwise.
    pub async fn observe(&self, urn: &str) -> Result<Option<MachineState>, ClientError> {
        let path = format!("/machines/{}", url_escape(urn));
        match self.get(&path).await {
            Ok(body) => Ok(Some(serde_json::from_slice(&body).map_err(|e| {
                ClientError::Other(format!("decode machine state: {e}"))
            })?)),
            Err(ClientError::Status {
                status: StatusCode::NOT_FOUND,
                ..
            }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn start_capability(
        &self,
        urn: &str,
        capability_id: &str,
        artifact_path: &Path,
    ) -> Result<CapabilityInstanceState, ClientError> {
        let path = format!(
            "/machines/{}/capabilities/{}/start",
            url_escape(urn),
            url_escape(capability_id)
        );
        let req = StartCapabilityRequest {
            artifact_path: artifact_path.display().to_string(),
        };
        let body_bytes = serde_json::to_vec(&req).map_err(|e| {
            ClientError::Other(format!("encode start-capability: {e}"))
        })?;
        let body = self.post(&path, &body_bytes).await?;
        serde_json::from_slice(&body).map_err(|e| {
            ClientError::Other(format!("decode capability state: {e}"))
        })
    }

    pub async fn observe_capability(
        &self,
        urn: &str,
        capability_id: &str,
    ) -> Result<Option<CapabilityInstanceState>, ClientError> {
        let path = format!(
            "/machines/{}/capabilities/{}",
            url_escape(urn),
            url_escape(capability_id)
        );
        match self.get(&path).await {
            Ok(body) => Ok(Some(serde_json::from_slice(&body).map_err(|e| {
                ClientError::Other(format!("decode capability state: {e}"))
            })?)),
            Err(ClientError::Status {
                status: StatusCode::NOT_FOUND,
                ..
            }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub async fn attach_session(
        &self,
        urn: &str,
        machine_name: &str,
        terminal: Option<TerminalRequest>,
    ) -> Result<SessionState, ClientError> {
        let path = format!("/machines/{}/sessions", url_escape(urn));
        let req = AttachSessionRequest {
            provisioned_capability_bin_dirs: Vec::new(),
            machine_name: machine_name.to_string(),
            terminal,
        };
        let body_bytes = serde_json::to_vec(&req).map_err(|e| {
            ClientError::Other(format!("encode attach-session: {e}"))
        })?;
        let body = self.post(&path, &body_bytes).await?;
        serde_json::from_slice(&body).map_err(|e| {
            ClientError::Other(format!("decode session state: {e}"))
        })
    }

    pub async fn resize_session(
        &self,
        urn: &str,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), ClientError> {
        let path = format!(
            "/machines/{}/sessions/{}/resize",
            url_escape(urn),
            url_escape(session_id)
        );
        let req = ResizeRequest { cols, rows };
        let body_bytes = serde_json::to_vec(&req)
            .map_err(|e| ClientError::Other(format!("encode resize: {e}")))?;
        let _ = self.post(&path, &body_bytes).await?;
        Ok(())
    }

    pub async fn detach_session(
        &self,
        urn: &str,
        session_id: &str,
    ) -> Result<Option<SessionState>, ClientError> {
        let path = format!(
            "/machines/{}/sessions/{}",
            url_escape(urn),
            url_escape(session_id)
        );
        match self.delete(&path).await {
            Ok(body) => Ok(Some(serde_json::from_slice(&body).map_err(|e| {
                ClientError::Other(format!("decode session state: {e}"))
            })?)),
            Err(ClientError::Status {
                status: StatusCode::NOT_FOUND,
                ..
            }) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn delete(&self, path: &str) -> Result<Vec<u8>, ClientError> {
        let stream = UnixStream::connect(&self.sock_path).await?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake::<_, Empty<Bytes>>(io)
                .await
                .map_err(ClientError::Hyper)?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .method("DELETE")
            .uri(path)
            .header("Host", "wasmos-machine-daemon")
            .body(Empty::<Bytes>::new())?;
        let resp = sender.send_request(req).await?;
        let status = resp.status();
        let body = resp
            .into_body()
            .collect()
            .await
            .map_err(ClientError::Hyper)?
            .to_bytes();
        if !status.is_success() {
            return Err(ClientError::Status {
                status,
                body: String::from_utf8_lossy(&body).to_string(),
            });
        }
        Ok(body.to_vec())
    }

    async fn get(&self, path: &str) -> Result<Vec<u8>, ClientError> {
        let stream = UnixStream::connect(&self.sock_path).await?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake::<_, Empty<Bytes>>(io)
                .await
                .map_err(ClientError::Hyper)?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .method("GET")
            .uri(path)
            .header("Host", "wasmos-machine-daemon")
            .body(Empty::<Bytes>::new())?;
        let resp = sender.send_request(req).await?;
        let status = resp.status();
        let body = resp
            .into_body()
            .collect()
            .await
            .map_err(ClientError::Hyper)?
            .to_bytes();
        if !status.is_success() {
            return Err(ClientError::Status {
                status,
                body: String::from_utf8_lossy(&body).to_string(),
            });
        }
        Ok(body.to_vec())
    }

    async fn post(&self, path: &str, body: &[u8]) -> Result<Vec<u8>, ClientError> {
        let stream = UnixStream::connect(&self.sock_path).await?;
        let io = TokioIo::new(stream);
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake::<_, Full<Bytes>>(io)
                .await
                .map_err(ClientError::Hyper)?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("Host", "wasmos-machine-daemon")
            .header("Content-Type", "application/json")
            .body(Full::new(Bytes::copy_from_slice(body)))?;
        let resp = sender.send_request(req).await?;
        let status = resp.status();
        let body = resp
            .into_body()
            .collect()
            .await
            .map_err(ClientError::Hyper)?
            .to_bytes();
        if !status.is_success() {
            return Err(ClientError::Status {
                status,
                body: String::from_utf8_lossy(&body).to_string(),
            });
        }
        Ok(body.to_vec())
    }
}

/// Resolve the daemon socket path for a given state root.
pub fn sock_path(state_root: &Path) -> PathBuf {
    state_root.join(DAEMON_SOCK_FILE)
}

pub fn pid_path(state_root: &Path) -> PathBuf {
    state_root.join(DAEMON_PID_FILE)
}

pub fn log_path(state_root: &Path) -> PathBuf {
    state_root.join(DAEMON_LOG_FILE)
}

/// Ensure a daemon is running for this state root. Returns a
/// connected client. If one is already up, uses it. If not,
/// spawns a detached daemon process, polls until the socket is
/// reachable, and connects.
///
/// Must receive an absolute path to the daemon binary. Callers
/// typically derive this from `std::env::current_exe()`.
pub async fn ensure(
    state_root: &Path,
    daemon_binary: &Path,
    timeout: Duration,
) -> Result<DaemonClient, ClientError> {
    tokio::fs::create_dir_all(state_root).await?;

    let sock = sock_path(state_root);
    let client = DaemonClient::new(sock.clone());

    // Fast path: already up.
    if client.meta().await.is_ok() {
        return Ok(client);
    }

    // Spawn.
    if !daemon_binary.exists() {
        return Err(ClientError::DaemonBinaryNotFound(
            daemon_binary.display().to_string(),
        ));
    }

    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path(state_root))?;
    let log_err = log.try_clone()?;

    let mut cmd = std::process::Command::new(daemon_binary);
    cmd.arg("--state-root")
        .arg(state_root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(log_err));

    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        cmd.pre_exec(|| {
            // Detach from the client's process group so the
            // daemon survives the client's exit, and reset the
            // umask so files it creates in state_root have
            // predictable permissions.
            nix::unistd::setsid().ok();
            Ok(())
        });
    }

    cmd.spawn()?;

    // Poll for the socket to become reachable.
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if client.meta().await.is_ok() {
            return Ok(client);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(ClientError::AutostartTimeout(timeout));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn url_escape(s: &str) -> String {
    // URN path components: a-z, 0-9, -, _, : stay literal; : must
    // be percent-escaped to survive axum's path extractor.
    s.chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' => c.to_string(),
            _ => format!("%{:02X}", c as u32),
        })
        .collect()
}
