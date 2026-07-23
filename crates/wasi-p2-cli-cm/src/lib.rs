//! Componentized `wasi:cli/environment@0.2`, `wasi:cli/exit@0.2`, and
//! the `wasi:cli/{stdin,stdout,stderr}@0.2` stdio triple, implemented on
//! top of `wasip2:host/primitives`.
//!
//! Compiles to a core cdylib that, once run through
//! `wasm-tools component new`, becomes a real Component Model
//! component satisfying an application component's
//! `import wasi:cli/environment@0.2.x` +
//! `import wasi:cli/exit@0.2.x` +
//! `import wasi:cli/{stdin,stdout,stderr}@0.2.x`.
//!
//! ## stdio wiring
//!
//! `get-stdin` / `get-stdout` / `get-stderr` return `input-stream` /
//! `output-stream` handles typed from the imported `wasi:io/streams`
//! interface. The stream resources themselves are provided by the
//! sibling `wasi-p2-io-cm` component; downstream composition (e.g.
//! `wasm-tools compose` or a `wasmtime` linker) wires this crate's
//! `wasi:io/streams` import to `wasi-p2-io-cm`'s export.
//!
//! Because the imported `wasi:io/streams` interface exposes no
//! constructor for `input-stream` / `output-stream`, the actual
//! `get-*` bodies currently trap with `unimplemented!()` — mirroring
//! the same shape decision as `wasi-p2-filesystem-cm`'s
//! `read-via-stream` / `write-via-stream` / `append-via-stream`.
//! Producing live handles requires either (a) growing
//! `wasip2:host/primitives` with a stdio-handle leaf that returns a
//! resource-handle-shaped u32 and lifting it here via
//! `InputStream::from_handle`, or (b) growing `wasi-p2-io-cm` with an
//! exported factory this crate can import. The current WIT shape is
//! stable regardless of which route (a)/(b) is chosen.

// See wasi-p2-random-cm/src/lib.rs for the rationale on this
// crate-level allow set — it silences noise from wit-bindgen's
// generated tree without weakening lints on the manual impl below.
#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

// See wasi-p2-random-cm/src/lib.rs for the rationale on the
// wasm-only cfg gate.
#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use exports::wasi::cli::environment::Guest as EnvGuest;
    use exports::wasi::cli::exit::Guest as ExitGuest;
    use exports::wasi::cli::stderr::{Guest as StderrGuest, OutputStream as StderrOutputStream};
    use exports::wasi::cli::stdin::{Guest as StdinGuest, InputStream as StdinInputStream};
    use exports::wasi::cli::stdout::{Guest as StdoutGuest, OutputStream as StdoutOutputStream};
    use wasip2::host::primitives as host;

    pub(super) struct Component;

    // -----------------------------------------------------------------
    // wasi:cli/environment
    // -----------------------------------------------------------------

    impl EnvGuest for Component {
        fn get_environment() -> Vec<(String, String)> {
            let count = host::env_count();
            let mut out: Vec<(String, String)> = Vec::with_capacity(count as usize);
            for i in 0..count {
                let (name, value) = host::env_get_at(i);
                out.push((name, value));
            }
            out
        }

        fn get_arguments() -> Vec<String> {
            let count = host::args_count();
            let mut out: Vec<String> = Vec::with_capacity(count as usize);
            for i in 0..count {
                out.push(host::args_get(i));
            }
            out
        }

        fn initial_cwd() -> Option<String> {
            // wasip2:host/primitives does not expose a cwd primitive.
            // The wasi:cli spec explicitly allows returning none;
            // downstream code that needs a cwd should call
            // wasi:filesystem to enumerate preopens instead.
            None
        }
    }

    // -----------------------------------------------------------------
    // wasi:cli/exit
    // -----------------------------------------------------------------

    impl ExitGuest for Component {
        fn exit(status: Result<(), ()>) {
            // wasi:cli/exit.exit takes a `result` — Ok = success (0),
            // Err = failure (1). exit-with-code is the richer variant
            // (currently @unstable in the vendored WIT).
            let code = match status {
                Ok(()) => 0,
                Err(()) => 1,
            };
            host::proc_exit(code);
        }
    }

    // -----------------------------------------------------------------
    // wasi:cli/stdin — get-stdin returns an imported wasi:io/streams
    // input-stream. The resource itself is provided by the sibling
    // wasi-p2-io-cm component at composition time. See the module
    // docs for the two-route plan (grow host-primitives, or export a
    // factory on wasi-p2-io-cm) needed to lift a real handle here.
    // -----------------------------------------------------------------

    impl StdinGuest for Component {
        fn get_stdin() -> StdinInputStream {
            unimplemented!(
                "wasi-p2-cli-cm: get-stdin needs a constructor for the imported \
                 wasi:io/streams input-stream resource; the current host-primitive \
                 stdio leaves (stream-stdin-read / stream-stdout-write / \
                 stream-stderr-write) do not return a handle, and the imported \
                 wasi:io/streams interface exposes no factory. Grow either \
                 wasip2:host/primitives or wasi-p2-io-cm to hand out a handle, \
                 then lift it here via InputStream::from_handle."
            );
        }
    }

    // -----------------------------------------------------------------
    // wasi:cli/stdout
    // -----------------------------------------------------------------

    impl StdoutGuest for Component {
        fn get_stdout() -> StdoutOutputStream {
            unimplemented!(
                "wasi-p2-cli-cm: get-stdout needs a constructor for the imported \
                 wasi:io/streams output-stream resource; see get-stdin for the \
                 same shape."
            );
        }
    }

    // -----------------------------------------------------------------
    // wasi:cli/stderr
    // -----------------------------------------------------------------

    impl StderrGuest for Component {
        fn get_stderr() -> StderrOutputStream {
            unimplemented!(
                "wasi-p2-cli-cm: get-stderr needs a constructor for the imported \
                 wasi:io/streams output-stream resource; see get-stdin for the \
                 same shape."
            );
        }
    }

    export!(Component);
}
