//! `wasmos-componentc` — Component-Model compiler CLI (Phase 1).
//!
//! Phase 1 ships exactly one subcommand: `dump-csir`. It reads a
//! WebAssembly Component Model binary, decodes it into Component
//! Semantic IR (CSIR), runs the structural verifier, and prints the
//! deterministic textual form to stdout.
//!
//! Later phases (per the Phase 1 plan) will add `compile`, `optimize`,
//! `verify`, and `explain` subcommands; none exist yet.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "wasmos-componentc", version, about = "Component-Model compiler (Phase 1)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Decode a component binary into CSIR and print it.
    DumpCsir {
        /// Component binary path, or `-` for stdin.
        input: PathBuf,
        /// Include per-entity origin provenance in the output.
        #[arg(long)]
        origins: bool,
        /// Write to this path instead of stdout.
        #[arg(short = 'o', long)]
        out: Option<PathBuf>,
    },
    /// Decode, lower to CEIR, and emit wasm bytes. Phase 2.5 pass-through:
    /// for an unedited input, the output is byte-identical to the input.
    EmitWasm {
        /// Component binary path, or `-` for stdin.
        input: PathBuf,
        /// Write to this path instead of stdout.
        #[arg(short = 'o', long)]
        out: Option<PathBuf>,
    },
    /// Execute a wac-lite composition plan and dump the composed CSIR.
    /// Phase 3.5: `--emit-wasm <path>` additionally emits wasm bytes
    /// (synthetic root is pass-through only when every participant is
    /// byte-identical; otherwise falls back to the synthetic shape).
    Compose {
        /// Path to a `.wac` or wac-lite plan file.
        plan: PathBuf,
        /// Write composed CSIR to this path (default: stdout).
        #[arg(short = 'o', long)]
        out: Option<PathBuf>,
    },
    /// Run the optimization pipeline over a component binary and dump
    /// the resulting CSIR. Phase 4 pipeline levels: O0/O1/O2/O3/Oz.
    Optimize {
        /// Component binary path, or `-` for stdin.
        input: PathBuf,
        /// Optimization level (default: O2).
        #[arg(long, default_value = "O2")]
        opt_level: String,
        /// Run the CSIR verifier after every pass.
        #[arg(long)]
        verify_each: bool,
        /// Print per-pass remarks (--explain).
        #[arg(long)]
        explain: bool,
        /// Write optimized CSIR to this path (default: stdout).
        #[arg(short = 'o', long)]
        out: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {:#}", err);
            ExitCode::from(1)
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::DumpCsir { input, origins, out } => dump_csir(input, origins, out),
        Cmd::EmitWasm { input, out } => emit_wasm(input, out),
        Cmd::Compose { plan, out } => compose_plan(plan, out),
        Cmd::Optimize {
            input,
            opt_level,
            verify_each,
            explain,
            out,
        } => optimize(input, opt_level, verify_each, explain, out),
    }
}

fn optimize(
    input: PathBuf,
    opt_level: String,
    verify_each: bool,
    explain: bool,
    out: Option<PathBuf>,
) -> Result<()> {
    use component_opt::{OptLevel, Pipeline, PipelineOptions};
    let level = match opt_level.as_str() {
        "O0" | "o0" | "0" => OptLevel::O0,
        "O1" | "o1" | "1" => OptLevel::O1,
        "O2" | "o2" | "2" => OptLevel::O2,
        "O3" | "o3" | "3" => OptLevel::O3,
        "Oz" | "oz" | "z" => OptLevel::Oz,
        other => anyhow::bail!("unknown optimization level: {}", other),
    };
    let (bytes, source_name) = read_input(&input)?;
    let mut program = component_frontend::decode_component(&bytes, &source_name)
        .with_context(|| format!("decoding {}", source_name))?;
    let pipeline = Pipeline::for_level(level).with_options(PipelineOptions {
        level,
        verify_each,
        max_iterations: 8,
    });
    let report = pipeline.run(&mut program).context("pipeline")?;
    let text = component_ir::Printer::new(&program).render();
    match out {
        Some(path) => std::fs::write(&path, &text)
            .with_context(|| format!("writing {}", path.display()))?,
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(text.as_bytes())?;
        }
    }
    if explain {
        eprintln!(
            "; pipeline: level={} iterations={} applied-passes={}",
            level.as_str(),
            report.iterations,
            report.applied_pass_count,
        );
        eprint!("{}", report.remarks.render());
    }
    Ok(())
}

