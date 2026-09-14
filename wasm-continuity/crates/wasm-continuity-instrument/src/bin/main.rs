//! CLI wrapper around [`wasm_continuity_instrument::instrument`].
//!
//! Usage:
//!   wasm-continuity-instrument INPUT.wasm -o OUTPUT.wasm
//!   wasm-continuity-instrument INPUT.wasm --dry-run
//!   wasm-continuity-instrument INPUT.wasm -o OUTPUT.wasm --inject-loop-backedges
//!   wasm-continuity-instrument INPUT.wasm -o OUTPUT.wasm --allow-reinstrument
//!
//! Exit codes:
//!   0 — success
//!   1 — any error (with the error message on stderr)
//!   2 — argument parsing error
//!
//! Deliberately hand-rolled; the workspace has no clap dependency and
//! this CLI's argument surface is small.

#![forbid(unsafe_code)]

use std::env;
use std::fs;
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use wasm_continuity_instrument::{dry_run, instrument, DryRunReport, InstrumentConfig};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(0),
        Err(e) => {
            eprintln!("wasm-continuity-instrument: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    let opts = parse_args(&args)?;

    let bytes =
        fs::read(&opts.input).with_context(|| format!("reading input {}", opts.input.display()))?;

    let mut cfg = InstrumentConfig::default();
    cfg.inject_at_loop_backedge = opts.inject_loop_backedges;
    cfg.allow_reinstrument = opts.allow_reinstrument;

    if opts.dry_run {
        let report = dry_run(&bytes, &cfg)
            .with_context(|| format!("dry-run on {}", opts.input.display()))?;
        print_report(&opts.input, &report);
        return Ok(());
    }

    let output = opts
        .output
        .as_ref()
        .ok_or_else(|| anyhow!("either --dry-run or -o OUTPUT is required"))?;

    let bytes_out = instrument(&bytes, &cfg)
        .with_context(|| format!("instrumenting {}", opts.input.display()))?;
    fs::write(output, &bytes_out)
        .with_context(|| format!("writing output {}", output.display()))?;
    Ok(())
}

struct Options {
    input: std::path::PathBuf,
    output: Option<std::path::PathBuf>,
    dry_run: bool,
    inject_loop_backedges: bool,
    allow_reinstrument: bool,
}

fn parse_args(args: &[String]) -> Result<Options> {
    let mut input: Option<std::path::PathBuf> = None;
    let mut output: Option<std::path::PathBuf> = None;
    let mut dry_run = false;
    let mut inject_loop_backedges = false;
    let mut allow_reinstrument = false;

    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            "--dry-run" => {
                dry_run = true;
            }
            "--inject-loop-backedges" => {
                inject_loop_backedges = true;
            }
            "--allow-reinstrument" => {
                allow_reinstrument = true;
            }
            "-o" | "--output" => {
                let v = it
                    .next()
                    .ok_or_else(|| anyhow!("-o requires a path argument"))?;
                output = Some(std::path::PathBuf::from(v));
            }
            arg if arg.starts_with('-') => {
                return Err(anyhow!("unknown option: {arg}"));
            }
            other => {
                if input.is_some() {
                    return Err(anyhow!("more than one input file supplied: {other}"));
                }
                input = Some(std::path::PathBuf::from(other));
            }
        }
    }

    Ok(Options {
        input: input.ok_or_else(|| anyhow!("no input .wasm file supplied"))?,
        output,
        dry_run,
        inject_loop_backedges,
        allow_reinstrument,
    })
}

fn print_help() {
    println!(
        "wasm-continuity-instrument — inject substrate:yield calls into a Wasm module\n\
         or component\n\n\
         USAGE:\n    \
         wasm-continuity-instrument INPUT.wasm -o OUTPUT.wasm\n    \
         wasm-continuity-instrument INPUT.wasm --dry-run\n\n\
         FLAGS:\n    \
         -o, --output PATH        Write instrumented Wasm here\n        \
         --dry-run                Print a report of what would be injected\n        \
         --inject-loop-backedges  Also inject yields before loop back-edges\n        \
         --allow-reinstrument     Treat already-instrumented input as a silent no-op\n    \
         -h, --help               Show this help"
    );
}

fn print_report(input: &std::path::Path, r: &DryRunReport) {
    println!("input: {}", input.display());
    println!("  is_component:                {}", r.is_component);
    println!("  nested_modules:              {}", r.nested_modules);
    println!("  functions_in_module:         {}", r.functions_in_module);
    println!("  yields_to_inject:            {}", r.yields_to_inject);
    println!(
        "  yields_at_loop_backedges:    {}",
        r.yields_at_loop_backedges
    );
    println!(
        "  already_has_yield_import:    {}",
        r.already_has_yield_import
    );
}
