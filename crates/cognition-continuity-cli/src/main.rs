//! `cognition-continuity` CLI — Phase 1c of
//! `docs/spec/cognition-inference-continuity.md`.
//!
//! Two verbs:
//!
//! ```text
//! cognition-continuity handoff <target-url> --envelope <path>
//!     Read a sealed ContinuityEnvelope from `--envelope` (JSON),
//!     POST it to `<target-url>` (usually `http://host:port/handoff`),
//!     print the HandoffAck as JSON on stdout. Non-zero exit on
//!     `Rejected` acks.
//!
//! cognition-continuity serve <bind-addr>
//!     Bind a smoke destination on <bind-addr> (e.g.
//!     `127.0.0.1:8080`), accept ONE envelope, respond with
//!     `Rejected { reason = "smoke-mode: no engine registered" }`.
//!     Meant for CLI-level round-trip smoke, NOT a production
//!     destination — a real destination hosts a
//!     DestinationBridge with an EngineModel loaded.
//! ```
//!
//! This crate is intentionally thin: everything real lives in
//! `cognition-continuity`. The verb layer just provides a
//! command-line boundary an operator or CI job can drive.

use std::io::Read;
use std::net::SocketAddr;
use std::path::Path;
use std::process::ExitCode;

use cognition_continuity::{HttpDestinationServer, HttpSourceSender};
use wasm_continuity::{ContinuityEnvelope, Generation};
use wasm_continuity_transport::HandoffAck;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (cmd, rest) = match args.split_first() {
        Some(x) => x,
        None => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    let result = match cmd.as_str() {
        "handoff" => cmd_handoff(rest),
        "serve" => cmd_serve(rest),
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        "-V" | "--version" => {
            println!(
                "cognition-continuity {}",
                env!("CARGO_PKG_VERSION")
            );
            return ExitCode::SUCCESS;
        }
        other => Err(format!("unknown subcommand {other:?}\n\n{}", usage())),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("cognition-continuity: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> &'static str {
    "cognition-continuity — inference-continuity ops CLI\n\n\
     USAGE:\n\
       cognition-continuity handoff <target-url> --envelope <path>\n\
       cognition-continuity serve <bind-addr>\n\
       cognition-continuity [-h|--help]\n\
       cognition-continuity [-V|--version]"
}

// ── handoff ─────────────────────────────────────────────────────

fn cmd_handoff(args: &[String]) -> Result<(), String> {
    let mut positional: Vec<&String> = Vec::new();
    let mut envelope_path: Option<&String> = None;
    let mut max_body_bytes: usize = 32 * 1024 * 1024; // 32 MiB
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--envelope" => {
                envelope_path = Some(
                    args.get(i + 1)
                        .ok_or("`--envelope` requires a path")?,
                );
                i += 2;
            }
            "--max-body-bytes" => {
                max_body_bytes = args
                    .get(i + 1)
                    .ok_or("`--max-body-bytes` requires a value (bytes)")?
                    .parse::<usize>()
                    .map_err(|e| format!("`--max-body-bytes`: {e}"))?;
                i += 2;
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown flag {other:?} for `handoff`"));
            }
            _ => {
                positional.push(&args[i]);
                i += 1;
            }
        }
    }
    let target = positional
        .first()
        .ok_or("handoff requires <target-url> (e.g. http://host:port/handoff)")?;

    // Load envelope — path arg or stdin fallback.
    let envelope_bytes = match envelope_path {
        Some(p) => std::fs::read(Path::new(p.as_str()))
            .map_err(|e| format!("read envelope {p}: {e}"))?,
        None => {
            let mut buf = Vec::new();
            std::io::stdin()
                .read_to_end(&mut buf)
                .map_err(|e| format!("read stdin: {e}"))?;
            buf
        }
    };
    let envelope: ContinuityEnvelope = serde_json::from_slice(&envelope_bytes)
        .map_err(|e| format!("parse envelope JSON: {e}"))?;

    let sender = HttpSourceSender::new(target.as_str())
        .with_max_body_bytes(max_body_bytes);
    let ack = sender
        .send(&envelope)
        .map_err(|e| format!("http handoff: {e}"))?;

    let ack_json = match &ack {
        HandoffAck::Activated {
            activated_generation,
        } => serde_json::json!({
            "ack": "activated",
            "activated_generation": activated_generation.get(),
        }),
        HandoffAck::Rejected { reason } => serde_json::json!({
            "ack": "rejected",
            "reason": reason,
        }),
    };
    println!("{}", serde_json::to_string_pretty(&ack_json).unwrap());
    match ack {
        HandoffAck::Activated { .. } => Ok(()),
        HandoffAck::Rejected { reason } => Err(format!(
            "destination rejected: {reason}"
        )),
    }
}

// ── serve ───────────────────────────────────────────────────────

fn cmd_serve(args: &[String]) -> Result<(), String> {
    let mut positional: Vec<&String> = Vec::new();
    let mut accept_reason: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--accept-with-generation" => {
                let raw = args
                    .get(i + 1)
                    .ok_or("`--accept-with-generation` requires an integer")?;
                let n: u64 = raw
                    .parse::<u64>()
                    .map_err(|e| format!("`--accept-with-generation`: {e}"))?;
                accept_reason = Some(format!("__ACCEPT__:{n}"));
                i += 2;
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown flag {other:?} for `serve`"));
            }
            _ => {
                positional.push(&args[i]);
                i += 1;
            }
        }
    }
    let bind = positional
        .first()
        .ok_or("serve requires <bind-addr> (e.g. 127.0.0.1:0)")?;
    let addr: SocketAddr = bind
        .parse::<SocketAddr>()
        .map_err(|e| format!("parse `{bind}`: {e}"))?;

    let smoke_reason = accept_reason.clone();
    let (bound, join) = HttpDestinationServer::serve_one(addr, move |env| {
        // Smoke destination — no real EngineModel wired.
        // Either fail-safe reject (default) or forced-accept for
        // round-trip proving.
        if let Some(marker) = &smoke_reason {
            if let Some(rest) = marker.strip_prefix("__ACCEPT__:") {
                if let Ok(g) = rest.parse::<u64>() {
                    return Ok(Generation::new(g));
                }
            }
        }
        Err(cognition_continuity::RestoreError::Preflight(
            cognition_continuity::PreflightError::EngineIdentity {
                need: "cognition-continuity-cli: smoke mode has no engine".into(),
                have: Vec::new(),
            },
        ))
        .map(|g: Generation| g) // type inference kicker
    })
    .map_err(|e| format!("bind: {e}"))?;

    println!(
        "listening on http://{bound}/handoff — one-shot smoke destination"
    );
    let ack = join.join().map_err(|_| "server thread panicked".to_string())?;
    let ack = ack.map_err(|e| format!("server: {e}"))?;
    let ack_json = match ack {
        HandoffAck::Activated {
            activated_generation,
        } => serde_json::json!({
            "ack": "activated",
            "activated_generation": activated_generation.get(),
        }),
        HandoffAck::Rejected { reason } => serde_json::json!({
            "ack": "rejected",
            "reason": reason,
        }),
    };
    println!("{}", serde_json::to_string_pretty(&ack_json).unwrap());
    Ok(())
}
