//! ADR-0035 Phase-3 build-agent library (honest-limits C1).
//!
//! The protocol loop and dispatcher. Shipped as a library so test
//! environments can drive it over an in-memory duplex or a TCP
//! socket without the vsock-wrapped `main.rs` wrapper.
//!
//! The agent's job is small on purpose:
//!
//! 1. Accept one authenticated connection.
//! 2. Read one `AuthHello`; compare `capability_hex` against the
//!    token the provider baked into our boot env (cmdline arg or
//!    env var). Mismatch → close + exit non-zero.
//! 3. Reply `AuthAck { version: 1, features: ["v1"] }`.
//! 4. Read one `ExecuteRequest`; validate argv is non-empty + cwd
//!    is a reachable path.
//! 5. Spawn `tokio::process::Command` with the request's argv +
//!    env + cwd + stdin disposition.
//! 6. Pump child stdout → `Frame::Stdout`; stderr → `Frame::Stderr`.
//! 7. On terminal: send `Frame::Exited { code }`. On wire cancel:
//!    kill the child and send `Frame::Exited { code: None }`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::process::Command;

use wasmos_exec_protocol::{
    AuthAck, Exited, Failed, Frame, ProtocolError, Started, StdinMode,
};

/// Per-connection authentication config. The expected
/// `capability_hex` is read from the worker's boot env by `main.rs`
/// and passed in.
#[derive(Debug, Clone)]
pub struct AgentConfig {
    pub expected_capability_hex: String,
}

#[derive(Debug, Error)]
pub enum AgentError {
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error("auth: expected AuthHello, got {0:?}")]
    AuthWrongFrame(FrameLabel),
    #[error("auth: capability mismatch")]
    AuthMismatch,
    #[error("request: expected ExecuteRequest, got {0:?}")]
    RequestWrongFrame(FrameLabel),
    #[error("request: argv is empty")]
    EmptyArgv,
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// Compact label for a Frame variant — used in error messages so a
/// bad peer's frame choice is debuggable.
#[derive(Debug, Clone, Copy)]
pub enum FrameLabel {
    AuthHello,
    AuthAck,
    ExecuteRequest,
    Started,
    Stdout,
    Stderr,
    FilesystemChanged,
    Artifact,
    Exited,
    Failed,
    Cancel,
    Unknown,
}

fn frame_label(f: &Frame) -> FrameLabel {
    match f {
        Frame::AuthHello(_) => FrameLabel::AuthHello,
        Frame::AuthAck(_) => FrameLabel::AuthAck,
        Frame::ExecuteRequest(_) => FrameLabel::ExecuteRequest,
        Frame::Started(_) => FrameLabel::Started,
        Frame::Stdout(_) => FrameLabel::Stdout,
        Frame::Stderr(_) => FrameLabel::Stderr,
        Frame::FilesystemChanged(_) => FrameLabel::FilesystemChanged,
        Frame::Artifact(_) => FrameLabel::Artifact,
        Frame::Exited(_) => FrameLabel::Exited,
        Frame::Failed(_) => FrameLabel::Failed,
        Frame::Cancel => FrameLabel::Cancel,
        Frame::Unknown { .. } => FrameLabel::Unknown,
    }
}

