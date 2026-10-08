//! `wasmos-componentc` — Component-Model compiler CLI.
//!
//! Subcommands:
//! - `dump-csir`  — decode a component to CSIR and print it
//! - `emit-wasm`  — decode, lower to CEIR, re-emit as bytes
//!                  (byte-identical pass-through on unedited input)
//! - `compose`    — execute a wac-lite plan and dump composed CSIR
//! - `optimize`   — run the pipeline and emit optimized wasm bytes
//! - `validate`   — frontend-decode + CSIR verify + wasmparser validate
//! - `inspect`    — dump structured views (csir / json)
//! - `passes`     — list the registered passes for a given `-O` level
//! - `inspect-optimize` — run the pipeline on an input and print the
//!                        applied/rejected/info remarks so a developer
//!                        can see which WIT boundaries got fused and
//!                        which guards stopped the composer

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};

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
    /// Run the optimization pipeline over a component binary and emit
    /// the resulting wasm bytes. Pass-through safety net: with no
    /// edits applied, the output is byte-identical to the input.
    Optimize {
        /// Component binary path, or `-` for stdin.
        input: PathBuf,
        /// Optimization level (default: O2). Accepts O0/O1/O2/O3/Oz.
        #[arg(long, default_value = "O2")]
        opt_level: String,
        /// Run the CSIR verifier after every pass.
        #[arg(long)]
        verify_each: bool,
        /// Print per-pass remarks on stderr (--explain).
        #[arg(long)]
        explain: bool,
        /// Emit CSIR text instead of wasm bytes.
        #[arg(long)]
        emit_csir: bool,
        /// Write to this path instead of stdout.
        #[arg(short = 'o', long)]
        out: Option<PathBuf>,
    },
    /// Decode, verify (CSIR) and validate (wasmparser) a component.
    /// Prints `ok: <source>` on stdout when green; otherwise prints
    /// errors to stderr and exits non-zero.
    Validate {
        /// Component binary path, or `-` for stdin.
        input: PathBuf,
    },
    /// Dump a structured view of a component. `csir` matches
    /// `dump-csir`; `json` emits a deterministic JSON representation.
    Inspect {
        /// Component binary path, or `-` for stdin.
        input: PathBuf,
        /// Output format.
        #[arg(long, default_value = "csir")]
        format: InspectFormat,
        /// Include per-entity origin provenance in `csir` output.
        #[arg(long)]
        origins: bool,
        /// Write to this path instead of stdout.
        #[arg(short = 'o', long)]
        out: Option<PathBuf>,
    },
    /// List the registered passes for a given `-O` level in run order.
    Passes {
        /// Optimization level (default: O2). Accepts O0/O1/O2/O3/Oz.
        #[arg(long, default_value = "O2")]
        opt_level: String,
    },
    /// Run the pipeline on a component and print the applied /
    /// rejected / info remarks. Point this at a composed component
    /// to see which WIT boundaries got fused and which specifically
    /// did not (the "my hot path still pays its cost" signal).
    InspectOptimize {
        /// Component binary path, or `-` for stdin.
        input: PathBuf,
        /// Optimization level (default: O2). Accepts O0/O1/O2/O3/Oz.
        #[arg(long, default_value = "O2")]
        opt_level: String,
        /// Emit JSON instead of the human-readable text form.
        #[arg(long)]
        json: bool,
        /// Write to this path instead of stdout.
        #[arg(short = 'o', long)]
        out: Option<PathBuf>,
    },
}

#[derive(ValueEnum, Debug, Clone, Copy)]
enum InspectFormat {
    Csir,
    Json,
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
            emit_csir,
            out,
        } => optimize(input, opt_level, verify_each, explain, emit_csir, out),
        Cmd::Validate { input } => validate(input),
        Cmd::Inspect {
            input,
            format,
            origins,
            out,
        } => inspect(input, format, origins, out),
        Cmd::Passes { opt_level } => passes(opt_level),
        Cmd::InspectOptimize {
            input,
            opt_level,
            json,
            out,
        } => inspect_optimize(input, opt_level, json, out),
    }
}

fn parse_opt_level(s: &str) -> Result<component_opt::OptLevel> {
    use component_opt::OptLevel;
    Ok(match s {
        "O0" | "o0" | "0" => OptLevel::O0,
        "O1" | "o1" | "1" => OptLevel::O1,
        "O2" | "o2" | "2" => OptLevel::O2,
        "O3" | "o3" | "3" => OptLevel::O3,
        "Oz" | "oz" | "z" => OptLevel::Oz,
        other => anyhow::bail!("unknown optimization level: {}", other),
    })
}

