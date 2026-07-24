//! `wasmcm` — command-line tools.
//!
//! Subcommands:
//!   - `wasmcm inspect <component.wasm>`                        — parse and print a summary
//!   - `wasmcm inspect --wit <component.wasm>`                  — render declared world as WIT text
//!   - `wasmcm inspect --wit --format=json <component.wasm>`    — same information as a JSON manifest
//!   - `wasmcm inspect --wit --format=json --world-name=<n> ...` — override the JSON `world` field
//!     (used by the `wasmcm-tools-guest` parity test so guest + CLI outputs agree byte-for-byte)
//!   - `wasmcm validate <component.wasm>`                       — validate (silent on success)
//!   - `wasmcm validate --against <world.wit> <component.wasm>` — validate + check the component satisfies the declared world
//!   - `wasmcm imports <component.wasm>`                        — list qualified import names
//!   - `wasmcm exports <component.wasm>`                        — list qualified export names
//!   - `wasmcm wit-to-json --input=stdin`                       — parse WIT source from stdin and emit the JSON manifest schema
//!   - `wasmcm wit-to-json --input=<path> [--world <name>]`     — same, reading from a file path (honors a co-located `deps/` tree)
//!
//! Text output format is per `docs/milestones/m1-artifacts/design-cli-fixtures.md`;
//! the JSON manifest schema is documented on `wit::print_wit_json` — its
//! primary consumer is the Java adapter's `WitIntrospector`, which shells
//! out to this binary rather than link `wit-parser` itself. `wit-to-json`
//! is the sibling entry point for expected-world specs written as raw WIT
//! text; both routes produce the same schema.

mod subtype;
mod validate_against;
mod wit;
mod wit_to_json;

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
    /// `wasmcm validate --against <world.wit>` — the WIT world was
    /// parsed cleanly but the component did not satisfy it. Renders as
    /// exit code 2 to mirror the plain `validate` failure path.
    #[error(transparent)]
    Against(#[from] validate_against::AgainstError),
    /// `wasmcm wit-to-json` — reading, parsing, or world-selecting the
    /// input WIT failed. IO variants surface as exit 70, everything
    /// else as exit 2 (mirrors validate).
    #[error(transparent)]
    WitToJson(#[from] wit_to_json::WitToJsonError),
}

impl From<wit::WitError> for WasmcmError {
    fn from(e: wit::WitError) -> Self {
        match e {
            wit::WitError::Parse(p) => WasmcmError::Parse(p),
            wit::WitError::Io(io) => WasmcmError::Io(io),
        }
    }
}

/// Exit codes match `docs/milestones/m1-artifacts/design-cli-fixtures.md` §4.
///
/// The `--against` variants collapse into the plain-`validate` /
/// `parse` / `io` codes — an `AgainstError::Io` is still an IO
/// failure (70), an `AgainstError::Parse` is still a component parse
/// failure (1), and everything else — wit parse, world selection,
/// mismatch — surfaces as the validate failure code (2). The message
/// body carries the finer categorization.
fn exit_code(err: &WasmcmError) -> ExitCode {
    match err {
        // Specific sub-variants of `Against` come before the catch-all
        // so `Against::Io` doesn't get funneled into the exit-2 path.
        WasmcmError::Against(validate_against::AgainstError::Parse(_)) | WasmcmError::Parse(_) => {
            ExitCode::from(1)
        }
        WasmcmError::Against(validate_against::AgainstError::Io(_))
        | WasmcmError::WitToJson(wit_to_json::WitToJsonError::Io(_))
        | WasmcmError::Io(_) => ExitCode::from(70),
        WasmcmError::Validate(_) | WasmcmError::Against(_) | WasmcmError::WitToJson(_) => {
            ExitCode::from(2)
        }
        WasmcmError::Usage(_) => ExitCode::from(64),
    }
}

fn main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let result = dispatch(&raw);
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            exit_code(&e)
        }
    }
}

