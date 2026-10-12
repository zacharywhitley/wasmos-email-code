//! `terminal-null-shim` — a WASI-CLI terminal-* null exporter.
//!
//! See `wit/world.wit` for the load-bearing rationale (why this crate
//! exists, why null impls are correct, and how `wac plug`'s
//! semver-satisfy bridges its @0.2.3 exports onto downstream @0.2.6
//! imports on the ORT provider stack).
//!
//! # Impl shape
//!
//! Each of the three getter interfaces (terminal-stdin, terminal-stdout,
//! terminal-stderr) implements the sole `get-terminal-*` function by
//! returning `Option::None`. The two resource-only interfaces
//! (terminal-input, terminal-output) declare zero-field marker structs
//! that satisfy `wit-bindgen`'s Guest trait requirement — we never
//! actually construct the resources because none of the None-returning
//! getters need them.
//!
//! The shim has no state, no allocator use beyond what wit-bindgen-rt
//! pulls in, no imports — the composed .wasm is tiny (~30 KB after
//! the wit-bindgen glue).

#[cfg(target_family = "wasm")]
mod component {
    // wit-bindgen macro generates the bindings tree inline at
    // compile time. Migrated off `cargo component` to skip its
    // stale embedded adapter (0.21.1 pins wasi-preview1 adapter at
    // wasmtime 29 era → @0.2.3). Componentization moves out to a
    // separate `wasm-tools component new` step at build time, which
    // can pick a modern adapter (46+ = @0.2.12).
    #[allow(warnings)]
    mod bindings {
        wit_bindgen::generate!({
            world: "terminal-null-shim",
            path: "wit",
            generate_all,
        });
    }

    // Marker types for the two resource-only interfaces. The `Guest`
    // trait wit-bindgen emits requires an implementor even when the
    // resource has no methods — an empty struct satisfies it.
    struct Component;
    struct TerminalInput;
    struct TerminalOutput;

    // wasi:cli/terminal-input — resource-only interface.
    impl bindings::exports::wasi::cli::terminal_input::Guest for Component {
        type TerminalInput = TerminalInput;
    }
    impl bindings::exports::wasi::cli::terminal_input::GuestTerminalInput for TerminalInput {}

    // wasi:cli/terminal-output — resource-only interface.
    impl bindings::exports::wasi::cli::terminal_output::Guest for Component {
        type TerminalOutput = TerminalOutput;
    }
    impl bindings::exports::wasi::cli::terminal_output::GuestTerminalOutput for TerminalOutput {}

    // wasi:cli/terminal-stdin — the load-bearing null getter.
    // Signature: `get-terminal-stdin: func() -> option<terminal-input>`.
    // Returns `None` — the JS-side harness runs the guest without a TTY
    // attached, so declining terminal input is the correct answer (same
    // as wasi_p2_cli would on a non-TTY runtime).
    impl bindings::exports::wasi::cli::terminal_stdin::Guest for Component {
        fn get_terminal_stdin() -> Option<
            bindings::exports::wasi::cli::terminal_stdin::TerminalInput,
        > {
            None
        }
    }

    // wasi:cli/terminal-stdout — null getter. Signature:
    // `get-terminal-stdout: func() -> option<terminal-output>`.
    impl bindings::exports::wasi::cli::terminal_stdout::Guest for Component {
        fn get_terminal_stdout() -> Option<
            bindings::exports::wasi::cli::terminal_stdout::TerminalOutput,
        > {
            None
        }
    }

    // wasi:cli/terminal-stderr — null getter. Signature:
    // `get-terminal-stderr: func() -> option<terminal-output>`.
    impl bindings::exports::wasi::cli::terminal_stderr::Guest for Component {
        fn get_terminal_stderr() -> Option<
            bindings::exports::wasi::cli::terminal_stderr::TerminalOutput,
        > {
            None
        }
    }

    #[cfg(target_family = "wasm")]
    bindings::export!(Component with_types_in bindings);
}
