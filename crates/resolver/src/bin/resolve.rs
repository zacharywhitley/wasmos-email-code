//! `wasmos-resolve` — the build-time entry point for the Layer 3
//! resolver (ADR 0001 Decided #1 "Both — build-time preferred").
//!
//! Reads a CapabilitySet JSON file plus one or more provider-manifest
//! JSON files, applies an optional `--preferred interface=provider`
//! override table, and writes the resolved `interface → provider`
//! binding graph as JSON to stdout (or a `--output` file). Exit codes
//! are deliberately narrow so build systems can branch on them:
//!
//! - `0` — resolution succeeded; JSON on stdout / at `--output`.
//! - `1` — I/O or parse failure (invalid JSON, missing file, bad
//!   `--preferred` syntax, unknown flag).
//! - `2` — resolution succeeded at parsing but failed on the
//!   algorithm: some interface had no viable provider (or a
//!   `--strict` interface had no hardware survivor). The failing
//!   interface and the providers tried are printed on stderr per
//!   ADR hard rule #8.
//!
//! There is deliberately no engine dependency, no wasmtime, no
//! runtime probe — the same static bytes that will feed the boot-time
//! entry point feed this binary too.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use wasmos_resolver::{
    resolve, CapabilitySet, ProviderManifest, ResolveConfig, ResolveError, Resolved,
};

/// Parsed command-line arguments. All fields owned so we can drop the
/// raw argv immediately.
#[derive(Debug, Default)]
struct Cli {
    caps: Option<PathBuf>,
    provider_json: Vec<PathBuf>,
    preferred: HashMap<String, String>,
    strict: HashSet<String>,
    output: Option<PathBuf>,
    pretty: bool,
}

/// Minimal hand-rolled argv parser. Deliberately no clap dep — the
/// resolver crate is meant to stay lean (serde + serde_json + anyhow,
/// per crate `Cargo.toml`).
fn parse_args() -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut args = std::env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--caps" => {
                let v = args
                    .next()
                    .ok_or_else(|| "--caps requires a path argument".to_string())?;
                cli.caps = Some(PathBuf::from(v));
            }
            "--provider-json" => {
                let v = args
                    .next()
                    .ok_or_else(|| "--provider-json requires a path argument".to_string())?;
                cli.provider_json.push(PathBuf::from(v));
            }
            "--preferred" => {
                let v = args.next().ok_or_else(|| {
                    "--preferred requires an interface=provider argument".to_string()
                })?;
                let (iface, provider) = v.split_once('=').ok_or_else(|| {
                    format!("--preferred value `{}` must be interface=provider", v)
                })?;
                if iface.is_empty() || provider.is_empty() {
                    return Err(format!("--preferred value `{}` has an empty side", v));
                }
                cli.preferred
                    .insert(iface.to_string(), provider.to_string());
            }
            "--strict" => {
                let v = args
                    .next()
                    .ok_or_else(|| "--strict requires an <interface> argument".to_string())?;
                if v.is_empty() {
                    return Err("--strict value cannot be empty".to_string());
                }
                cli.strict.insert(v);
            }
            "--output" => {
                let v = args
                    .next()
                    .ok_or_else(|| "--output requires a path argument".to_string())?;
                cli.output = Some(PathBuf::from(v));
            }
            "--pretty" => cli.pretty = true,
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            other => {
                return Err(format!("unrecognised argument `{}`", other));
            }
        }
    }

    if cli.caps.is_none() {
        return Err("missing required --caps <path>".to_string());
    }
    if cli.provider_json.is_empty() {
        return Err("missing required --provider-json <path> (repeatable)".to_string());
    }
    Ok(cli)
}