fn compose_plan(plan_path: PathBuf, out: Option<PathBuf>) -> Result<()> {
    use component_compose::{parse_wac_lite, ComposeBuilder, WacDirective};
    let source = std::fs::read_to_string(&plan_path)
        .with_context(|| format!("reading {}", plan_path.display()))?;
    let plan = parse_wac_lite(&source)
        .with_context(|| format!("parsing wac-lite plan {}", plan_path.display()))?;
    let plan_dir = plan_path.parent().unwrap_or_else(|| std::path::Path::new(""));
    let mut builder = ComposeBuilder::new();
    let mut handles = std::collections::HashMap::new();
    for d in &plan.directives {
        if let WacDirective::Component { name, path } = d {
            let full = if std::path::Path::new(path).is_absolute() {
                PathBuf::from(path)
            } else {
                plan_dir.join(path)
            };
            let bytes = std::fs::read(&full)
                .with_context(|| format!("reading participant {}", full.display()))?;
            let handle = builder
                .add_component(name, &bytes)
                .with_context(|| format!("adding participant {}", name))?;
            handles.insert(name.clone(), handle);
        }
    }
    for d in &plan.directives {
        if let WacDirective::Connect {
            producer,
            producer_port,
            consumer,
            consumer_port,
        } = d
        {
            let p = *handles
                .get(producer)
                .with_context(|| format!("unknown participant: {}", producer))?;
            let c = *handles
                .get(consumer)
                .with_context(|| format!("unknown participant: {}", consumer))?;
            builder.connect(p, producer_port.as_str(), c, consumer_port.as_str());
        }
    }
    let program = builder.finish().context("composing program")?;
    let text = component_ir::Printer::new(&program).render();
    match out {
        Some(path) => std::fs::write(&path, text)
            .with_context(|| format!("writing {}", path.display()))?,
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(text.as_bytes())?;
        }
    }
    Ok(())
}

fn emit_wasm(input: PathBuf, out: Option<PathBuf>) -> Result<()> {
    let (bytes, source_name) = read_input(&input)?;
    let program = component_frontend::decode_component(&bytes, &source_name)
        .with_context(|| format!("decoding {}", source_name))?;
    if let Err(errors) = component_ir::verify(&program) {
        for e in &errors {
            eprintln!("verify: {}", e);
        }
        anyhow::bail!("CSIR verifier reported {} error(s)", errors.len());
    }
    let ceir = component_middle::lower_program(&program).context("lowering CSIR to CEIR")?;
    let emitted = component_backend::emit_from_ceir(&program, &ceir).context("emitting wasm")?;
    match out {
        Some(path) => std::fs::write(&path, &emitted)
            .with_context(|| format!("writing {}", path.display()))?,
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(&emitted)?;
        }
    }
    Ok(())
}

fn dump_csir(input: PathBuf, origins: bool, out: Option<PathBuf>) -> Result<()> {
    let (bytes, source_name) = read_input(&input)?;
    let program = component_frontend::decode_component(&bytes, &source_name)
        .with_context(|| format!("decoding {}", source_name))?;
    if let Err(errors) = component_ir::verify(&program) {
        for e in &errors {
            eprintln!("verify: {}", e);
        }
        anyhow::bail!("CSIR verifier reported {} error(s)", errors.len());
    }
    let text = component_ir::Printer::new(&program)
        .with_options(component_ir::PrintOptions { origins })
        .render();
    match out {
        Some(path) => {
            std::fs::write(&path, text)
                .with_context(|| format!("writing {}", path.display()))?;
        }
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(text.as_bytes())?;
        }
    }
    Ok(())
}

fn read_input(path: &PathBuf) -> Result<(Vec<u8>, String)> {
    if path.as_os_str() == "-" {
        let mut buf = Vec::new();
        std::io::stdin()
            .read_to_end(&mut buf)
            .context("reading stdin")?;
        Ok((buf, "<stdin>".to_string()))
    } else {
        let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("<unnamed>")
            .to_string();
        Ok((bytes, name))
    }
}
