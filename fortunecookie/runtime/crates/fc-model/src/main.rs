//! `fc-model` — CLI front-end. Wires clap to the library subcommand
//! runners.

use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode as ProcessExitCode;

use clap::{Parser, Subcommand};

use fc_model::{attenuate, eval, explain, generate_sdk, inspect, visualize};

/// `fc-model` command-line arguments.
#[derive(Parser, Debug)]
#[command(name = "fc-model", about = "FC-0031 developer tooling.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// Subcommands.
#[derive(Subcommand, Debug)]
enum Command {
    /// Dump a compiled model's vocabulary (principals, attributes,
    /// relationships, resources, capabilities).
    Inspect {
        /// Path to a compiled-model JSON file.
        #[arg(long, value_name = "PATH")]
        model: PathBuf,
        /// Emit JSON instead of the human render.
        #[arg(long, action = clap::ArgAction::SetTrue)]
        json: bool,
    },
    /// Evaluate an issuance rule against a fixture identity.
    Eval {
        /// Compiled-model JSON.
        #[arg(long, value_name = "PATH")]
        model: PathBuf,
        /// Issuance-rule JSON.
        #[arg(long, value_name = "PATH")]
        rule: PathBuf,
        /// Identity-context JSON.
        #[arg(long, value_name = "PATH")]
        identity: PathBuf,
        /// Wall-clock timestamp (POSIX seconds).
        #[arg(long, value_name = "UNIX_TS", default_value_t = 0)]
        now: i64,
        /// Optional resource string.
        #[arg(long, value_name = "STR")]
        resource: Option<String>,
        /// `id=allow|deny` predicate mock (repeatable).
        #[arg(long = "predicate", value_name = "ID=DECISION")]
        predicate: Vec<String>,
        /// `id=approved|denied|pending|expired|unknown` approval
        /// mock (repeatable).
        #[arg(long = "approval", value_name = "ID=STATE")]
        approval: Vec<String>,
        /// Emit JSON.
        #[arg(long, action = clap::ArgAction::SetTrue)]
        json: bool,
    },
    /// Evaluate an issuance rule and print the full trace tree.
    /// Same inputs as `eval`; the difference is that `explain`
    /// renders every rule branch that was visited and the
    /// decision each reached, so an operator can understand
    /// *why* a rule fired without reading Rust source.
    Explain {
        /// Compiled-model JSON (or raw TOML/JSON source).
        #[arg(long, value_name = "PATH")]
        model: PathBuf,
        /// Issuance-rule JSON.
        #[arg(long, value_name = "PATH")]
        rule: PathBuf,
        /// Identity-context JSON.
        #[arg(long, value_name = "PATH")]
        identity: PathBuf,
        /// Wall-clock timestamp (POSIX seconds).
        #[arg(long, value_name = "UNIX_TS", default_value_t = 0)]
        now: i64,
        /// Optional resource string.
        #[arg(long, value_name = "STR")]
        resource: Option<String>,
        /// `id=allow|deny` predicate mock (repeatable).
        #[arg(long = "predicate", value_name = "ID=DECISION")]
        predicate: Vec<String>,
        /// `id=approved|denied|pending|expired|unknown` approval
        /// mock (repeatable).
        #[arg(long = "approval", value_name = "ID=STATE")]
        approval: Vec<String>,
        /// Emit JSON.
        #[arg(long, action = clap::ArgAction::SetTrue)]
        json: bool,
    },
    /// Emit a language SDK for a compiled model — a Rust module
    /// with capability / principal / relationship / resource
    /// constants baked in from the model's canonical vocabulary.
    GenerateSdk {
        /// Compiled-model JSON (or raw TOML/JSON source).
        #[arg(long, value_name = "PATH")]
        model: PathBuf,
        /// Output language. Only `rust` is supported today.
        #[arg(long, value_name = "LANG", default_value = "rust")]
        language: String,
        /// Override the default module name (namespace-slug).
        #[arg(long, value_name = "IDENT")]
        module: Option<String>,
    },
    /// Emit a graph of the model's vocabulary in Graphviz DOT or
    /// Mermaid `flowchart` format.
    Visualize {
        /// Compiled-model JSON (or raw TOML/JSON source).
        #[arg(long, value_name = "PATH")]
        model: PathBuf,
        /// Output format: `dot` or `mermaid`.
        #[arg(long, value_name = "FMT", default_value = "dot")]
        format: String,
    },
    /// Check attenuation between two authority sets under a model.
    Attenuate {
        /// Compiled-model JSON.
        #[arg(long, value_name = "PATH")]
        model: PathBuf,
        /// Parent authority-set JSON.
        #[arg(long, value_name = "PATH")]
        parent: PathBuf,
        /// Child authority-set JSON.
        #[arg(long, value_name = "PATH")]
        child: PathBuf,
        /// Emit JSON.
        #[arg(long, action = clap::ArgAction::SetTrue)]
        json: bool,
    },
}

fn main() -> ProcessExitCode {
    let cli = Cli::parse();
    let mut stdout = std::io::stdout().lock();
    let mut stderr = std::io::stderr().lock();
    let code = match cli.command {
        Command::Inspect { model, json } => {
            inspect::run(&model, json, &mut stdout, &mut stderr)
        }
        Command::Eval {
            model,
            rule,
            identity,
            now,
            resource,
            predicate,
            approval,
            json,
        } => eval::run(
            &eval::EvalArgs {
                model,
                rule,
                identity,
                now,
                resource,
                predicate,
                approval,
                json,
            },
            &mut stdout,
            &mut stderr,
        ),
        Command::Explain {
            model,
            rule,
            identity,
            now,
            resource,
            predicate,
            approval,
            json,
        } => explain::run(
            &explain::ExplainArgs {
                model,
                rule,
                identity,
                now,
                resource,
                predicate,
                approval,
                json,
            },
            &mut stdout,
            &mut stderr,
        ),
        Command::GenerateSdk {
            model,
            language,
            module,
        } => {
            let lang = match language.parse::<generate_sdk::Language>() {
                Ok(l) => l,
                Err(e) => {
                    let _ = writeln!(stderr, "fc-model generate-sdk: {e}");
                    return ProcessExitCode::from(fc_model::ExitCode::Config as u8);
                }
            };
            generate_sdk::run(
                &generate_sdk::GenerateSdkArgs {
                    model,
                    language: lang,
                    module,
                },
                &mut stdout,
                &mut stderr,
            )
        }
        Command::Visualize { model, format } => {
            let fmt = match format.parse::<visualize::Format>() {
                Ok(f) => f,
                Err(e) => {
                    let _ = writeln!(stderr, "fc-model visualize: {e}");
                    return ProcessExitCode::from(fc_model::ExitCode::Config as u8);
                }
            };
            visualize::run(
                &visualize::VisualizeArgs { model, format: fmt },
                &mut stdout,
                &mut stderr,
            )
        }
        Command::Attenuate {
            model,
            parent,
            child,
            json,
        } => attenuate::run(
            &attenuate::AttenuateArgs {
                model,
                parent,
                child,
                json,
            },
            &mut stdout,
            &mut stderr,
        ),
    };
    ProcessExitCode::from(i32::from(code) as u8)
}
