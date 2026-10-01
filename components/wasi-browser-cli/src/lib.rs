//! wasi:cli implementor over wasmos:browser/env.
//!
//! Exports environment + exit + 5 terminal-* interfaces at @0.2.12.
//! stdio (stdin/stdout/stderr) lives in wasi-browser-io, not here —
//! those streams need io's resource table.
//!
//! `exit` throws by trapping the component.  The host's wasmcm
//! runtime surfaces the trap as a termination signal.

wit_bindgen::generate!({
    world: "cli",
    path: "wit",
    generate_all,
});

use exports::wasi::cli::{
    environment, exit,
    terminal_input::{self, GuestTerminalInput},
    terminal_output::{self, GuestTerminalOutput},
    terminal_stdin, terminal_stdout, terminal_stderr,
};
use wasmos::browser::env as b_env;

struct Component;

// ── wasi:cli/environment ──────────────────────────────────────────────

impl environment::Guest for Component {
    fn get_environment() -> Vec<(String, String)> {
        b_env::get_env()
    }

    fn get_arguments() -> Vec<String> {
        b_env::get_args()
    }

    fn initial_cwd() -> Option<String> {
        // No preopen-cwd model in the browser.  None is correct and
        // matches what wasi:cli expects when the host doesn't
        // provide one.
        None
    }
}

// ── wasi:cli/exit ─────────────────────────────────────────────────────

impl exit::Guest for Component {
    fn exit(status: Result<(), ()>) {
        match status {
            Ok(()) => std::process::exit(0),
            Err(()) => std::process::exit(1),
        }
    }

    fn exit_with_code(code: u8) {
        std::process::exit(code as i32);
    }
}

// ── wasi:cli/terminal-* ───────────────────────────────────────────────

/// `terminal-input` is a resource-marker interface — the resource
/// type exists but has no methods.  Our browser has no terminal, so
/// no instance is ever created; the type is here for the WIT
/// contract.
pub struct TerminalInputResource;

impl GuestTerminalInput for TerminalInputResource {}

pub struct TerminalOutputResource;

impl GuestTerminalOutput for TerminalOutputResource {}

impl terminal_input::Guest for Component {
    type TerminalInput = TerminalInputResource;
}

impl terminal_output::Guest for Component {
    type TerminalOutput = TerminalOutputResource;
}

impl terminal_stdin::Guest for Component {
    fn get_terminal_stdin() -> Option<terminal_stdin::TerminalInput> {
        None
    }
}

impl terminal_stdout::Guest for Component {
    fn get_terminal_stdout() -> Option<terminal_stdout::TerminalOutput> {
        None
    }
}

impl terminal_stderr::Guest for Component {
    fn get_terminal_stderr() -> Option<terminal_stderr::TerminalOutput> {
        None
    }
}

export!(Component);
