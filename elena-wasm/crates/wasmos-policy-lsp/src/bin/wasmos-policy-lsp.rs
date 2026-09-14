//! `wasmos-policy-lsp` binary — LSP shim for the Vela `wasmos-policy` DSL.
//!
//! Usage:
//!
//! ```text
//! wasmos-policy-lsp --stdio
//! ```
//!
//! `--stdio` is the only supported transport in Phase-3; it's also the
//! default when no flag is passed (editors that don't set an argv
//! still get a working server).
//!
//! Logging goes to stderr — LSP clients that redirect stderr into a
//! per-server log panel (e.g. Neovim's `:LspLog`) see the trace.
//! Setting `WASMOS_POLICY_LSP_LOG=debug` bumps the verbosity.

use tracing_subscriber::EnvFilter;
use wasmos_policy_lsp::Backend;

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_env("WASMOS_POLICY_LSP_LOG")
                .unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    // The only "flag" we recognize is `--stdio` — everything else is
    // treated as a request for `--stdio` too, since Phase-3 doesn't
    // offer any other transport. Explicit is better than implicit;
    // unknown args log a warning but don't fail.
    let args = std::env::args().skip(1);
    for arg in args {
        match arg.as_str() {
            "--stdio" => {}
            "--help" | "-h" => {
                eprintln!("wasmos-policy-lsp {}", env!("CARGO_PKG_VERSION"));
                eprintln!("Usage: wasmos-policy-lsp [--stdio]");
                eprintln!();
                eprintln!("Language Server Protocol shim for the Vela wasmos-policy DSL.");
                eprintln!("Speaks stdio LSP — spawn from an editor extension.");
                return;
            }
            "--version" | "-V" => {
                println!("wasmos-policy-lsp {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            other => {
                tracing::warn!(argument = other, "ignoring unrecognized argument");
            }
        }
    }

    Backend::serve_stdio().await;
}
