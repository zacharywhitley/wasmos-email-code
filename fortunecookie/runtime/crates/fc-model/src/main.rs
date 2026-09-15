//! `fc-model` — CLI front-end. Wires clap to the library subcommand
//! runners.

use std::path::PathBuf;
use std::process::ExitCode as ProcessExitCode;

use clap::{Parser, Subcommand};

use fc_model::{attenuate, eval, inspect};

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
