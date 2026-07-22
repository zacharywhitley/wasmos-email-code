//! `wasmcm` — command-line tools.
//!
//! Subcommands:
//!   - `wasmcm inspect <component.wasm>`  — parse and print a summary
//!   - `wasmcm validate <component.wasm>` — validate (silent on success)
//!   - `wasmcm imports <component.wasm>`  — list qualified import names
//!   - `wasmcm exports <component.wasm>`  — list qualified export names
//!
//! Text output format is per `docs/milestones/m1-artifacts/design-cli-fixtures.md`.

use std::path::PathBuf;
use std::process::ExitCode;

use wasmcm_validator::BailSink;

/// CLI-side unification of parse, validate, IO, and multi-error results.
#[derive(thiserror::Error, Debug)]
enum WasmcmError {
    #[error(transparent)]
    Parse(#[from] wasmcm_parser::ParseError),
    #[error(transparent)]
    Validate(#[from] wasmcm_validator::ValidationError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("usage: {0}")]
    Usage(String),
}

/// Exit codes match `docs/milestones/m1-artifacts/design-cli-fixtures.md` §4.
fn exit_code(err: &WasmcmError) -> ExitCode {
    match err {
        WasmcmError::Parse(_) => ExitCode::from(1),
        WasmcmError::Validate(_) => ExitCode::from(2),
        WasmcmError::Usage(_) => ExitCode::from(64),
        WasmcmError::Io(_) => ExitCode::from(70),
    }
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let subcmd = args.next();
    let path = args.next().map(PathBuf::from);
    let result = match (subcmd.as_deref(), path) {
        (Some("inspect"), Some(p)) => inspect(&p),
        (Some("validate"), Some(p)) => validate(&p),
        (Some("imports"), Some(p)) => list_names(&p, NameKind::Imports),
        (Some("exports"), Some(p)) => list_names(&p, NameKind::Exports),
        (Some("run"), _) => Err(WasmcmError::Usage(
            "`run` is not implemented until Milestone 8".into(),
        )),
        (Some(cmd), None) => Err(WasmcmError::Usage(format!(
            "`{cmd}` requires a path argument"
        ))),
        (Some(other), _) => Err(WasmcmError::Usage(format!("unknown subcommand: {other}"))),
        (None, _) => Err(WasmcmError::Usage(
            "expected one of: inspect | validate | imports | exports".into(),
        )),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            exit_code(&e)
        }
    }
}

fn inspect(path: &std::path::Path) -> Result<(), WasmcmError> {
    let bytes = std::fs::read(path)?;
    let size = bytes.len();
    let component = wasmcm_parser::parse(&bytes)?;
    print_summary(path, size, &component);
    Ok(())
}

fn validate(path: &std::path::Path) -> Result<(), WasmcmError> {
    let bytes = std::fs::read(path)?;
    let mut sink = BailSink;
    wasmcm_validator::validate(&bytes, &mut sink)?;
    Ok(())
}

#[derive(Copy, Clone)]
enum NameKind {
    Imports,
    Exports,
}

fn list_names(path: &std::path::Path, kind: NameKind) -> Result<(), WasmcmError> {
    let bytes = std::fs::read(path)?;
    let component = wasmcm_parser::parse(&bytes)?;
    let names: Vec<&str> = match kind {
        NameKind::Imports => component.imports.iter().map(|i| i.name.name.as_ref()).collect(),
        NameKind::Exports => component.exports.iter().map(|e| e.name.name.as_ref()).collect(),
    };
    let mut sorted = names;
    sorted.sort_unstable();
    for name in sorted {
        println!("{name}");
    }
    Ok(())
}

fn print_summary(path: &std::path::Path, size: usize, c: &wasmcm_ir::Component) {
    println!("component {}", path.display());

    print_name_group("imports", c.imports.iter().map(|i| i.name.name.as_ref()));
    print_name_group("exports", c.exports.iter().map(|e| e.name.name.as_ref()));

    let nested = c.components.len();
    println!("  core-modules: {}", c.core_modules.len());
    println!("  nested-components: {nested}");
    println!("  canonical-functions: {}", c.canon.len());
    println!("  types: {}", c.types.len());
    println!("  size: {size} bytes");
}

fn print_name_group<'a, I>(label: &str, names: I)
where
    I: IntoIterator<Item = &'a str>,
{
    let mut collected: Vec<&str> = names.into_iter().collect();
    collected.sort_unstable();
    let n = collected.len();
    if n == 0 {
        println!("  {label}: 0");
        return;
    }
    println!("  {label} ({n}):");
    for name in collected {
        println!("    {name}");
    }
}