/// Dispatch a raw arg list. Split out from [`main`] so the flag
/// grammar (currently `inspect [--wit] <path>`) has a testable seam.
fn dispatch(args: &[String]) -> Result<(), WasmcmError> {
    let Some((subcmd, rest)) = args.split_first() else {
        return Err(WasmcmError::Usage(
            "expected one of: inspect | validate | imports | exports | wit-to-json".into(),
        ));
    };
    match subcmd.as_str() {
        "inspect" => {
            let (flags, positional) = split_flags(rest);
            let path = require_path("inspect", &positional)?;
            if flags.contains(&"--wit") {
                let format = format_flag(&flags)?;
                let world_override = world_name_flag(&flags)?;
                match format {
                    OutputFormat::Text => wit::print_wit(&path).map_err(Into::into),
                    OutputFormat::Json => {
                        wit::print_wit_json(&path, world_override.as_deref()).map_err(Into::into)
                    }
                }
            } else {
                inspect(&path)
            }
        }
        "validate" => {
            let (against, positional) = parse_validate_args(rest)?;
            let path = require_path("validate", &positional)?;
            match against {
                Some(wit_path) => {
                    validate_against::validate_against(&path, &wit_path).map_err(Into::into)
                }
                None => validate(&path),
            }
        }
        "imports" => {
            let (_, positional) = split_flags(rest);
            let path = require_path("imports", &positional)?;
            list_names(&path, NameKind::Imports)
        }
        "exports" => {
            let (_, positional) = split_flags(rest);
            let path = require_path("exports", &positional)?;
            list_names(&path, NameKind::Exports)
        }
        "wit-to-json" => {
            let (input, world) = parse_wit_to_json_args(rest)?;
            wit_to_json::run(input, world.as_deref()).map_err(Into::into)
        }
        "run" => Err(WasmcmError::Usage(
            "`run` is not implemented until Milestone 8".into(),
        )),
        other => Err(WasmcmError::Usage(format!("unknown subcommand: {other}"))),
    }
}

fn split_flags(args: &[String]) -> (Vec<&str>, Vec<&str>) {
    let mut flags = Vec::new();
    let mut positional = Vec::new();
    for a in args {
        if a.starts_with("--") {
            flags.push(a.as_str());
        } else {
            positional.push(a.as_str());
        }
    }
    (flags, positional)
}

/// Purpose-built parser for `validate` — the only subcommand that
/// accepts a flag with a value (`--against <path>` or
/// `--against=<path>`). Returns `(against, positional)` where
/// `positional` is the remaining `<component.wasm>` slot.
///
/// Kept separate from [`split_flags`] so the other subcommands' flag
/// grammar (all value-less flags) doesn't need to grow a state
/// machine.
fn parse_validate_args(rest: &[String]) -> Result<(Option<PathBuf>, Vec<&str>), WasmcmError> {
    let mut against: Option<PathBuf> = None;
    let mut positional: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        if a == "--against" {
            let next = rest
                .get(i + 1)
                .ok_or_else(|| WasmcmError::Usage("--against requires a path argument".into()))?;
            against = Some(PathBuf::from(next.as_str()));
            i += 2;
        } else if let Some(v) = a.strip_prefix("--against=") {
            against = Some(PathBuf::from(v));
            i += 1;
        } else if a.starts_with("--") {
            return Err(WasmcmError::Usage(format!("unknown `validate` flag: {a}")));
        } else {
            positional.push(a);
            i += 1;
        }
    }
    Ok((against, positional))
}

