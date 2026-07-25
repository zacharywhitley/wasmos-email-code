//! Componentized `wasi:cli@0.3.0` implementing environment/exit sync
//! ops via `wasip2:host/primitives` and stdio streams via the
//! `wit_stream::new` pattern (docs/wit-bindgen-stream-returns.md).

#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "adapter",
        path: "wit",
        generate_all,
    });

    use exports::wasi::cli::environment::Guest as EnvGuest;
    use exports::wasi::cli::exit::Guest as ExitGuest;
    use exports::wasi::cli::stderr::{ErrorCode as StderrErr, Guest as StderrGuest};
    use exports::wasi::cli::stdin::{ErrorCode as StdinErr, Guest as StdinGuest};
    use exports::wasi::cli::stdout::{ErrorCode as StdoutErr, Guest as StdoutGuest};
    use exports::wasi::cli::terminal_input::{
        Guest as TermInGuest, GuestTerminalInput, TerminalInput as TerminalInputRes,
    };
    use exports::wasi::cli::terminal_output::{
        Guest as TermOutGuest, GuestTerminalOutput, TerminalOutput as TerminalOutputRes,
    };
    use exports::wasi::cli::terminal_stderr::Guest as TermStderrGuest;
    use exports::wasi::cli::terminal_stdin::Guest as TermStdinGuest;
    use exports::wasi::cli::terminal_stdout::Guest as TermStdoutGuest;
    use wasip2::host::primitives as host;
    use wit_bindgen::rt::async_support::StreamResult;
    use wit_bindgen::{spawn_local, FutureReader, StreamReader};

    pub(super) struct Component;

    // Environment / exit — sync bounces into wasip2:host/primitives.

    impl EnvGuest for Component {
        fn get_environment() -> Vec<(String, String)> {
            let count = host::env_count();
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                let (name, value) = host::env_get_at(i);
                out.push((name, value));
            }
            out
        }

        fn get_arguments() -> Vec<String> {
            let count = host::args_count();
            let mut out = Vec::with_capacity(count as usize);
            for i in 0..count {
                out.push(host::args_get(i));
            }
            out
        }

        fn get_initial_cwd() -> Option<String> {
            None
        }
    }

    impl ExitGuest for Component {
        fn exit(status: Result<(), ()>) {
            let code = match status {
                Ok(()) => 0,
                Err(()) => 1,
            };
            host::proc_exit(code);
        }

        fn exit_with_code(status_code: u8) {
            host::proc_exit(u32::from(status_code));
        }
    }

    // Stdio streams — spawn a background task that pumps 4KB chunks
    // against wasip2:host/primitives. Completion is signalled via the
    // paired future writer (its Drop writes the default Ok on success).

    const CHUNK: u32 = 4096;

    impl StdinGuest for Component {
        fn read_via_stream() -> (StreamReader<u8>, FutureReader<Result<(), StdinErr>>) {
            let (mut w, r) = wit_stream::new::<u8>();
            let (fw, fr) = wit_future::new::<Result<(), StdinErr>>(|| Ok(()));
            spawn_local(async move {
                loop {
                    match host::stream_stdin_read(CHUNK) {
                        Ok(chunk) if chunk.is_empty() => break,
                        Ok(chunk) => {
                            let leftover = w.write_all(chunk).await;
                            if !leftover.is_empty() {
                                break;
                            }
                        }
                        Err(_) => {
                            let _ = fw.write(Err(StdinErr::Io)).await;
                            return;
                        }
                    }
                }
                let _ = fw.write(Ok(())).await;
            });
            (r, fr)
        }
    }

    impl StdoutGuest for Component {
        fn write_via_stream(
            data: StreamReader<u8>,
        ) -> FutureReader<Result<(), StdoutErr>> {
            let (fw, fr) = wit_future::new::<Result<(), StdoutErr>>(|| Ok(()));
            spawn_local(async move {
                let mut reader = data;
                let mut buf = Vec::with_capacity(CHUNK as usize);
                loop {
                    let (status, filled) = reader.read(buf).await;
                    if !filled.is_empty() {
                        if host::stream_stdout_write(&filled).is_err() {
                            let _ = fw.write(Err(StdoutErr::Io)).await;
                            return;
                        }
                    }
                    match status {
                        StreamResult::Complete(_) => {
                            buf = filled;
                            buf.clear();
                        }
                        StreamResult::Dropped | StreamResult::Cancelled => break,
                    }
                }
                let _ = fw.write(Ok(())).await;
            });
            fr
        }
    }

    impl StderrGuest for Component {
        fn write_via_stream(
            data: StreamReader<u8>,
        ) -> FutureReader<Result<(), StderrErr>> {
            let (fw, fr) = wit_future::new::<Result<(), StderrErr>>(|| Ok(()));
            spawn_local(async move {
                let mut reader = data;
                let mut buf = Vec::with_capacity(CHUNK as usize);
                loop {
                    let (status, filled) = reader.read(buf).await;
                    if !filled.is_empty() {
                        if host::stream_stderr_write(&filled).is_err() {
                            let _ = fw.write(Err(StderrErr::Io)).await;
                            return;
                        }
                    }
                    match status {
                        StreamResult::Complete(_) => {
                            buf = filled;
                            buf.clear();
                        }
                        StreamResult::Dropped | StreamResult::Cancelled => break,
                    }
                }
                let _ = fw.write(Ok(())).await;
            });
            fr
        }
    }

    // Terminal — resources are opaque with no methods. No host wiring
    // exists yet; expose empty resource types and return None from the
    // get-terminal-* accessors so callers see "not a tty".

    pub(super) struct EmptyTerminalIn;
    impl GuestTerminalInput for EmptyTerminalIn {}

    pub(super) struct EmptyTerminalOut;
    impl GuestTerminalOutput for EmptyTerminalOut {}

    impl TermInGuest for Component {
        type TerminalInput = EmptyTerminalIn;
    }

    impl TermOutGuest for Component {
        type TerminalOutput = EmptyTerminalOut;
    }

    impl TermStdinGuest for Component {
        fn get_terminal_stdin() -> Option<TerminalInputRes> {
            None
        }
    }

    impl TermStdoutGuest for Component {
        fn get_terminal_stdout() -> Option<TerminalOutputRes> {
            None
        }
    }

    impl TermStderrGuest for Component {
        fn get_terminal_stderr() -> Option<TerminalOutputRes> {
            None
        }
    }

    export!(Component);
}
