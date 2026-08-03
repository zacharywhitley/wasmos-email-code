//! `wasmos-manifest` — build-time CLI for `wasmos:manifest`
//! codec operations. Phase D5 tooling per ADR-0017.
//!
//! Subcommands:
//!
//! ```text
//! wasmos-manifest expand \
//!     --manifest INPUT.json \
//!     --registry BUNDLES.json \
//!     --bundle NAME [--bundle NAME ...] \
//!     --out OUTPUT.json
//! ```
//!
//! `expand` reads a base manifest, expands the named bundles from
//! the registry into its `components` list (dedup by digest), and
//! writes the result. Exit codes:
//!
//! - `0` on success.
//! - `1` on any expected error (bad args, unknown bundle, malformed
//!   JSON). The message goes to stderr in a form CI can grep.
//! - `2` on unexpected error.
//!
//! Argument parsing is handrolled to keep dependencies minimal —
//! this binary ships alongside the codec crate and shouldn't drag
//! `clap` into every downstream that pulls the codec.

use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use wasmos_manifest_codec::{expand_bundles, parse, to_json_pretty, BundleRegistry};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return usage();
    }

    match args[0].as_str() {
        "expand" => match run_expand(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("wasmos-manifest: {msg}");
                ExitCode::from(1)
            }
        },
        "help" | "-h" | "--help" => {
            print_usage();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("wasmos-manifest: unknown subcommand `{other}`");
            print_usage();
            ExitCode::from(1)
        }
    }
}

fn usage() -> ExitCode {
    print_usage();
    ExitCode::from(1)
}

fn print_usage() {
    eprintln!("wasmos-manifest — WasmOS manifest codec CLI (ADR-0017 D5)\n");
    eprintln!("USAGE:");
    eprintln!("    wasmos-manifest expand --manifest IN --out OUT \\");
    eprintln!("                           --registry REG --bundle NAME [--bundle NAME ...]");
    eprintln!("    wasmos-manifest help");
}

struct ExpandArgs {
    manifest: PathBuf,
    out: PathBuf,
    registry: PathBuf,
    bundles: Vec<String>,
}

fn parse_expand_args(args: &[String]) -> Result<ExpandArgs, String> {
    let mut manifest: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut registry: Option<PathBuf> = None;
    let mut bundles: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let value = || -> Result<&String, String> {
            args.get(i + 1)
                .ok_or_else(|| format!("missing value for `{arg}`"))
        };
        match arg.as_str() {
            "--manifest" => {
                manifest = Some(PathBuf::from(value()?));
                i += 2;
            }
            "--out" => {
                out = Some(PathBuf::from(value()?));
                i += 2;
            }
            "--registry" => {
                registry = Some(PathBuf::from(value()?));
                i += 2;
            }
            "--bundle" => {
                bundles.push(value()?.clone());
                i += 2;
            }
            other => return Err(format!("unknown flag `{other}`")),
        }
    }

    Ok(ExpandArgs {
        manifest: manifest.ok_or("--manifest is required")?,
        out: out.ok_or("--out is required")?,
        registry: registry.ok_or("--registry is required")?,
        bundles,
    })
}

fn run_expand(args: &[String]) -> Result<(), String> {
    let args = parse_expand_args(args)?;

    let manifest_bytes = fs::read(&args.manifest)
        .map_err(|e| format!("reading {}: {e}", args.manifest.display()))?;
    let base = parse(&manifest_bytes).map_err(|e| format!("parsing manifest: {e}"))?;

    let registry_bytes = fs::read(&args.registry)
        .map_err(|e| format!("reading {}: {e}", args.registry.display()))?;
    let registry = BundleRegistry::from_json(&registry_bytes)
        .map_err(|e| format!("parsing registry: {e}"))?;

    let bundle_refs: Vec<&str> = args.bundles.iter().map(String::as_str).collect();
    let expanded =
        expand_bundles(&base, &registry, &bundle_refs).map_err(|e| format!("expanding: {e}"))?;

    let out_bytes = to_json_pretty(&expanded).map_err(|e| format!("serializing: {e}"))?;
    fs::write(&args.out, &out_bytes)
        .map_err(|e| format!("writing {}: {e}", args.out.display()))?;

    Ok(())
}