/// Serve one connection to completion. Returns on terminal event
/// or protocol error. Does not retry — the caller re-accepts if a
/// second connection is desired (the Phase-3 agent is one-shot
/// per lease).
pub async fn serve<S>(
    mut io: S,
    config: &AgentConfig,
) -> Result<(), AgentError>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    // 1) Handshake.
    let hello = wasmos_exec_protocol::read_frame(&mut io).await?;
    let hello = match hello {
        Frame::AuthHello(h) => h,
        other => return Err(AgentError::AuthWrongFrame(frame_label(&other))),
    };
    if hello.capability_hex != config.expected_capability_hex {
        tracing::warn!(
            "auth: capability mismatch (len got {}, expected {})",
            hello.capability_hex.len(),
            config.expected_capability_hex.len()
        );
        return Err(AgentError::AuthMismatch);
    }
    wasmos_exec_protocol::write_frame(
        &mut io,
        &Frame::AuthAck(AuthAck {
            version: wasmos_exec_protocol::VERSION,
            features: vec!["v1".into()],
        }),
    )
    .await?;

    // 2) Receive the one ExecuteRequest the agent serves per
    //    connection.
    let req_frame = wasmos_exec_protocol::read_frame(&mut io).await?;
    let req = match req_frame {
        Frame::ExecuteRequest(r) => r,
        other => return Err(AgentError::RequestWrongFrame(frame_label(&other))),
    };
    if req.argv.is_empty() {
        return Err(AgentError::EmptyArgv);
    }

    // 3) Dispatch. If anything fails before process spawn,
    //    surface it as Frame::Failed.
    let program = &req.argv[0];
    let args: Vec<&String> = req.argv[1..].iter().collect();
    let cwd = PathBuf::from(&req.cwd);

    let mut cmd = Command::new(program);
    cmd.args(&args)
        .current_dir(&cwd)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd.env_clear();
    for (k, v) in &req.env {
        cmd.env(k, v);
    }
    for passthrough in HOST_ENV_PASSTHROUGH {
        if !req.env.contains_key(*passthrough) {
            if let Ok(v) = std::env::var(passthrough) {
                cmd.env(passthrough, v);
            }
        }
    }
    match req.stdin_mode {
        StdinMode::Null => {
            cmd.stdin(Stdio::null());
        }
        StdinMode::Piped => {
            cmd.stdin(Stdio::piped());
        }
        StdinMode::Inherit => {
            cmd.stdin(Stdio::inherit());
        }
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            wasmos_exec_protocol::write_frame(
                &mut io,
                &Frame::Failed(Failed {
                    reason: format!("spawn {program:?}: {e}"),
                }),
            )
            .await?;
            return Err(AgentError::Io(e));
        }
    };
    let pid = child.id().unwrap_or(0);
    let started_at_unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    wasmos_exec_protocol::write_frame(
        &mut io,
        &Frame::Started(Started { pid, started_at_unix_ms }),
    )
    .await?;

    // 4) Pump stdout/stderr to the wire concurrently with waiting
    //    for the child + optional cancel frame.
    let (mut io_r, mut io_w) = tokio::io::split(io);
    let child_stdout = child.stdout.take();
    let child_stderr = child.stderr.take();
    let (frame_tx, mut frame_rx) = tokio::sync::mpsc::channel::<Frame>(64);
    let out_tx = frame_tx.clone();
    let err_tx = frame_tx.clone();

    let out_task = tokio::spawn(async move {
        if let Some(stdout) = child_stdout {
            pump_stream(stdout, out_tx, true).await;
        }
    });
    let err_task = tokio::spawn(async move {
        if let Some(stderr) = child_stderr {
            pump_stream(stderr, err_tx, false).await;
        }
    });

    // Drain reader for a Cancel frame while the child runs.
    let cancel_signal = tokio::sync::oneshot::channel::<()>();
    let (cancel_tx, mut cancel_rx) = cancel_signal;
    let reader_task = tokio::spawn(async move {
        loop {
            match wasmos_exec_protocol::read_frame(&mut io_r).await {
                Ok(Frame::Cancel) => {
                    let _ = cancel_tx.send(());
                    return;
                }
                Ok(_other) => {
                    // Phase-3 agent ignores unexpected mid-stream
                    // frames; a tighter version would send Failed.
                }
                Err(_) => return,
            }
        }
    });

    // Terminal reason.
    let exit_code: Option<i32> = tokio::select! {
        wait = child.wait() => match wait {
            Ok(status) => status.code(),
            Err(e) => {
                tracing::warn!(error = %e, "child wait failed");
                None
            }
        },
        _ = &mut cancel_rx => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            None
        }
    };

    // Drain pump tasks so no bytes are lost before Exited lands.
    reader_task.abort();
    let _ = out_task.await;
    let _ = err_task.await;
    // Drain any already-queued stdout/stderr frames.
    while let Ok(f) = frame_rx.try_recv() {
        wasmos_exec_protocol::write_frame(&mut io_w, &f).await?;
    }
    // Also drain anything still arriving right after task shutdown.
    while let Some(f) = frame_rx.recv().await {
        wasmos_exec_protocol::write_frame(&mut io_w, &f).await?;
    }

    wasmos_exec_protocol::write_frame(
        &mut io_w,
        &Frame::Exited(Exited { code: exit_code }),
    )
    .await?;
    Ok(())
}

