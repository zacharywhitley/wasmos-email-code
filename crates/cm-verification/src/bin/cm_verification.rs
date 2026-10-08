//! `cm-verification` binary entry.
//!
//! The actual CLI definition and dispatch live in
//! `cm_verification::cli` so they are reachable from unit tests.

use clap::Parser;

fn main() {
    let cli = cm_verification::cli::Cli::parse();
    let code = cm_verification::cli::run(cli);
    std::process::exit(code);
}