/// Parse the arg list for `wit-to-json`. Grammar:
///
/// * `--input=stdin` — mandatory unless `--input=<path>` is given.
/// * `--input=<path>` — WIT source file (with optional `deps/` tree
///   under its parent).
/// * `--world <name>` / `--world=<name>` — pick a world by name when
///   the package contains more than one.
///
/// No positional args are accepted; unknown flags surface as a usage
/// error so a typo doesn't silently degrade to a default.
fn parse_wit_to_json_args(
    rest: &[String],
) -> Result<(wit_to_json::Input, Option<String>), WasmcmError> {
    let mut input: Option<wit_to_json::Input> = None;
    let mut world: Option<String> = None;
    let mut i = 0;
    while i < rest.len() {
        let a = rest[i].as_str();
        if let Some(v) = a.strip_prefix("--input=") {
            input = Some(parse_input_flag(v)?);
            i += 1;
        } else if a == "--world" {
            let next = rest
                .get(i + 1)
                .ok_or_else(|| WasmcmError::Usage("--world requires a name".into()))?;
            world = Some(next.clone());
            i += 2;
        } else if let Some(v) = a.strip_prefix("--world=") {
            world = Some(v.to_owned());
            i += 1;
        } else {
            return Err(WasmcmError::Usage(format!(
                "unknown `wit-to-json` argument: {a}"
            )));
        }
    }
    let input = input.ok_or_else(|| {
        WasmcmError::Usage("`wit-to-json` requires --input=stdin or --input=<path>".into())
    })?;
    Ok((input, world))
}

fn parse_input_flag(value: &str) -> Result<wit_to_json::Input, WasmcmError> {
    if value == "stdin" || value == "-" {
        Ok(wit_to_json::Input::Stdin)
    } else if value.is_empty() {
        Err(WasmcmError::Usage(
            "--input requires a value (stdin or a path)".into(),
        ))
    } else {
        Ok(wit_to_json::Input::Path(PathBuf::from(value)))
    }
}

/// Chosen output shape for `inspect --wit`. `Text` is the historical
/// human-readable WIT source; `Json` is the machine-readable schema
/// documented on `wit::print_wit_json`.
#[derive(Copy, Clone)]
enum OutputFormat {
    Text,
    Json,
}

/// Parse `--world-name=<n>` from a flag list. Only meaningful in
/// combination with `--wit --format=json`; the value overrides the
/// world name emitted in the JSON manifest's `"world"` field, which
/// otherwise derives from the input file's basename.
///
/// The primary consumer is the `wasmcm-tools-guest` parity test: the
/// guest, having no filesystem context, always emits
/// `wasmcm_tools_core::DEFAULT_WORLD_NAME` ("root"); the test invokes
/// this CLI with `--world-name=root` so the two outputs stay
/// byte-identical.
fn world_name_flag(flags: &[&str]) -> Result<Option<String>, WasmcmError> {
    let mut chosen: Option<String> = None;
    for f in flags {
        if let Some(value) = f.strip_prefix("--world-name=") {
            if value.is_empty() {
                return Err(WasmcmError::Usage(
                    "--world-name requires a non-empty value".into(),
                ));
            }
            chosen = Some(value.to_owned());
        }
    }
    Ok(chosen)
}

/// Parse `--format=<text|json>` from a flag list. Accepts the flag
/// with a leading `--wit` and defaults to text when unspecified —
/// preserves existing `wasmcm inspect --wit foo.wasm` behavior.
fn format_flag(flags: &[&str]) -> Result<OutputFormat, WasmcmError> {
    let mut chosen: Option<OutputFormat> = None;
    for f in flags {
        if let Some(value) = f.strip_prefix("--format=") {
            let variant = match value {
                "text" => OutputFormat::Text,
                "json" => OutputFormat::Json,
                other => {
                    return Err(WasmcmError::Usage(format!(
                        "unknown --format value: {other} (expected text|json)"
                    )));
                }
            };
            chosen = Some(variant);
        }
    }
    Ok(chosen.unwrap_or(OutputFormat::Text))
}

fn require_path(subcmd: &str, positional: &[&str]) -> Result<PathBuf, WasmcmError> {
    match positional {
        [p] => Ok(PathBuf::from(*p)),
        [] => Err(WasmcmError::Usage(format!(
            "`{subcmd}` requires a path argument"
        ))),
        _ => Err(WasmcmError::Usage(format!(
            "`{subcmd}` takes exactly one path argument"
        ))),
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
        NameKind::Imports => component
            .imports
            .iter()
            .map(|i| i.name.name.as_ref())
            .collect(),
        NameKind::Exports => component
            .exports
            .iter()
            .map(|e| e.name.name.as_ref())
            .collect(),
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