fn print_help() {
    let msg = "\
wasmos-resolve — ADR 0001 Layer 3 build-time resolver

USAGE:
    wasmos-resolve --caps <path> --provider-json <path> [--provider-json <path> ...]
                   [--preferred <interface>=<provider>] [--output <path>] [--pretty]

FLAGS:
    --caps <path>                    Path to a CapabilitySet JSON file.
    --provider-json <path>           Path to a provider-manifest JSON file.
                                     Repeat once per candidate provider.
    --preferred <iface>=<provider>   Optional deployment override; wins ties
                                     if the named provider is in the surviving
                                     set. Repeatable.
    --strict <interface>             Refuse to bind a software-level provider
                                     for this interface. Only candidates with
                                     `security-level: hardware` survive the
                                     filter; unclassified providers are
                                     treated as non-hardware. Fails with
                                     exit 2 (NoHardwareProvider) if nothing
                                     survives. Repeatable. See ADR 0001
                                     Decided #7.
    --output <path>                  Write JSON output to this file instead
                                     of stdout.
    --pretty                         Pretty-print the emitted JSON.
    -h, --help                       Show this help.

EXIT CODES:
    0  resolved
    1  I/O or parse error
    2  no candidate provider for some interface, or --strict rejected
       the only available software fallback
";
    let _ = io::stdout().write_all(msg.as_bytes());
}

fn read_file(path: &PathBuf) -> Result<String, String> {
    if path.as_os_str() == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| format!("reading stdin: {}", e))?;
        Ok(buf)
    } else {
        fs::read_to_string(path).map_err(|e| format!("reading {}: {}", path.display(), e))
    }
}

/// Emit the resolved graph JSON to `--output` or stdout. `pretty`
/// controls indentation — build systems tend to want compact, humans
/// want pretty.
fn emit(resolved: &Resolved, cli: &Cli) -> Result<(), String> {
    let json = if cli.pretty {
        serde_json::to_string_pretty(resolved)
    } else {
        serde_json::to_string(resolved)
    }
    .map_err(|e| format!("serialising output: {}", e))?;

    // Always trailing-newline the output; build systems and text
    // editors both prefer it.
    let mut bytes = json.into_bytes();
    bytes.push(b'\n');

    match &cli.output {
        Some(path) => {
            fs::write(path, &bytes).map_err(|e| format!("writing {}: {}", path.display(), e))
        }
        None => {
            let mut out = io::stdout().lock();
            out.write_all(&bytes)
                .map_err(|e| format!("writing stdout: {}", e))
        }
    }
}

fn run() -> Result<u8, (u8, String)> {
    let cli = parse_args().map_err(|e| (1, e))?;

    let caps_path = cli.caps.as_ref().expect("checked in parse_args");
    let caps_text = read_file(caps_path).map_err(|e| (1, e))?;
    let caps: CapabilitySet = serde_json::from_str(&caps_text)
        .map_err(|e| (1, format!("parsing {}: {}", caps_path.display(), e)))?;

    let mut providers: Vec<ProviderManifest> = Vec::with_capacity(cli.provider_json.len());
    for path in &cli.provider_json {
        let text = read_file(path).map_err(|e| (1, e))?;
        let manifest: ProviderManifest = serde_json::from_str(&text)
            .map_err(|e| (1, format!("parsing {}: {}", path.display(), e)))?;
        providers.push(manifest);
    }

    let config = ResolveConfig {
        preferred: cli.preferred.clone(),
        strict: cli.strict.clone(),
    };

    match resolve(&caps, &providers, &config) {
        Ok(resolved) => {
            let count = resolved.bindings.len();
            emit(&resolved, &cli).map_err(|e| (1, e))?;
            let _ = writeln!(io::stderr(), "resolved {} interfaces", count);
            Ok(0)
        }
        Err(ResolveError::NoCandidate { interface, tried }) => {
            let tried_msg = if tried.is_empty() {
                "(none)".to_string()
            } else {
                tried.join(", ")
            };
            let _ = writeln!(
                io::stderr(),
                "resolve failed: no candidate for `{}` — tried [{}]",
                interface,
                tried_msg
            );
            Err((2, String::new()))
        }
        Err(ResolveError::NoHardwareProvider {
            interface,
            software_candidates,
        }) => {
            let sw = if software_candidates.is_empty() {
                "(none)".to_string()
            } else {
                software_candidates.join(", ")
            };
            let _ = writeln!(
                io::stderr(),
                "resolve failed: no hardware provider for `{}` — --strict filtered out software candidates [{}]; drop --strict {} to accept the software fallback",
                interface,
                sw,
                interface,
            );
            Err((2, String::new()))
        }
        Err(other) => {
            let _ = writeln!(io::stderr(), "resolve failed: {}", other);
            Err((2, String::new()))
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err((code, msg)) => {
            if !msg.is_empty() {
                let _ = writeln!(io::stderr(), "wasmos-resolve: {}", msg);
            }
            ExitCode::from(code)
        }
    }
}
