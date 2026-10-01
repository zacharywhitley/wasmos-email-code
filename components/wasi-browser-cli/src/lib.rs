//! wasi:cli implementor over wasmos:browser/{env, console}.
//!
//! Phase 2.3 — scaffold only.  Each Guest impl below is a `todo!()`
//! marker; the full logic goes in a focused Phase 2.3 commit.
//!
//! The hard part is stdout/stderr/stdin: `get-stdout` must return
//! a resource handle that `wasi:io/streams.output-stream.write`
//! later consumes.  That handle representation is shared with
//! wasi-browser-io via `wasi-browser-shared::StreamHandle` so the
//! two components agree on the wire type.  Phase 2.4 lands io first,
//! then 2.3 cli hooks into it.

#![no_std]

wit_bindgen::generate!({
    world: "cli",
    path: "wit",
    generate_all,
});

struct Component;

// TODO(2.3): impl exports::wasi::cli::environment::Guest for Component
// TODO(2.3): impl exports::wasi::cli::exit::Guest for Component
// TODO(2.3+2.4): impl exports::wasi::cli::{stdin,stdout,stderr}::Guest for Component
// TODO(2.3): impl exports::wasi::cli::{terminal_input, terminal_output,
//            terminal_stdin, terminal_stdout, terminal_stderr}::Guest for Component

// export!(Component) activates when every Guest impl is live.
