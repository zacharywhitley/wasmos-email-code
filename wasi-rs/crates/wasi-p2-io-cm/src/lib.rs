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

    use core::cell::Cell;

    use exports::tegmentum::wasi_p2_io_cm::stdio_factory::{
        Guest as StdioFactoryGuest, InputStream as FactoryInputStream,
        OutputStream as FactoryOutputStream,
    };
    use exports::tegmentum::wasi_p2_io_cm::file_stream_factory::{
        Guest as FileStreamFactoryGuest, InputStream as FileFactoryInputStream,
        OutputStream as FileFactoryOutputStream,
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

    // All three stdio variants are constructed by the stdio-factory
    // export below (stdio-input / stdio-output / stderr-output).
    // Wall 18: `File` mints an fd-backed stream via the file-stream-
    // factory export below (`file-input` / `file-output`), used by
    // wasi-p2-filesystem-cm to implement `descriptor.read-via-stream`
    // and `descriptor.write-via-stream`. Two arms:
    //
    //   * `File { fd }` — fs-read / fs-write against the fd's current
    //     host-side offset. Each read/write advances the fd position.
    //     Used when the caller opens `read-via-stream(0)` /
    //     `write-via-stream(0)` — the sequential-scan shape.
    //   * `FileAt { fd }` — fs-pread / fs-pwrite starting from a base
    //     `offset` recorded on the wrapping ComponentInput/OutputStream
    //     resource + a per-stream cursor that advances by bytes
    //     transferred. Pread/pwrite do NOT touch the underlying fd
    //     position (POSIX pread semantics), so concurrent stream +
    //     positional reads against the same fd don't interfere. Used
    //     when the caller opens `read-via-stream(off)` /
    //     `write-via-stream(off)` with off != 0.
    //
    // Kept `Copy` so `do_read` / `do_write` / `splice` can snapshot
    // the enum by value; the mutable cursor lives on
    // `ComponentInputStream` / `ComponentOutputStream` and is passed
    // in alongside.
    #[derive(Clone, Copy)]
    enum StdStream {
        Stdin,
        Stdout,
        Stderr,
        File { fd: u32 },
        FileAt { fd: u32, base: u64 },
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

    fn do_read(
        kind: StdStream,
        cursor: &Cell<u64>,
        len: u64,
    ) -> Result<Vec<u8>, WitStreamError> {
        if len == 0 {
            return Ok(Vec::new());
        }
        // Cap at u32::MAX — the host primitives take a u32 length.
        let cap = len.min(u64::from(u32::MAX)) as u32;
        match kind {
            StdStream::Stdin => host::stream_stdin_read(cap).map_err(host_err_to_stream_err),
            StdStream::Stdout | StdStream::Stderr => Err(WitStreamError::Closed),
            // Wall 18: fd-backed read via the host's `fs-read` leaf,
            // which reads at the fd's current offset (no explicit
            // pread). Sequential reads advance the offset host-side.
            //
            // Additional cap: the wasmcm-runtime-guest allocates a
            // dispatch scratch (see
            // `crates/wasmcm-runtime-guest/src/allocator.rs
            // ::DISPATCH_STACK_BYTES`, currently 128 MiB) that the
            // host-callback result frame must fit in. A `list<u8>`
            // routed through the JS transport's TAG_LIST_U8_VIEW
            // fast path (wasm-cm commit `6111804`; cognition
            // callsite bd6845b) encodes at ~1 wire byte per payload
            // byte, so 1 MiB payload = ~1 MiB frame — trivially
            // safe under the 128 MiB dispatch scratch. The stream
            // contract explicitly permits returning fewer than
            // `len` bytes, so we chunk large reads to
            // `FILE_READ_CHUNK` and let the caller loop until EOF
            // (empty read).
            StdStream::File { fd } => {
                let bounded = cap.min(FILE_READ_CHUNK);
                host::fs_read(fd, bounded).map_err(host_err_to_stream_err)
            }
            // Positional-read variant. Delegates to `fs-pread`, which
            // does NOT touch the fd's host-side position (POSIX pread
            // semantics), and advances a per-stream cursor by the
            // number of bytes returned. Same `FILE_READ_CHUNK` cap as
            // the sequential arm.
            StdStream::FileAt { fd, base } => {
                let bounded = cap.min(FILE_READ_CHUNK);
                let off = base.saturating_add(cursor.get());
                let bytes = host::fs_pread(fd, off, bounded).map_err(host_err_to_stream_err)?;
                cursor.set(cursor.get().saturating_add(bytes.len() as u64));
                Ok(bytes)
            }
        }
    }

    // Per-call cap for `fs-read` bounces.
    //
    // Historical (wall 18): capped at 8 KiB because the pre-
    // TAG_LIST_U8_VIEW JS transport encoded `list<u8>` with a
    // per-element 5-byte tag + payload frame, so an 8 KiB payload
    // inflated to ~40 KiB — near the runtime-guest's then-64-KiB
    // dispatch scratch ceiling.
    //
    // Current (perf/file-read-chunk-1m, 2026-08-10): raised to 1
    // MiB after two changes lifted the ceiling:
    //   * wasm-cm 6111804 landed TAG_LIST_U8_VIEW — inline byte
    //     payload (`[u32 tag][u32 len][bytes]`, ~1 wire byte per
    //     payload byte). cognition producer/consumer callsites
    //     landed as `bd6845b` + `af4502e`.
    //   * wasm-cm 2e9acdd grew DISPATCH_STACK_BYTES from 64 KiB to
    //     128 MiB.
    //
    // At 1 wire-byte per payload byte, a 1 MiB fs-read chunk =
    // ~1 MiB dispatch scratch frame, ~0.8% of the 128 MiB scratch.
    // Real driver: cognition's wasi-nn-ORT adopt bench spent 9.9 s
    // (16% of the 62-s inference wall) in a 14 MB `fs::read` at
    // 8 KiB — 1792 crossings. At 1 MiB, the same read is 14
    // crossings; see `docs/ort-104s-bench-investigation.md`
    // §FS-READ-CHUNK-SIZE.
    const FILE_READ_CHUNK: u32 = 1024 * 1024;

    // -----------------------------------------------------------------
    // Writes
    // -----------------------------------------------------------------

    fn do_check_write(kind: StdStream) -> Result<u64, WitStreamError> {
        match kind {
            StdStream::Stdin => Err(WitStreamError::Closed),
            StdStream::Stdout
            | StdStream::Stderr
            | StdStream::File { .. }
            | StdStream::FileAt { .. } => Ok(CHECK_WRITE_CHUNK),
        }
    }

    fn do_write(
        kind: StdStream,
        cursor: &Cell<u64>,
        contents: &[u8],
    ) -> Result<(), WitStreamError> {
        let rc = match kind {
            StdStream::Stdin => return Err(WitStreamError::Closed),
            StdStream::Stdout => host::stream_stdout_write(contents),
            StdStream::Stderr => host::stream_stderr_write(contents),
            // Wall 18: fd-backed write via the host's `fs-write` leaf.
            StdStream::File { fd } => host::fs_write(fd, contents),
            // Positional-write variant. Delegates to `fs-pwrite`, which
            // does NOT touch the fd's host-side position (POSIX pwrite
            // semantics), and advances a per-stream cursor by the
            // number of bytes accepted.
            StdStream::FileAt { fd, base } => {
                let off = base.saturating_add(cursor.get());
                host::fs_pwrite(fd, off, contents)
            }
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
        if matches!(kind, StdStream::FileAt { .. }) {
            cursor.set(cursor.get().saturating_add(accepted as u64));
        }
        Ok(())
    }

    fn do_write_zeroes(
        kind: StdStream,
        cursor: &Cell<u64>,
        len: u64,
    ) -> Result<(), WitStreamError> {
        let cap = len.min(u64::from(u32::MAX)) as usize;
        let zeros = vec![0u8; cap];
        do_write(kind, cursor, &zeros)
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
        // Per-stream advance for the FileAt variant. Zero-init and
        // never touched for other variants; the do_read arm for
        // FileAt is the only place it moves.
        cursor: Cell<u64>,
    }

    impl ComponentInputStream {
        fn new(kind: StdStream) -> Self {
            Self { kind, cursor: Cell::new(0) }
        }
    }

    impl GuestInputStream for ComponentInputStream {
        fn read(&self, len: u64) -> Result<Vec<u8>, WitStreamError> {
            do_read(self.kind, &self.cursor, len)
        }

        fn blocking_read(&self, len: u64) -> Result<Vec<u8>, WitStreamError> {
            // Host primitive is synchronous — the "wait for a byte"
            // semantics already live on the host side of the sandwich.
            do_read(self.kind, &self.cursor, len)
        }

        fn skip(&self, len: u64) -> Result<u64, WitStreamError> {
            let bytes = do_read(self.kind, &self.cursor, len)?;
            Ok(bytes.len() as u64)
        }

        fn blocking_skip(&self, len: u64) -> Result<u64, WitStreamError> {
            let bytes = do_read(self.kind, &self.cursor, len)?;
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
        // Per-stream advance for the FileAt variant; see the same
        // field on ComponentInputStream for the rationale.
        cursor: Cell<u64>,
    }

    impl ComponentOutputStream {
        fn new(kind: StdStream) -> Self {
            Self { kind, cursor: Cell::new(0) }
        }
    }

    impl GuestOutputStream for ComponentOutputStream {
        fn check_write(&self) -> Result<u64, WitStreamError> {
            do_check_write(self.kind)
        }

        fn write(&self, contents: Vec<u8>) -> Result<(), WitStreamError> {
            do_write(self.kind, &self.cursor, &contents)
        }

        fn blocking_write_and_flush(&self, contents: Vec<u8>) -> Result<(), WitStreamError> {
            // Host stdio is unbuffered — flush is a no-op — so this is
            // just a synchronous write.
            do_write(self.kind, &self.cursor, &contents)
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
            do_write_zeroes(self.kind, &self.cursor, len)
        }

        fn blocking_write_zeroes_and_flush(&self, len: u64) -> Result<(), WitStreamError> {
            do_write_zeroes(self.kind, &self.cursor, len)
        }

        fn splice(&self, src: InputStreamBorrow<'_>, len: u64) -> Result<u64, WitStreamError> {
            let src_ref = src.get::<ComponentInputStream>();
            let bytes = do_read(src_ref.kind, &src_ref.cursor, len)?;
            let n = bytes.len();
            do_write(self.kind, &self.cursor, &bytes)?;
            Ok(n as u64)
        }

        fn blocking_splice(
            &self,
            src: InputStreamBorrow<'_>,
            len: u64,
        ) -> Result<u64, WitStreamError> {
            let src_ref = src.get::<ComponentInputStream>();
            let bytes = do_read(src_ref.kind, &src_ref.cursor, len)?;
            let n = bytes.len();
            do_write(self.kind, &self.cursor, &bytes)?;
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
            InputStream::new(ComponentInputStream::new(StdStream::Stdin))
        }

        fn stdio_output() -> FactoryOutputStream {
            OutputStream::new(ComponentOutputStream::new(StdStream::Stdout))
        }

        fn stderr_output() -> FactoryOutputStream {
            OutputStream::new(ComponentOutputStream::new(StdStream::Stderr))
        }
    }

    // -----------------------------------------------------------------
    // tegmentum:wasi-p2-io-cm/file-stream-factory — mints owning
    // input-stream / output-stream resources bound to an already-open
    // file descriptor (the u32 the host's fs-open primitive returned).
    // wasi-p2-filesystem-cm imports these to satisfy
    // `descriptor.read-via-stream` / `descriptor.write-via-stream` /
    // `descriptor.append-via-stream`.
    //
    // Offset handling:
    //   * offset == 0 → mint a `File { fd }` stream which uses
    //     `fs-read` / `fs-write` at the fd's current host-side
    //     position (position advances per read/write). This preserves
    //     the sequential-scan semantics existing callers rely on.
    //   * offset  > 0 → mint a `FileAt { fd, base: offset }` stream
    //     which uses `fs-pread` / `fs-pwrite` and tracks its own
    //     cursor. Pread/pwrite do NOT move the fd position (POSIX
    //     semantics), so concurrent positional + sequential access
    //     against the same fd don't interfere.
    //
    // Prior to the `fs-pread` / `fs-pwrite` host primitive landing,
    // this factory silently dropped the offset; callers that asked
    // for a non-zero start got a stream that read from the fd's
    // then-current position instead — hard to diagnose. The
    // upstream `descriptor.read-via-stream(offset)` shim now honours
    // the offset via the FileAt arm.
    // -----------------------------------------------------------------

    impl FileStreamFactoryGuest for Component {
        fn file_input(fd: u32, offset: u64) -> FileFactoryInputStream {
            let kind = if offset == 0 {
                StdStream::File { fd }
            } else {
                StdStream::FileAt { fd, base: offset }
            };
            InputStream::new(ComponentInputStream::new(kind))
        }

        fn file_output(fd: u32, offset: u64) -> FileFactoryOutputStream {
            let kind = if offset == 0 {
                StdStream::File { fd }
            } else {
                StdStream::FileAt { fd, base: offset }
            };
            OutputStream::new(ComponentOutputStream::new(kind))
        }
    }

    export!(Component);
}
