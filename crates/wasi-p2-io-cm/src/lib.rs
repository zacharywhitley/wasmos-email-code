//! Componentized `wasi:io/streams@0.2`, `wasi:io/error@0.2`, and
//! `wasi:io/poll@0.2` implemented on top of `wasip2:host/primitives`.
//!
//! Compiles to a core cdylib that, once run through
//! `wasm-tools component new`, becomes a real Component Model
//! component satisfying an application component's
//! `import wasi:io/streams@0.2.x` + `import wasi:io/error@0.2.x` +
//! `import wasi:io/poll@0.2.x`.
//!
//! ## What is real and what traps
//!
//! * `input-stream.read` / `blocking-read` / `skip` / `blocking-skip`,
//!   `output-stream.check-write` / `write` / `write-zeroes` / `flush` /
//!   `blocking-flush` / `blocking-write-and-flush` /
//!   `blocking-write-zeroes-and-flush` / `splice` / `blocking-splice`,
//!   and `error.to-debug-string` — real. They forward into
//!   `wasip2:host/primitives.stream-stdin-read` and
//!   `stream-{stdout,stderr}-write` via the wit-bindgen-generated
//!   canonical-ABI bindings.
//!
//! * `input-stream.subscribe`, `output-stream.subscribe`,
//!   `pollable.ready`, `pollable.block`, and top-level `poll::poll` —
//!   unimplemented. Constructing a pollable requires a runtime that
//!   can wire host-level readiness back into a resource handle; the
//!   JVM sandwich has no such runtime yet. Same shape as
//!   `wasi-p2-clocks-cm`'s `subscribe-instant` / `subscribe-duration`
//!   trap.
//!
//! ## Delegation shape
//!
//! The safe-wrapper surface conceptually lives in the sibling
//! `wasi-p2-io` crate (portable Rust API over the same primitives).
//! This crate mirrors that logic but calls the wit-bindgen-generated
//! `wasip2::host::primitives::*` bindings directly rather than the
//! raw core-Wasm extern-C ones in `wasi-p2-common`. Reason: a
//! component may only import canonical-ABI-typed interfaces, so any
//! transitive raw extern-C import from `wasi-p2-common` breaks
//! `wasm-tools component new`. Match the pattern the
//! `wasi-p2-clocks-cm` / `-random-cm` / `-cli-cm` crates already use.
//!
//! Input-stream and output-stream instances are minted by the
//! `tegmentum:wasi-p2-io-cm/stdio-factory` export (`stdio_input`,
//! `stdio_output`, `stderr_output`) — the three functions each mint a
//! `ComponentInputStream` / `ComponentOutputStream` of the appropriate
//! `StdStream` kind. `wasi-p2-cli-cm` imports this factory to satisfy
//! `wasi:cli/{stdin,stdout,stderr}.get-*`. See
//! `docs/decisions/ADR-001-cli-stdio-stream-constructors.md` for why
//! the factory lives here rather than as a host-primitives leaf.

// See wasi-p2-random-cm/src/lib.rs for the rationale on this
// crate-level allow set — it silences noise from wit-bindgen's
// generated tree without weakening lints on the manual impl below.
#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