fn optimize(
    input: PathBuf,
    opt_level: String,
    verify_each: bool,
    explain: bool,
    emit_csir: bool,
    out: Option<PathBuf>,
) -> Result<()> {
    use component_opt::{Pipeline, PipelineOptions};
    let level = parse_opt_level(&opt_level)?;
    let (bytes, source_name) = read_input(&input)?;
    let mut program = component_frontend::decode_component(&bytes, &source_name)
        .with_context(|| format!("decoding {}", source_name))?;
    let pipeline = Pipeline::for_level(level).with_options(PipelineOptions {
        level,
        verify_each,
        max_iterations: 8,
    });
    let report = pipeline.run(&mut program).context("pipeline")?;
    if emit_csir {
        let text = component_ir::Printer::new(&program).render();
        write_out(out.as_deref(), text.as_bytes())?;
    } else {
        let ceir = component_middle::lower_program(&program).context("lowering CSIR to CEIR")?;
        let emitted =
            component_backend::emit_from_ceir(&program, &ceir).context("emitting wasm")?;
        write_out(out.as_deref(), &emitted)?;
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

fn validate(input: PathBuf) -> Result<()> {
    let (bytes, source_name) = read_input(&input)?;
    let program = component_frontend::decode_component(&bytes, &source_name)
        .with_context(|| format!("decoding {}", source_name))?;
    if let Err(errors) = component_ir::verify(&program) {
        for e in &errors {
            eprintln!("verify: {}", e);
        }
        anyhow::bail!("CSIR verifier reported {} error(s)", errors.len());
    }
    let mut validator = wasmparser::Validator::new_with_features(wasmparser::WasmFeatures::all());
    validator
        .validate_all(&bytes)
        .with_context(|| format!("wasmparser validate {}", source_name))?;
    println!("ok: {}", source_name);
    Ok(())
}

fn inspect(
    input: PathBuf,
    format: InspectFormat,
    origins: bool,
    out: Option<PathBuf>,
) -> Result<()> {
    let (bytes, source_name) = read_input(&input)?;
    let program = component_frontend::decode_component(&bytes, &source_name)
        .with_context(|| format!("decoding {}", source_name))?;
    if let Err(errors) = component_ir::verify(&program) {
        for e in &errors {
            eprintln!("verify: {}", e);
        }
        anyhow::bail!("CSIR verifier reported {} error(s)", errors.len());
    }
    let text = match format {
        InspectFormat::Csir => component_ir::Printer::new(&program)
            .with_options(component_ir::PrintOptions { origins })
            .render(),
        InspectFormat::Json => component_ir::to_json(&program),
    };
    write_out(out.as_deref(), text.as_bytes())
}

fn inspect_optimize(
    input: PathBuf,
    opt_level: String,
    json: bool,
    out: Option<PathBuf>,
) -> Result<()> {
    use component_opt::explain::RemarkCategory;
    use component_opt::{Pipeline, PipelineOptions};
    let level = parse_opt_level(&opt_level)?;
    let (bytes, source_name) = read_input(&input)?;
    let input_len = bytes.len();
    let mut program = component_frontend::decode_component(&bytes, &source_name)
        .with_context(|| format!("decoding {}", source_name))?;
    let pipeline = Pipeline::for_level(level).with_options(PipelineOptions {
        level,
        verify_each: false,
        max_iterations: 8,
    });
    let run_report = pipeline.run(&mut program).context("pipeline")?;

    // Attempt emission so the report captures real size_after; on
    // failure we still have the remarks + input size.
    let size_after = match component_middle::lower_program(&program) {
        Ok(ceir) => match component_backend::emit_from_ceir(&program, &ceir) {
            Ok(bytes) => bytes.len() as u64,
            Err(_) => input_len as u64,
        },
        Err(_) => input_len as u64,
    };

    let mut applied = Vec::new();
    let mut rejected = Vec::new();
    let mut info = Vec::new();
    for r in run_report.remarks.iter() {
        let entry = wasmos_compose::optimize::RemarkEntry {
            pass: r.pass.to_string(),
            subject: r.subject.clone(),
            detail: r.detail.clone(),
        };
        match r.category {
            RemarkCategory::Applied => applied.push(entry),
            RemarkCategory::Rejected => rejected.push(entry),
            RemarkCategory::Info => info.push(entry),
        }
    }
    let report = wasmos_compose::optimize::OptimizeReport {
        level: level.as_str().to_string(),
        iterations: run_report.iterations as u32,
        applied_pass_count: run_report.applied_pass_count as u32,
        size_before: input_len as u64,
        size_after,
        applied,
        rejected,
        info,
    };
    let text = if json {
        report.to_json_pretty()
    } else {
        report.render()
    };
    write_out(out.as_deref(), text.as_bytes())
}

fn passes(opt_level: String) -> Result<()> {
    use component_opt::Pipeline;
    let level = parse_opt_level(&opt_level)?;
    let pipeline = Pipeline::for_level(level);
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "pipeline {}:", level.as_str())?;
    for (name, doc) in pipeline.pass_descriptions() {
        if doc.is_empty() {
            writeln!(stdout, "  {}", name)?;
        } else {
            writeln!(stdout, "  {:32}  {}", name, doc)?;
        }
    }
    Ok(())
}

fn write_out(out: Option<&std::path::Path>, bytes: &[u8]) -> Result<()> {
    match out {
        Some(path) => std::fs::write(path, bytes)
            .with_context(|| format!("writing {}", path.display())),
        None => {
            let mut stdout = std::io::stdout().lock();
            stdout.write_all(bytes).map_err(Into::into)
        }
    }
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
