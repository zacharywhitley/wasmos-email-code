//! Full-wasi virtualization exports so a plain `std::fs` consumer can be
//! composed onto this component.
//!
//! A Rust wasm32-wasip2 `std` program imports its ENTIRE wasi surface -- stdio,
//! args/env, exit, clocks, random, filesystem -- and the component model
//! requires the resource types shared across those interfaces (notably
//! `input-stream`/`output-stream`/`pollable`, shared between `wasi:cli` stdio
//! and `wasi:filesystem`) to be a single, consistent type. Because this
//! component OWNS (exports) `wasi:io` + `wasi:filesystem`, it must therefore also
//! own every other interface that hands the consumer a stream/pollable, and, for
//! a consistent instance graph, the rest of `wasi:cli`, `wasi:clocks`, and
//! `wasi:random`.
//!
//! These exports are thin virtualizations:
//!   * stdio (`stdin`/`stdout`/`stderr`) wraps the host-imported stdio streams in
//!     our own exported stream resources (see `wasi_io`);
//!   * `environment`/`exit`/`clocks`/`random` forward straight to the host
//!     import;
//!   * the `terminal-*` interfaces report "not a terminal" (option::none), which
//!     is what a piped stdio looks like anyway.

use crate::wasi_io::{ZfsInputStream, ZfsOutputStream};
use crate::Component;

// Exported interfaces we implement here.
use crate::bindings::exports::wasi::cli::environment as x_env;
use crate::bindings::exports::wasi::cli::exit as x_exit;
use crate::bindings::exports::wasi::cli::stderr as x_stderr;
use crate::bindings::exports::wasi::cli::stdin as x_stdin;
use crate::bindings::exports::wasi::cli::stdout as x_stdout;
use crate::bindings::exports::wasi::cli::terminal_input as x_tin;
use crate::bindings::exports::wasi::cli::terminal_output as x_tout;
use crate::bindings::exports::wasi::cli::terminal_stderr as x_tstderr;
use crate::bindings::exports::wasi::cli::terminal_stdin as x_tstdin;
use crate::bindings::exports::wasi::cli::terminal_stdout as x_tstdout;
use crate::bindings::exports::wasi::clocks::monotonic_clock as x_mono;
use crate::bindings::exports::wasi::clocks::wall_clock as x_wall;
use crate::bindings::exports::wasi::random::random as x_random;

// Host imports we forward to.
use crate::bindings::wasi::cli::environment as h_env;
use crate::bindings::wasi::cli::exit as h_exit;
use crate::bindings::wasi::cli::stderr as h_stderr;
use crate::bindings::wasi::cli::stdin as h_stdin;
use crate::bindings::wasi::cli::stdout as h_stdout;
use crate::bindings::wasi::clocks::monotonic_clock as h_mono;
use crate::bindings::wasi::clocks::wall_clock as h_wall;
use crate::bindings::wasi::random::random as h_random;

// --- wasi:cli/stdin,stdout,stderr: wrap the host streams in exported ones. ---

impl x_stdin::Guest for Component {
    fn get_stdin() -> x_stdin::InputStream {
        x_stdin::InputStream::new(ZfsInputStream::from_host(h_stdin::get_stdin()))
    }
}

impl x_stdout::Guest for Component {
    fn get_stdout() -> x_stdout::OutputStream {
        x_stdout::OutputStream::new(ZfsOutputStream::from_host(h_stdout::get_stdout()))
    }
}

impl x_stderr::Guest for Component {
    fn get_stderr() -> x_stderr::OutputStream {
        x_stderr::OutputStream::new(ZfsOutputStream::from_host(h_stderr::get_stderr()))
    }
}

// --- wasi:cli/environment + exit: forward to host. ---

impl x_env::Guest for Component {
    fn get_environment() -> Vec<(String, String)> {
        h_env::get_environment()
    }
    fn get_arguments() -> Vec<String> {
        h_env::get_arguments()
    }
    fn initial_cwd() -> Option<String> {
        h_env::initial_cwd()
    }
}

impl x_exit::Guest for Component {
    fn exit(status: Result<(), ()>) {
        h_exit::exit(status)
    }
    fn exit_with_code(status_code: u8) {
        h_exit::exit_with_code(status_code)
    }
}

// --- wasi:cli/terminal-*: report "not a terminal". ---

pub struct NoTerminalInput;
pub struct NoTerminalOutput;

impl x_tin::Guest for Component {
    type TerminalInput = NoTerminalInput;
}
impl x_tin::GuestTerminalInput for NoTerminalInput {}

impl x_tout::Guest for Component {
    type TerminalOutput = NoTerminalOutput;
}
impl x_tout::GuestTerminalOutput for NoTerminalOutput {}

impl x_tstdin::Guest for Component {
    fn get_terminal_stdin() -> Option<x_tstdin::TerminalInput> {
        None
    }
}
impl x_tstdout::Guest for Component {
    fn get_terminal_stdout() -> Option<x_tstdout::TerminalOutput> {
        None
    }
}
impl x_tstderr::Guest for Component {
    fn get_terminal_stderr() -> Option<x_tstderr::TerminalOutput> {
        None
    }
}

// --- wasi:clocks: forward to host. ---

impl x_wall::Guest for Component {
    fn now() -> x_wall::Datetime {
        let d = h_wall::now();
        x_wall::Datetime {
            seconds: d.seconds,
            nanoseconds: d.nanoseconds,
        }
    }
    fn resolution() -> x_wall::Datetime {
        let d = h_wall::resolution();
        x_wall::Datetime {
            seconds: d.seconds,
            nanoseconds: d.nanoseconds,
        }
    }
}

impl x_mono::Guest for Component {
    fn now() -> x_mono::Instant {
        h_mono::now()
    }
    fn resolution() -> x_mono::Duration {
        h_mono::resolution()
    }
    // Timer subscriptions must return OUR exported pollable. std::fs never awaits
    // these; a promptly-ready pollable is a safe stand-in for that path.
    fn subscribe_instant(_when: x_mono::Instant) -> x_mono::Pollable {
        x_mono::Pollable::new(crate::wasi_io::ZfsPollable::File)
    }
    fn subscribe_duration(_when: x_mono::Duration) -> x_mono::Pollable {
        x_mono::Pollable::new(crate::wasi_io::ZfsPollable::File)
    }
}

// --- wasi:random: forward to host. ---

impl x_random::Guest for Component {
    fn get_random_bytes(len: u64) -> Vec<u8> {
        h_random::get_random_bytes(len)
    }
    fn get_random_u64() -> u64 {
        h_random::get_random_u64()
    }
}
