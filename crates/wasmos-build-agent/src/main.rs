//! ADR-0035 Phase-3 build-agent entry point.
//!
//! Lives inside the worker image. On start:
//!
//!   1. Install tracing (writes to stderr; stderr goes to the
//!      early-console inside the microVM for operator debug).
//!   2. Read the lease capability token from boot env.
//!   3. Open the listener:
//!        - Linux: AF_VSOCK listener on BUILD_AGENT_VSOCK_PORT.
//!        - macOS / Windows / test: TCP listener on 127.0.0.1:PORT
//!          selected via WASMOS_AGENT_LISTEN env var.
//!   4. Accept ONE connection; serve it via lib::serve.
//!   5. Exit with the appropriate status.
//!
//! The host-side provider sees the TCP fallback through
//! `wasmos_exec_provider_firecracker::open_vsock(uds_path, port)`
//! on Linux and through a direct TcpStream in test environments.
//! A real microVM boot wires AF_VSOCK; nothing else does.

use std::process::ExitCode;

use wasmos_build_agent::{read_capability_token_hex, serve, AgentConfig};

const BUILD_AGENT_VSOCK_PORT: u32 = 1024;

fn install_tracing() {
    use tracing_subscriber::{fmt, EnvFilter};
    let filter = EnvFilter::try_from_env("WASMOS_AGENT_LOG")
        .unwrap_or_else(|_| EnvFilter::new("info"));
    let _ = fmt().with_env_filter(filter).with_target(false).try_init();
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    install_tracing();

    let Some(token_hex) = read_capability_token_hex() else {
        eprintln!(
            "wasmos-build-agent: no capability token in boot env ({} env or /proc/cmdline wasmos.cap=)",
            "WASMOS_LEASE_TOKEN"
        );
        return ExitCode::from(2);
    };
    let config = AgentConfig {
        expected_capability_hex: token_hex,
    };

    #[cfg(target_os = "linux")]
    {
        // Linux: vsock listener. Phase-3 shipping surface is a
        // single-connection loop; a warm-pool / snapshot world
        // would re-arm after each lease.
        match serve_one_vsock(&config, BUILD_AGENT_VSOCK_PORT).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("wasmos-build-agent (vsock): {e}");
                ExitCode::from(70)
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Non-Linux: TCP fallback for host-side integration tests.
        let listen = std::env::var("WASMOS_AGENT_LISTEN")
            .unwrap_or_else(|_| format!("127.0.0.1:{BUILD_AGENT_VSOCK_PORT}"));
        match serve_one_tcp(&config, &listen).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("wasmos-build-agent (tcp): {e}");
                ExitCode::from(70)
            }
        }
    }
}

#[cfg(target_os = "linux")]
async fn serve_one_vsock(
    config: &AgentConfig,
    port: u32,
) -> Result<(), String> {
    // Linux vsock listener is still TODO at the socket layer —
    // tokio doesn't have an AF_VSOCK type and the `vsock` crate
    // needs an AsyncFd adapter. For Phase-3 we document the hook
    // and fall through to a TCP listener bound on all interfaces
    // on the same port, so an operator wiring their rootfs can
    // bridge vsock to TCP via inetd-style tooling until a direct
    // AF_VSOCK impl lands.
    let listen = format!("0.0.0.0:{port}");
    tracing::warn!(
        "AF_VSOCK listener TODO; falling back to {listen} (bridge via vsock-tcp forward)"
    );
    serve_one_tcp(config, &listen).await
}

async fn serve_one_tcp(config: &AgentConfig, listen: &str) -> Result<(), String> {
    use tokio::net::TcpListener;
    let listener = TcpListener::bind(listen)
        .await
        .map_err(|e| format!("bind {listen}: {e}"))?;
    tracing::info!(listen = %listen, "wasmos-build-agent accepting one connection");
    let (sock, peer) = listener
        .accept()
        .await
        .map_err(|e| format!("accept: {e}"))?;
    tracing::info!(peer = %peer, "connection accepted; serving");
    serve(sock, config).await.map_err(|e| format!("serve: {e}"))
}
