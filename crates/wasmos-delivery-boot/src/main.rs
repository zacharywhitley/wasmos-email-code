//! `wasmos-boot` — native embedder CLI for the WasmOS delivery
//! layer. The provision-mode counterpart to the JS shim's `boot()`.
//!
//! ```text
//! wasmos-boot \
//!     --manifest-url URL \
//!     --cas-origin URL \
//!     [--cache-dir DIR] \
//!     [--snapshot-dir DIR] \
//!     [--trust KID=HEX32 [--trust KID=HEX32 ...]] \
//!     [--allow-unsigned] \
//!     [--summary-json]
//! ```
//!
//! Pipeline lives in `lib.rs` as [`wasmos_delivery_boot::run_boot`] so
//! downstream binaries (`wasmos-nanos-node`, custom embedders) drive
//! the same sequence without re-implementing it. This module handles
//! only argv parsing + rendering.
//!
//! Exit codes: 0 on success, 1 on expected error (bad args, network
//! failure, signature failure, resolve failure), 2 on unexpected.

use std::path::PathBuf;
use std::process::ExitCode;

use wasmos_delivery_boot::{run_boot, BootConfig, BootSummary, HttpManifestFetcher};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-h" || a == "--help") {
        print_usage();
        return ExitCode::SUCCESS;
    }
    match parse_args(&args) {
        Ok(cli) => match run(&cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("wasmos-boot: {msg}");
                ExitCode::from(1)
            }
        },
        Err(msg) => {
            eprintln!("wasmos-boot: {msg}");
            print_usage();
            ExitCode::from(1)
        }
    }
}

fn print_usage() {
    eprintln!(
        "\
wasmos-boot — provision-mode delivery-layer boot (ADR-0017)

USAGE:
    wasmos-boot --manifest-url URL --cas-origin URL [FLAGS]

REQUIRED:
    --manifest-url URL          absolute URL of the manifest JSON
    --cas-origin URL            CAS origin, e.g. https://cas.example.com

FLAGS:
    --cache-dir DIR             filesystem CAS cache root (else memory-only)
    --snapshot-dir DIR          snapshot-cache directory (else no snapshot)
    --trust KID=HEX32           Ed25519 public key (32 bytes hex); repeatable
    --allow-unsigned            accept unsigned manifests (default: require)
    --signature-url URL         override signature URL (default: <manifest>.sig)
    --summary-json              emit machine-readable JSON to stdout

Exit codes: 0 ok, 1 expected error, 2 unexpected error.\
        "
    );
}

struct Cli {
    config: BootConfig,
    summary_json: bool,
}

fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut manifest_url: Option<String> = None;
    let mut cas_origin: Option<String> = None;
    let mut cache_dir: Option<PathBuf> = None;
    let mut snapshot_dir: Option<PathBuf> = None;
    let mut trust: Vec<(String, [u8; 32])> = Vec::new();
    let mut allow_unsigned = false;
    let mut signature_url: Option<String> = None;
    let mut summary_json = false;

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let take = |i: usize| -> Result<&String, String> {
            args.get(i + 1)
                .ok_or_else(|| format!("missing value for `{arg}`"))
        };
        match arg.as_str() {
            "--manifest-url" => {
                manifest_url = Some(take(i)?.clone());
                i += 2;
            }
            "--cas-origin" => {
                cas_origin = Some(take(i)?.clone());
                i += 2;
            }
            "--cache-dir" => {
                cache_dir = Some(PathBuf::from(take(i)?));
                i += 2;
            }
            "--snapshot-dir" => {
                snapshot_dir = Some(PathBuf::from(take(i)?));
                i += 2;
            }
            "--trust" => {
                let v = take(i)?;
                let (kid, hex_str) = v
                    .split_once('=')
                    .ok_or_else(|| format!("--trust expects KID=HEX, got `{v}`"))?;
                let bytes =
                    hex::decode(hex_str).map_err(|e| format!("--trust hex decode: {e}"))?;
                if bytes.len() != 32 {
                    return Err(format!(
                        "--trust key must be 32 bytes (64 hex chars); got {}",
                        bytes.len()
                    ));
                }
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&bytes);
                trust.push((kid.to_string(), arr));
                i += 2;
            }
            "--allow-unsigned" => {
                allow_unsigned = true;
                i += 1;
            }
            "--signature-url" => {
                signature_url = Some(take(i)?.clone());
                i += 2;
            }
            "--summary-json" => {
                summary_json = true;
                i += 1;
            }
            other => return Err(format!("unknown flag `{other}`")),
        }
    }

    let config = BootConfig {
        manifest_url: manifest_url.ok_or("--manifest-url is required")?,
        cas_origin: cas_origin.ok_or("--cas-origin is required")?,
        cache_dir,
        snapshot_dir,
        trust,
        allow_unsigned,
        signature_url,
    };
    Ok(Cli { config, summary_json })
}

fn run(cli: &Cli) -> Result<(), String> {
    let fetcher = HttpManifestFetcher::new();
    let summary = run_boot(&cli.config, &fetcher)?;
    render(&summary, cli.summary_json);
    Ok(())
}

fn render(summary: &BootSummary, as_json: bool) {
    if as_json {
        let json = serde_json::json!({
            "manifest_name": summary.manifest_name,
            "verified_kid": summary.verified_kid,
            "snapshot": summary.snapshot,
            "digest_count": summary.digest_count,
            "total_bytes": summary.total_bytes,
        });
        println!("{json}");
    } else {
        println!(
            "manifest:     {}",
            summary.manifest_name.as_deref().unwrap_or("(unnamed)")
        );
        println!(
            "verified-by:  {}",
            summary.verified_kid.as_deref().unwrap_or("(unsigned)")
        );
        println!("snapshot:     {}", summary.snapshot);
        println!("digests:      {}", summary.digest_count);
        println!("bytes:        {}", summary.total_bytes);
    }
}