async fn pump_stream<R>(
    mut r: R,
    tx: tokio::sync::mpsc::Sender<Frame>,
    is_stdout: bool,
) where
    R: AsyncRead + Unpin,
{
    let mut buf = vec![0u8; 4096];
    loop {
        match r.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                let payload = Bytes::copy_from_slice(&buf[..n]);
                let frame = if is_stdout {
                    Frame::Stdout(payload)
                } else {
                    Frame::Stderr(payload)
                };
                if tx.send(frame).await.is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

const HOST_ENV_PASSTHROUGH: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "TERM",
    "TMPDIR",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
];

/// Read the capability hex token from the worker's boot env.
/// Precedence:
///   1. `WASMOS_LEASE_TOKEN` env var (set by cloud providers that
///      can inject env on worker boot).
///   2. `wasmos.cap=<hex>` kernel cmdline arg (set by the
///      Firecracker provider via BootPlan.capability_token_hex).
pub fn read_capability_token_hex() -> Option<String> {
    if let Ok(v) = std::env::var("WASMOS_LEASE_TOKEN") {
        return Some(v);
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(cmdline) = std::fs::read_to_string("/proc/cmdline") {
            return find_cmdline_token(&cmdline);
        }
    }
    None
}

/// Parse a Linux cmdline looking for `wasmos.cap=<hex>`.
pub fn find_cmdline_token(cmdline: &str) -> Option<String> {
    for arg in cmdline.split_whitespace() {
        if let Some(rest) = arg.strip_prefix("wasmos.cap=") {
            return Some(rest.to_string());
        }
    }
    None
}

/// Convert an ExecuteRequest-ready env map into something the
/// test suite can match against. Lives here (not inlined) so a
/// future A2-style follow-up can thread richer workspace
/// semantics through.
#[allow(dead_code)]
fn passthrough_env(explicit: &HashMap<String, String>) -> HashMap<String, String> {
    let mut out = explicit.clone();
    for passthrough in HOST_ENV_PASSTHROUGH {
        if !out.contains_key(*passthrough) {
            if let Ok(v) = std::env::var(passthrough) {
                out.insert((*passthrough).into(), v);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use wasmos_exec_protocol::{AuthHello, ExecuteRequest, Frame, StdinMode};

    #[test]
    fn cmdline_token_parse_present() {
        let line = "console=ttyS0 wasmos.cap=deadbeef quiet";
        assert_eq!(find_cmdline_token(line), Some("deadbeef".into()));
    }

    #[test]
    fn cmdline_token_parse_absent() {
        assert_eq!(find_cmdline_token("console=ttyS0 quiet"), None);
    }

    /// Serve one agent connection over an in-memory duplex, with
    /// a test harness acting as the host provider.
    async fn run_single_exec(
        argv: Vec<String>,
    ) -> Result<(Vec<u8>, Vec<u8>, Option<i32>), AgentError> {
        let (host_io, agent_io) = tokio::io::duplex(8192);
        let config = AgentConfig {
            expected_capability_hex: "cap-123".into(),
        };
        let agent = tokio::spawn(async move { serve(agent_io, &config).await });

        let (mut host_r, mut host_w) = tokio::io::split(host_io);

        // Host side: handshake + ExecuteRequest.
        wasmos_exec_protocol::write_frame(
            &mut host_w,
            &Frame::AuthHello(AuthHello {
                capability_hex: "cap-123".into(),
                features: vec!["v1".into()],
            }),
        )
        .await
        .unwrap();
        let ack = wasmos_exec_protocol::read_frame(&mut host_r).await.unwrap();
        assert!(matches!(ack, Frame::AuthAck(_)));

        wasmos_exec_protocol::write_frame(
            &mut host_w,
            &Frame::ExecuteRequest(ExecuteRequest {
                request_id: "r1".into(),
                workspace_id: None,
                argv,
                cwd: ".".into(),
                env: HashMap::new(),
                stdin_mode: StdinMode::Null,
                tty: false,
                timeout_ms: Some(5_000),
                network_policy: None,
            }),
        )
        .await
        .unwrap();

        // Host side: collect frames until Exited/Failed.
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut code: Option<i32> = None;
        loop {
            let frame = wasmos_exec_protocol::read_frame(&mut host_r).await.unwrap();
            match frame {
                Frame::Stdout(b) => stdout.extend_from_slice(&b),
                Frame::Stderr(b) => stderr.extend_from_slice(&b),
                Frame::Exited(Exited { code: c }) => {
                    code = c;
                    break;
                }
                Frame::Failed(_) => break,
                _ => {}
            }
        }
        agent.await.unwrap()?;
        Ok((stdout, stderr, code))
    }

    #[tokio::test]
    async fn echo_hello_round_trips() {
        let (stdout, _stderr, code) =
            run_single_exec(vec!["/bin/echo".into(), "hello-agent".into()])
                .await
                .unwrap();
        assert_eq!(code, Some(0));
        assert_eq!(String::from_utf8_lossy(&stdout).trim(), "hello-agent");
    }

    #[tokio::test]
    async fn nonzero_exit_propagates() {
        let (_s, _e, code) =
            run_single_exec(vec!["/bin/sh".into(), "-c".into(), "exit 42".into()])
                .await
                .unwrap();
        assert_eq!(code, Some(42));
    }

    #[tokio::test]
    async fn auth_mismatch_rejected() {
        let (host_io, agent_io) = tokio::io::duplex(1024);
        let config = AgentConfig {
            expected_capability_hex: "correct-token".into(),
        };
        let agent = tokio::spawn(async move { serve(agent_io, &config).await });

        let (_host_r, mut host_w) = tokio::io::split(host_io);
        wasmos_exec_protocol::write_frame(
            &mut host_w,
            &Frame::AuthHello(AuthHello {
                capability_hex: "wrong-token".into(),
                features: vec!["v1".into()],
            }),
        )
        .await
        .unwrap();
        drop(host_w); // half-close so the agent sees EOF after
        let err = agent.await.unwrap().unwrap_err();
        assert!(matches!(err, AgentError::AuthMismatch));
    }

    #[tokio::test]
    async fn wrong_first_frame_rejected() {
        let (host_io, agent_io) = tokio::io::duplex(1024);
        let config = AgentConfig {
            expected_capability_hex: "x".into(),
        };
        let agent = tokio::spawn(async move { serve(agent_io, &config).await });
        let (_host_r, mut host_w) = tokio::io::split(host_io);
        // Send a Cancel frame first — not AuthHello.
        wasmos_exec_protocol::write_frame(&mut host_w, &Frame::Cancel)
            .await
            .unwrap();
        drop(host_w);
        let err = agent.await.unwrap().unwrap_err();
        assert!(matches!(err, AgentError::AuthWrongFrame(_)));
    }
}