// See wasi-p2-random-cm/src/lib.rs for the rationale on the
// wasm-only cfg gate.
#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "streams",
        path: "wit",
        generate_all,
    });

    use exports::tegmentum::wasi_p2_io_cm::stdio_factory::{
        Guest as StdioFactoryGuest, InputStream as FactoryInputStream,
        OutputStream as FactoryOutputStream,
    };
    use exports::wasi::io::error::{Error, Guest as ErrorGuest, GuestError};
    use exports::wasi::io::poll::{Guest as PollGuest, GuestPollable, Pollable, PollableBorrow};
    use exports::wasi::io::streams::{
        Guest as StreamsGuest, GuestInputStream, GuestOutputStream, InputStream, InputStreamBorrow,
        OutputStream, Pollable as StreamsPollable, StreamError as WitStreamError,
    };
    use wasip2::host::primitives as host;

    pub(super) struct Component;

    // -----------------------------------------------------------------
    // Which of the three stdio streams a resource handle refers to.
    // Mirrors wasi_p2_io::StdStream — kept private here to avoid a
    // dependency edge that would drag in the raw extern-C
    // wasi-p2-common bindings and break wasm-tools component new.
    // -----------------------------------------------------------------

    // All three variants are constructed by the stdio-factory
    // export below (stdio-input / stdio-output / stderr-output).
    #[derive(Clone, Copy)]
    enum StdStream {
        Stdin,
        Stdout,
        Stderr,
    }

    // Fixed check-write budget. The host primitives have no
    // back-pressure signal, so we synthesise the 4096-byte chunk the
    // WIT itself uses in the blocking-write-and-flush pseudocode.
    const CHECK_WRITE_CHUNK: u64 = 4096;

    // Debug-string form of a host::HostError, kept close to the
    // wasi_p2_io::IoError::to_debug_string shape so the two crates
    // stay in lockstep even without a direct dep.
    fn host_err_to_debug(err: &host::HostError) -> String {
        match err {
            host::HostError::NotFound => String::from("wasi-p2-io: not-found"),
            host::HostError::PermissionDenied => String::from("wasi-p2-io: permission-denied"),
            host::HostError::InvalidArgument => String::from("wasi-p2-io: invalid-argument"),
            host::HostError::Io(msg) => {
                if msg.is_empty() {
                    String::from("wasi-p2-io: io")
                } else {
                    format!("wasi-p2-io: io: {msg}")
                }
            }
            host::HostError::Internal(msg) => {
                if msg.is_empty() {
                    String::from("wasi-p2-io: other")
                } else {
                    format!("wasi-p2-io: other: {msg}")
                }
            }
        }
    }

    // Turn a `Result<T, host::HostError>` into the wit-bindgen
    // `StreamError` variant, minting an owning `Error` handle for the
    // last-operation-failed arm.
    fn host_err_to_stream_err(err: host::HostError) -> WitStreamError {
        let handle = Error::new(ComponentError { inner: err });
        WitStreamError::LastOperationFailed(handle)
    }

    // -----------------------------------------------------------------
    // Reads
    // -----------------------------------------------------------------

    fn do_read(kind: StdStream, len: u64) -> Result<Vec<u8>, WitStreamError> {
        match kind {
            StdStream::Stdin => {}
            StdStream::Stdout | StdStream::Stderr => return Err(WitStreamError::Closed),
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        // Cap at u32::MAX — the host primitive takes a u32 length.
        let cap = len.min(u64::from(u32::MAX)) as u32;
        host::stream_stdin_read(cap).map_err(host_err_to_stream_err)
    }

    // -----------------------------------------------------------------
    // Writes
    // -----------------------------------------------------------------

    fn do_check_write(kind: StdStream) -> Result<u64, WitStreamError> {
        match kind {
            StdStream::Stdin => Err(WitStreamError::Closed),
            StdStream::Stdout | StdStream::Stderr => Ok(CHECK_WRITE_CHUNK),
        }
    }

    fn do_write(kind: StdStream, contents: &[u8]) -> Result<(), WitStreamError> {
        let rc = match kind {
            StdStream::Stdin => return Err(WitStreamError::Closed),
            StdStream::Stdout => host::stream_stdout_write(contents),
            StdStream::Stderr => host::stream_stderr_write(contents),
        };
        let accepted = rc.map_err(host_err_to_stream_err)?;
        // WIT: write consumes exactly what check-write permitted. If
        // the host takes fewer bytes, surface it as
        // last-operation-failed rather than silently short-writing.
        if (accepted as usize) < contents.len() {
            let handle = Error::new(ComponentError {
                inner: host::HostError::Io(format!("short write: {accepted}/{}", contents.len())),
            });
            return Err(WitStreamError::LastOperationFailed(handle));
        }
        Ok(())
    }

    fn do_write_zeroes(kind: StdStream, len: u64) -> Result<(), WitStreamError> {
        let cap = len.min(u64::from(u32::MAX)) as usize;
        let zeros = vec![0u8; cap];
        do_write(kind, &zeros)
    }

    // -----------------------------------------------------------------
    // wasi:io/error
    // -----------------------------------------------------------------

    pub struct ComponentError {
        inner: host::HostError,
    }

    impl GuestError for ComponentError {
        fn to_debug_string(&self) -> String {
            host_err_to_debug(&self.inner)
        }
    }

    impl ErrorGuest for Component {
        type Error = ComponentError;
    }

    // -----------------------------------------------------------------
    // wasi:io/poll
    //
    // Every pollable-shaped operation traps for the same reason: there
    // is no host-side pollable primitive to hang readiness off. The
    // trap messages here mirror wasi-p2-clocks-cm's subscribe-* traps
    // for consistency across the wasi-p2 family.
    // -----------------------------------------------------------------

    pub struct ComponentPollable {
        _never: (),
    }

    impl GuestPollable for ComponentPollable {
        fn ready(&self) -> bool {
            unimplemented!(
                "wasi-p2-io-cm: pollable.ready needs a pollable-capable runtime; \
                 the JVM sandwich does not provide one yet"
            );
        }

        fn block(&self) {
            unimplemented!(
                "wasi-p2-io-cm: pollable.block needs a pollable-capable runtime; \
                 the JVM sandwich does not provide one yet"
            );
        }
    }

    impl PollGuest for Component {
        type Pollable = ComponentPollable;

        fn poll(_in_: Vec<PollableBorrow<'_>>) -> Vec<u32> {
            unimplemented!(
                "wasi-p2-io-cm: poll needs a pollable-capable runtime; \
                 the JVM sandwich does not provide one yet"
            );
        }
    }

    // -----------------------------------------------------------------
    // wasi:io/streams — input-stream
    // -----------------------------------------------------------------

    pub struct ComponentInputStream {
        kind: StdStream,
    }

    impl GuestInputStream for ComponentInputStream {
        fn read(&self, len: u64) -> Result<Vec<u8>, WitStreamError> {
            do_read(self.kind, len)
        }

        fn blocking_read(&self, len: u64) -> Result<Vec<u8>, WitStreamError> {
            // Host primitive is synchronous — the "wait for a byte"
            // semantics already live on the host side of the sandwich.
            do_read(self.kind, len)
        }

        fn skip(&self, len: u64) -> Result<u64, WitStreamError> {
            let bytes = do_read(self.kind, len)?;
            Ok(bytes.len() as u64)
        }

        fn blocking_skip(&self, len: u64) -> Result<u64, WitStreamError> {
            let bytes = do_read(self.kind, len)?;
            Ok(bytes.len() as u64)
        }

        fn subscribe(&self) -> Pollable {
            unimplemented!(
                "wasi-p2-io-cm: input-stream.subscribe needs a pollable-capable runtime; \
                 the JVM sandwich does not provide one yet"
            );
        }
    }

    // -----------------------------------------------------------------
    // wasi:io/streams — output-stream
    // -----------------------------------------------------------------

    pub struct ComponentOutputStream {
        kind: StdStream,
    }

    impl GuestOutputStream for ComponentOutputStream {
        fn check_write(&self) -> Result<u64, WitStreamError> {
            do_check_write(self.kind)
        }

        fn write(&self, contents: Vec<u8>) -> Result<(), WitStreamError> {
            do_write(self.kind, &contents)
        }

        fn blocking_write_and_flush(&self, contents: Vec<u8>) -> Result<(), WitStreamError> {
            // Host stdio is unbuffered — flush is a no-op — so this is
            // just a synchronous write.
            do_write(self.kind, &contents)
        }

        fn flush(&self) -> Result<(), WitStreamError> {
            Ok(())
        }

        fn blocking_flush(&self) -> Result<(), WitStreamError> {
            Ok(())
        }

        fn subscribe(&self) -> StreamsPollable {
            unimplemented!(
                "wasi-p2-io-cm: output-stream.subscribe needs a pollable-capable runtime; \
                 the JVM sandwich does not provide one yet"
            );
        }

        fn write_zeroes(&self, len: u64) -> Result<(), WitStreamError> {
            do_write_zeroes(self.kind, len)
        }

        fn blocking_write_zeroes_and_flush(&self, len: u64) -> Result<(), WitStreamError> {
            do_write_zeroes(self.kind, len)
        }

        fn splice(&self, src: InputStreamBorrow<'_>, len: u64) -> Result<u64, WitStreamError> {
            let src_kind = src.get::<ComponentInputStream>().kind;
            let bytes = do_read(src_kind, len)?;
            let n = bytes.len();
            do_write(self.kind, &bytes)?;
            Ok(n as u64)
        }

        fn blocking_splice(
            &self,
            src: InputStreamBorrow<'_>,
            len: u64,
        ) -> Result<u64, WitStreamError> {
            let src_kind = src.get::<ComponentInputStream>().kind;
            let bytes = do_read(src_kind, len)?;
            let n = bytes.len();
            do_write(self.kind, &bytes)?;
            Ok(n as u64)
        }
    }

    impl StreamsGuest for Component {
        type InputStream = ComponentInputStream;
        type OutputStream = ComponentOutputStream;
    }

    // -----------------------------------------------------------------
    // tegmentum:wasi-p2-io-cm/stdio-factory — hands out owned
    // input-stream / output-stream resources bound to stdin / stdout /
    // stderr. wasi-p2-cli-cm imports these to satisfy
    // wasi:cli/{stdin,stdout,stderr}.get-*. See
    // docs/decisions/ADR-001-cli-stdio-stream-constructors.md.
    // -----------------------------------------------------------------

    impl StdioFactoryGuest for Component {
        fn stdio_input() -> FactoryInputStream {
            InputStream::new(ComponentInputStream {
                kind: StdStream::Stdin,
            })
        }

        fn stdio_output() -> FactoryOutputStream {
            OutputStream::new(ComponentOutputStream {
                kind: StdStream::Stdout,
            })
        }

        fn stderr_output() -> FactoryOutputStream {
            OutputStream::new(ComponentOutputStream {
                kind: StdStream::Stderr,
            })
        }
    }

    export!(Component);
}
