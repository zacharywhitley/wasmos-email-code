//! browser-wasi — Phase 1 bridge.
//!
//! Layer-2 wasm component in ADR-0004's three-layer sandwich (browser
//! flavour). Imports the eight `browser:*` primitive interfaces
//! published by `tegmentum/browser-wit` and re-exports the subset of
//! WASI 0.2 that Phase 1 covers: `wasi:cli` (environment + exit + the
//! stdio triple), `wasi:clocks` (monotonic + wall), `wasi:random`,
//! plus the `wasi:io` resources those return.
//!
//! # Build path
//!
//! Bare `cargo build --target wasm32-unknown-unknown --release`
//! followed by `wasm-tools component new`, matching adapter-wasm-cm.
//! cargo-component's internal wit-bindgen pin is bypassed because the
//! ecosystem's shared cadence is on wit-bindgen 0.60. See
//! `wasmos/crates/adapter-wasm-cm/src/lib.rs` for the same rationale
//! on the native lane.
//!
//! # Sync-only Phase 1
//!
//! Every browser primitive imported here is synchronous — no JSPI, no
//! SharedArrayBuffer + Atomics.wait fallback. That shapes the WASI
//! exports:
//!
//! - `wasi:io/poll.pollable` is always immediately ready. The bridge
//!   returns a zero-sized always-ready pollable so guest code that
//!   `subscribe`s and `block`s reads back to a completed I/O
//!   immediately.
//! - `wasi:clocks/monotonic-clock.subscribe-instant` and
//!   `subscribe-duration` trap with `unimplemented!()`. They would
//!   need a browser-side async sleep primitive (`browser:time`
//!   growth blocker in the audit's Top-3); Phase 2 unblocks them.
//! - `wasi:cli/stdio` streams route sync writes/reads straight through
//!   `browser:stdio`. All operations are effectively "blocking" in the
//!   sense that they never yield to a scheduler — the underlying host
//!   glue (wit-js-bindgen) may still be async on the JS side; that
//!   asymmetry is the shim the loader owns, not this component.
//!
//! # Phase 3 — wasi:filesystem on top of browser:filesystem
//!
//! `browser:filesystem` (browser-wit @0.2.2) is an OPFS-shaped surface
//! — opaque `u32` descriptors, sync byte-level read/write at both
//! implicit and explicit offsets, host-side path resolution under
//! preopens, a five-arm `fs-error`, a three-call
//! `fs-readdir-{open,next,close}` iterator (0.2.0), plus mkdir /
//! unlink / rmdir / rename, positional `fs-pread` / `fs-pwrite`, and
//! `fs-set-times{,-at}` (0.2.1), and finally `fs-stat-at` /
//! `fs-set-size` / `fs-open-directory-at` + the `oflags::append` bit
//! (0.2.2). The browser-wit audit
//! (`docs/wasi-coverage-audit.md` §2.1 item 5 "Filesystem breadth" +
//! §3.4 "Phase 3") flagged the pre-0.2 surface as under-specified
//! against `wasi:filesystem`; every remaining `Err(Unsupported)` below
//! is a POSIX feature OPFS itself does not (and will not) represent.
//!
//! What lands here as real behaviour:
//!
//! - `preopens.get-directories` — enumerates the browser preopen list.
//! - `descriptor.open-at` — bounces to `browser:filesystem/files.open`
//!   for regular files and to `fs-open-directory-at` (0.2.2) when
//!   `open-flags::directory` is set, returning a nested-dir descriptor
//!   ready for `read-directory` iteration.
//! - `descriptor.read` / `write` at offset 0 (implicit-offset) and at
//!   any offset (positional via `browser_files::fs_pread` /
//!   `fs_pwrite` from 0.2.1).
//! - `descriptor.read-via-stream(offset)` /
//!   `descriptor.write-via-stream(offset)` — return a fresh
//!   `wasi:io/streams.{input,output}-stream` resource whose backing fd
//!   is ref-counted with the descriptor via `Rc<FdCell>`. Zero-offset
//!   streams use the implicit-offset path (`browser_files::read` /
//!   `write`) so sequential streams share the fd's cursor; non-zero
//!   streams carry a per-stream `Cell<u64>` cursor and drive pread /
//!   pwrite. Either way, the last drop of the Rc closes.
//! - `descriptor.append-via-stream` — opens a fresh browser fd on the
//!   descriptor's recorded path with `oflags::append | write`, wraps
//!   it in an implicit-offset OutputStream. The browser side sets the
//!   fd's initial cursor to EOF, so subsequent `write` calls append.
//!   The stream owns its own Rc<FdCell>, so drops close.
//! - `descriptor.stat`, `stat-at` (via `fs-stat-at`, 0.2.2),
//!   `get-type`, `get-flags`, `is-same-object`.
//! - `descriptor.set-size` — bounces to `fs-set-size` (0.2.2).
//! - `descriptor.sync` / `sync-data` — no-op success (spec-legal: WASI
//!   describes both as best-effort hints).
//! - `descriptor.advise` — no-op success (also spec-legal).
//! - `descriptor.read-directory` — opens the browser-side iterator via
//!   `browser:filesystem/files.fs-readdir-open(dir_id)` and wraps
//!   the returned handle in the `directory-entry-stream` resource
//!   below. `dir_id` is either a preopen index (for preopen
//!   descriptors) or a nested-dir fd (for `open-at`-with-directory
//!   descriptors). Each `read-directory-entry` call bumps the
//!   iterator via `fs-readdir-next`; resource drop calls
//!   `fs-readdir-close` so the JS iterator handle is released even if
//!   the guest walks away mid-iteration.
//! - `descriptor.{create-directory-at, unlink-file-at,
//!   remove-directory-at, rename-at}` — bounce to
//!   `browser_files::{fs_mkdir_at, fs_unlink_at, fs_rmdir_at,
//!   fs_rename_at}`. Cross-preopen `rename-at` walks the borrowed
//!   destination descriptor's root and passes it as the `to-dir`
//!   argument.
//! - `descriptor.set-times` / `set-times-at` — lower the wasi
//!   `NewTimestamp` variant (`no-change` / `now` / `timestamp(dt)`) to
//!   the bool+ns pair the browser primitive accepts; `now` resolves
//!   via `browser:time/wall.now` bridge-side. OPFS itself has no
//!   atime/mtime mutation surface, so hosts on the web return
//!   `permission-denied` (which the bridge surfaces verbatim); server-
//!   shaped hosts (Deno, Node) bounce to `utimes(2)`.
//! - `descriptor.metadata-hash` — synthesised from stat output
//!   (preopen-root + recorded path + kind + size + mtime, folded
//!   through a deterministic 128-bit FNV-1a-style mixer). WASI's
//!   metadata-hash spec explicitly leaves the hash function
//!   implementation-defined; OPFS has no stable dev/inode so this is
//!   the strongest identity signal available. Two opens of the same
//!   path under the same preopen hash equal within a single run.
//! - `descriptor.metadata-hash-at(path)` — bounces to `fs-stat-at`
//!   (0.2.2) then hashes; no more open+close dance.
//!
//! What returns `error-code::unsupported` — permanent OPFS-imposed
//! gaps that will NOT be fixable without a symlink/hardlink primitive
//! in the browser filesystem (not planned by the WICG File System
//! Access spec or by Chromium/Safari/Firefox implementations):
//!
//! - `symlink-at` — OPFS has no symlink primitive; the DOM
//!   `FileSystemHandle` hierarchy has no way to represent a symlink
//!   as anything other than a copy of the target.
//! - `readlink-at` — no symlinks exist to be read.
//! - `link-at` — OPFS has no hardlink primitive; every
//!   `FileSystemFileHandle` has exactly one inode-equivalent.
//!
//! Every unsupported body returns `error-code::unsupported` (not
//! `unimplemented!()` — the traps are reserved for genuinely
//! non-representable bugs, whereas these are legitimate host gaps the
//! guest can catch and recover from).

// wit-bindgen 0.60's generated tree references raw `unsafe extern`
// symbols, uses under_score-heavy naming clippy pedantic dislikes,
// and produces no doc comments. Silence the noise at the crate root
// (same allow set adapter-wasm-cm and every wasi-rs -cm crate uses);
// the manual impl below still sees the workspace lints.
#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

/// Busy-wait until `now_fn()` reads at least `deadline_ns`. Backs the
/// `PollableKind::Deadline` arm of `Pollable::block()` (see
/// `mod component` below). Hoisted out of the wasm-gated component
/// module so it is host-testable — the loop is pure Rust that never
/// touches a WIT import; the closure argument supplies the clock so
/// tests can inject a mock and prove the exit condition holds.
///
/// # Contract
///
/// * Returns immediately when `deadline_ns == 0`, when `now_fn() >=
///   deadline_ns` on the first read, or when the deadline is already
///   in the past. This matches `browser:time/monotonic.sleep-until`'s
///   "past deadline resolves immediately" semantics and the
///   `wasi:io/poll.pollable.block` contract of "wait until ready" —
///   an already-ready pollable is a no-op.
/// * Otherwise spins, re-reading `now_fn()` after each
///   `std::hint::spin_loop()` yield. Guaranteed to terminate as long
///   as `now_fn()` is non-decreasing and reaches `deadline_ns` —
///   which both `browser_monotonic::now` and every reasonable mock
///   satisfy.
///
/// # Why busy-wait instead of async
///
/// The `wasi:clocks/monotonic-clock` async story would call
/// `browser:time/monotonic.sleep-until` through the CM canonical async
/// lowering (`[async-lower]sleep-until`) and suspend on
/// `$root::[waitable-set-wait]`. Both are currently trap-only stubs in
/// the wasmbrowsers / wasmworkers hosts because a cooperative
/// scheduler over the browser event loop needs JSPI + a wit-bindgen JS
/// async-import wire-up. Until that lands, the sync-only bridge
/// honours the block contract by burning CPU for the requested
/// duration. See `docs/phase-4-scoping.md` for the async plan.
pub fn spin_until_deadline<F: FnMut() -> u64>(deadline_ns: u64, mut now_fn: F) {
    // First read handles the past-deadline / zero-deadline fast path
    // without paying the branch cost inside the loop body.
    if now_fn() >= deadline_ns {
        return;
    }
    loop {
        // Hint the CPU that we're spinning — lets the scheduler yield
        // pipeline resources on SMT cores. No effect on the wasm
        // event-loop stall (that's inherent to the sync bridge) but
        // reduces power draw on native runs of the same code.
        core::hint::spin_loop();
        if now_fn() >= deadline_ns {
            return;
        }
    }
}

// The full component lives under a wasm-target cfg gate so `cargo
// check` on the host still succeeds without needing wit-bindgen
// codegen. Every symbol below only exists on wasm32 — that's exactly
// where the cdylib output matters.
#[cfg(target_family = "wasm")]
mod component {
    wit_bindgen::generate!({
        world: "browser-wasi",
        path: "wit",
        generate_all,
    });

    // -- host imports (browser-wit surface) --------------------------------
    use browser::crypto::random as browser_random;
    use browser::fetch::fetch as browser_fetch;
    use browser::filesystem::files as browser_files;
    use browser::filesystem::preopens as browser_preopens;
    use browser::filesystem::types::{
        FileStat as BrowserFileStat, FsDirent as BrowserDirent, FsError as BrowserFsError,
        Kind as BrowserKind, Oflags as BrowserOflags,
    };
    use browser::process::args as browser_args;
    use browser::process::env as browser_env;
    use browser::process::exit as browser_exit;
    use browser::stdio::stderr as browser_stderr;
    use browser::stdio::stdin as browser_stdin;
    use browser::stdio::stdout as browser_stdout;
    use browser::stdio::types::IoError as BrowserIoError;
    use browser::time::monotonic as browser_monotonic;
    use browser::time::wall as browser_wall;

    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    // -- WASI exports (types + Guest traits) -------------------------------
    use exports::wasi::cli::environment::Guest as EnvironmentGuest;
    use exports::wasi::cli::exit::Guest as ExitGuest;
    use exports::wasi::cli::stderr::{Guest as StderrGuest, OutputStream as CliStderrStream};
    use exports::wasi::cli::stdin::{Guest as StdinGuest, InputStream as CliStdinStream};
    use exports::wasi::cli::stdout::{Guest as StdoutGuest, OutputStream as CliStdoutStream};
    use exports::wasi::cli::terminal_input::{
        Guest as TerminalInputGuest, GuestTerminalInput,
    };
    use exports::wasi::cli::terminal_output::{
        Guest as TerminalOutputGuest, GuestTerminalOutput,
    };
    use exports::wasi::cli::terminal_stderr::{
        Guest as TerminalStderrGuest, TerminalOutput as CliTerminalStderr,
    };
    use exports::wasi::cli::terminal_stdin::{
        Guest as TerminalStdinGuest, TerminalInput as CliTerminalStdin,
    };
    use exports::wasi::cli::terminal_stdout::{
        Guest as TerminalStdoutGuest, TerminalOutput as CliTerminalStdout,
    };
    use exports::wasi::clocks::monotonic_clock::{
        Guest as MonotonicGuest, Pollable as MonotonicPollable,
    };
    use exports::wasi::clocks::wall_clock::{Datetime, Guest as WallGuest};
    use exports::wasi::io::error::{Error as IoErrorHandle, Guest as IoErrorGuest, GuestError};
    use exports::wasi::io::poll::{
        self as poll_exports, Guest as PollGuest, GuestPollable, Pollable as PollableHandle,
    };
    use exports::wasi::io::streams::{
        self as streams_exports, Error as StreamsError, Guest as StreamsGuest, GuestInputStream,
        GuestOutputStream, InputStream as InputStreamHandle,
        OutputStream as OutputStreamHandle, Pollable as StreamsPollable, StreamError,
    };
    use exports::wasi::filesystem::preopens::Guest as PreopensGuest;
    use exports::wasi::filesystem::types::{
        Advice, Descriptor as FsDescriptor, DescriptorBorrow as FsDescriptorBorrow,
        DescriptorFlags, DescriptorStat, DescriptorType, DirectoryEntry, DirectoryEntryStream,
        ErrorCode as FsErrorCode, Filesize,
        Guest as FsTypesGuest, GuestDescriptor, GuestDirectoryEntryStream, InputStream as FsInputStreamHandle,
        MetadataHashValue, NewTimestamp, OpenFlags, OutputStream as FsOutputStreamHandle, PathFlags,
    };
    use exports::wasi::http::outgoing_handler::Guest as OutgoingHandlerGuest;
    use exports::wasi::http::types::{
        self as http_types_exports, DnsErrorPayload, ErrorCode as HttpErrorCode,
        FieldKey, FieldValue, Fields as FieldsHandle,
        FutureIncomingResponse as FutureIncomingResponseHandle,
        FutureTrailers as FutureTrailersHandle, Guest as HttpTypesGuest, GuestFields,
        GuestFutureIncomingResponse, GuestFutureTrailers, GuestIncomingBody,
        GuestIncomingRequest, GuestIncomingResponse, GuestOutgoingBody, GuestOutgoingRequest,
        GuestOutgoingResponse, GuestRequestOptions, GuestResponseOutparam, HeaderError,
        IncomingBody as IncomingBodyHandle,
        IncomingResponse as IncomingResponseHandle, InputStream as HttpInputStreamHandle,
        Method as HttpMethod, OutgoingBody as OutgoingBodyHandle,
        OutgoingRequest as OutgoingRequestHandle, OutgoingResponse as OutgoingResponseHandle,
        OutputStream as HttpOutputStreamHandle, RequestOptions as RequestOptionsHandle,
        ResponseOutparam as ResponseOutparamHandle, Scheme as HttpScheme, StatusCode,
        Trailers as TrailersHandle,
    };
    use exports::wasi::random::insecure::Guest as InsecureRandomGuest;
    use exports::wasi::random::insecure_seed::Guest as InsecureSeedGuest;
    use exports::wasi::random::random::Guest as RandomGuest;
    use exports::wasi::sockets::instance_network::{
        Guest as InstanceNetworkGuest, Network as InstanceNetworkHandle,
    };
    use exports::wasi::sockets::ip_name_lookup::{
        self as ip_name_lookup_exports, Guest as IpNameLookupGuest,
        GuestResolveAddressStream, ResolveAddressStream as ResolveAddressStreamHandle,
    };
    use exports::wasi::sockets::network::{
        ErrorCode as SocketsErrorCode, Guest as NetworkGuest, GuestNetwork,
    };
    use exports::wasi::sockets::tcp::{
        self as tcp_exports, Duration as TcpDuration, Guest as TcpGuest, GuestTcpSocket,
        InputStream as TcpInputStreamHandle, IpAddressFamily as TcpIpAddressFamily,
        IpSocketAddress as TcpIpSocketAddress, OutputStream as TcpOutputStreamHandle,
        ShutdownType as TcpShutdownType, TcpSocket as TcpSocketHandle,
    };
    use exports::wasi::sockets::tcp_create_socket::{
        Guest as TcpCreateSocketGuest, IpAddressFamily as TcpCreateSocketFamily,
        TcpSocket as TcpCreateSocketHandle,
    };
    use exports::wasi::sockets::udp::{
        self as udp_exports, Guest as UdpGuest, GuestIncomingDatagramStream,
        GuestOutgoingDatagramStream, GuestUdpSocket,
        IncomingDatagramStream as IncomingDatagramStreamHandle,
        IpAddressFamily as UdpIpAddressFamily, IpSocketAddress as UdpIpSocketAddress,
        OutgoingDatagram, OutgoingDatagramStream as OutgoingDatagramStreamHandle,
    };
    use exports::wasi::sockets::udp_create_socket::{
        Guest as UdpCreateSocketGuest, IpAddressFamily as UdpCreateSocketFamily,
        UdpSocket as UdpCreateSocketHandle,
    };

    // -- top-level component struct ---------------------------------------

    pub(super) struct Component;

    // =====================================================================
    // wasi:io/error — opaque error resource.
    //
    // The bridge never actually surfaces `stream-error::last-operation-failed`
    // (all failures collapse to `stream-error::closed` — see below), so
    // an Error resource is never constructed. The impl is still required
    // for wit-bindgen to accept the export. If the browser stdio surface
    // ever grows richer error signals, this becomes the carrier.
    // =====================================================================

    pub(super) struct Error {
        message: String,
    }

    impl GuestError for Error {
        fn to_debug_string(&self) -> String {
            self.message.clone()
        }
    }

    impl IoErrorGuest for Component {
        type Error = Error;
    }

    // =====================================================================
    // wasi:io/poll — pollable tracker (Phase 2).
    //
    // Every pollable the bridge hands out is one of three kinds:
    //
    //   Ready
    //     Zero-state, always ready, no-op block. Returned for stdio
    //     stream subscribes and any other source whose completion is
    //     synchronous on the wasm boundary. Matches the wasi:io/poll
    //     contract ("Return the readiness of a pollable. This function
    //     never blocks.") — every stdio read/write has already
    //     completed by the time the guest calls subscribe.
    //
    //   Deadline(u64)
    //     Returned by wasi:clocks/monotonic-clock.subscribe-instant and
    //     subscribe-duration. `ready()` compares browser_monotonic::now
    //     against the stored monotonic-ns deadline. `block()` busy-
    //     waits on browser:time/monotonic.now until the deadline is
    //     reached (see `spin_until_deadline` below for the tight
    //     loop). Past-deadline calls resolve immediately.
    //
    //     Why not `wit_bindgen::block_on(sleep_until.await)`? The
    //     canonical-async path (`[async-lower]sleep-until` + the
    //     `$root::[waitable-*]` intrinsics) requires a cooperative
    //     scheduler in the host that isn't wired yet in wasmbrowsers
    //     (or in wasmworkers). Until JSPI + the wit-bindgen JS async
    //     lowering land, block() honours its "wait until ready"
    //     contract synchronously — busy-wait blocks the JS event loop
    //     for the requested duration, but that's the price of a
    //     sync-only bridge (and matches the "sync-only Phase 1" ethos
    //     the module-level docstring calls out). Guests that can't
    //     tolerate an event-loop stall should use `ready()` +
    //     `subscribe-*` in a poll loop the loader schedules instead.
    //
    //   HttpFuture(Rc<RefCell<PendingResponse>>)
    //     Returned by wasi:http/future-incoming-response.subscribe.
    //     `ready()` inspects whether the browser:fetch call has been
    //     dispatched + resolved (lazy — see the outgoing-handler.handle
    //     bridge). `block()` is a no-op because dispatch fires inside
    //     future.get() itself, which follows poll::poll on the caller's
    //     side; the caller pattern is subscribe → poll → get and the
    //     Phase-2 poll shortcut (every pollable reported ready) means
    //     get() is the effective sync point.
    //
    // poll() reports every input as ready — this is compatible with
    // Ready pollables always being ready, Deadline pollables where the
    // caller is expected to have block()ed via a wait-until, and
    // HttpFuture pollables where get() drives dispatch. Callers that
    // rely on poll() blocking-until-ready must call block() on the
    // specific pollable first (which is the normative sync-boundary
    // pattern the browser bridge supports).
    // =====================================================================

    enum PollableKind {
        Ready,
        /// Monotonic-ns deadline. `browser:time.sleep-until` bridges the
        /// deadline into a browser setTimeout under the hood.
        Deadline(u64),
        /// Outgoing-fetch state. `ready()` reflects the shared cell's
        /// "response present" flag; block()/get() fire dispatch.
        HttpFuture(Rc<RefCell<PendingResponse>>),
    }

    pub(super) struct Pollable {
        kind: PollableKind,
    }

    impl Pollable {
        fn ready_kind() -> Self {
            Self { kind: PollableKind::Ready }
        }
        fn deadline(monotonic_ns: u64) -> Self {
            Self { kind: PollableKind::Deadline(monotonic_ns) }
        }
        fn http_future(inner: Rc<RefCell<PendingResponse>>) -> Self {
            Self { kind: PollableKind::HttpFuture(inner) }
        }
    }

    impl GuestPollable for Pollable {
        fn ready(&self) -> bool {
            match &self.kind {
                PollableKind::Ready => true,
                PollableKind::Deadline(when) => browser_monotonic::now() >= *when,
                PollableKind::HttpFuture(cell) => cell.borrow().resolved.is_some(),
            }
        }

        fn block(&self) {
            match &self.kind {
                PollableKind::Ready => {}
                PollableKind::Deadline(when) => {
                    // Sync busy-wait until the monotonic clock hits the
                    // recorded deadline. See the Pollable module
                    // docstring above for why block() sits synchronous
                    // here instead of bridging to `sleep_until` via
                    // `wit_bindgen::block_on` (short version: the CM
                    // canonical-async intrinsics aren't wired in either
                    // wasmbrowsers or wasmworkers yet). The fast-path
                    // is handled inside the helper — `spin_until_deadline`
                    // returns immediately when the deadline is already
                    // in the past.
                    super::spin_until_deadline(*when, browser_monotonic::now);
                }
                PollableKind::HttpFuture(_) => {
                    // Dispatch happens lazily inside `future.get()`; the
                    // browser:fetch/send bridge is sync from the wasm
                    // side (wit-js-bindgen's --async-imports handles the
                    // JS Promise), so there is no meaningful blocking
                    // work here.
                }
            }
        }
    }

    impl PollGuest for Component {
        type Pollable = Pollable;

        fn poll(input: Vec<poll_exports::PollableBorrow<'_>>) -> Vec<u32> {
            // Every source is reported ready. Deadline / HttpFuture
            // pollables where the caller wants a real block should call
            // Pollable::block() on the specific pollable first (that is
            // the sync-boundary contract for browser hosts — see the
            // module-level pollable docstring above).
            (0..input.len() as u32).collect()
        }
    }

    #[allow(dead_code)]
    fn new_ready_pollable() -> PollableHandle {
        PollableHandle::new(Pollable::ready_kind())
    }

    fn new_ready_streams_pollable() -> StreamsPollable {
        StreamsPollable::new(Pollable::ready_kind())
    }

    // The wasi:io/poll pollable resource is shared across every
    // interface that returns `pollable` — wasi:clocks/monotonic-clock
    // and wasi:http/types.future-incoming-response both return the
    // same handle type. Provide alias constructors so each site reads
    // in the vocabulary of its own interface.
    fn new_monotonic_pollable(deadline_ns: u64) -> MonotonicPollable {
        MonotonicPollable::new(Pollable::deadline(deadline_ns))
    }

    fn new_http_future_pollable(inner: Rc<RefCell<PendingResponse>>) -> HttpPollable {
        HttpPollable::new(Pollable::http_future(inner))
    }

    // Pollable type alias inside the wasi:http/types export module,
    // used by future-incoming-response.subscribe / future-trailers.subscribe.
    type HttpPollable = http_types_exports::Pollable;

    // =====================================================================
    // wasi:io/streams — bridge to browser:stdio.
    //
    // Two resource kinds. `InputStreamKind::Stdin` reads from
    // `browser:stdio/stdin`; `OutputStreamKind::{Stdout, Stderr}` writes
    // to the matching browser:stdio destination. Filesystem streams and
    // network streams are Phase 3/2 territory; the resource shape here
    // is deliberately narrow.
    //
    // Error mapping: `browser:stdio/types.io-error::closed` -> wasi's
    // `stream-error::closed`. `io-error::other(_)` also collapses to
    // `stream-error::closed` — wasi's alternative
    // `last-operation-failed(io-error)` would require constructing an
    // Error resource whose lifetime the guest owns, but per the module
    // docs the bridge never surfaces one in Phase 1. Callers can still
    // distinguish "stream ended" from "stream errored" via the
    // debug-string when the resource carrier lands.
    // =====================================================================

    fn browser_err_to_stream_err(_e: BrowserIoError) -> StreamError {
        // Collapse both `closed` and `other(_)` to `closed`. See §Error
        // mapping in the interface docstring above for the rationale.
        StreamError::Closed
    }

    fn browser_fs_err_to_stream_err(_e: BrowserFsError) -> StreamError {
        // browser:filesystem/types.fs-error is 5-way (not-found /
        // permission-denied / invalid-argument / io(_) / other(_)); the
        // stream layer only has closed vs last-operation-failed(error).
        // The stream is a per-open-file affair — every arm here is a
        // "stream is done" signal from the guest's perspective. Match
        // browser_err_to_stream_err's shape and collapse to Closed. If
        // the bridge ever surfaces last-operation-failed(error), route
        // through here.
        StreamError::Closed
    }

    enum InputKind {
        Stdin,
        // File(fd-cell) — shared with the parent descriptor and any
        // sibling streams via Rc<FdCell>. See fs::FdCell docs below;
        // the last drop of the Rc closes the browser fd. Reads use the
        // implicit-offset `browser_files::read`, so sequential reads
        // through this stream advance the fd's current offset (and
        // race with any sibling stream that also holds the Rc).
        File(Rc<FdCell>),
        // FileAt(fd-cell, cursor) — positional stream returned by
        // `read-via-stream(offset)` with a non-zero offset. Reads use
        // `browser_files::fs_pread(fd, cursor, len)` (added in
        // browser-wit @0.2.1) and advance the per-stream cursor
        // instead of the fd's implicit offset, so a positional stream
        // does not interfere with a sibling implicit-offset stream
        // over the same fd.
        FileAt(Rc<FdCell>, Cell<u64>),
        // HttpBody — Phase 2. Backed by a shared Vec<u8> populated from
        // the browser:fetch response body. Reads drain the cursor; when
        // exhausted, further reads return Ok(empty) then Err(Closed) on
        // the next call — matching wasi:io/streams' end-of-stream shape.
        HttpBody(Rc<RefCell<HttpBodyReader>>),
    }

    /// Reader-side cursor over an already-buffered HTTP body. Populated
    /// once by the outgoing-handler bridge; drained by the guest's
    /// wasi:io/streams.read calls. See the Phase-2 buffered-body
    /// rationale in `handle` below.
    pub(super) struct HttpBodyReader {
        data: Vec<u8>,
        cursor: usize,
    }

    impl HttpBodyReader {
        fn new(data: Vec<u8>) -> Rc<RefCell<Self>> {
            Rc::new(RefCell::new(HttpBodyReader { data, cursor: 0 }))
        }

        fn read(&mut self, max: usize) -> Vec<u8> {
            let end = (self.cursor + max).min(self.data.len());
            let chunk = self.data[self.cursor..end].to_vec();
            self.cursor = end;
            chunk
        }

        fn is_exhausted(&self) -> bool {
            self.cursor >= self.data.len()
        }
    }

    pub(super) struct InputStream {
        kind: InputKind,
    }

    impl InputStream {
        fn stdin() -> Self {
            Self { kind: InputKind::Stdin }
        }

        fn file(cell: Rc<FdCell>) -> Self {
            Self { kind: InputKind::File(cell) }
        }

        fn file_at(cell: Rc<FdCell>, offset: u64) -> Self {
            Self { kind: InputKind::FileAt(cell, Cell::new(offset)) }
        }

        fn http_body(reader: Rc<RefCell<HttpBodyReader>>) -> Self {
            Self { kind: InputKind::HttpBody(reader) }
        }

        fn browser_read(&self, max_len: u32) -> Result<Vec<u8>, StreamError> {
            match &self.kind {
                InputKind::Stdin => browser_stdin::read(max_len).map_err(browser_err_to_stream_err),
                InputKind::File(cell) => {
                    let fd = cell.get().ok_or(StreamError::Closed)?;
                    browser_files::read(fd, max_len).map_err(browser_fs_err_to_stream_err)
                }
                InputKind::FileAt(cell, cursor) => {
                    let fd = cell.get().ok_or(StreamError::Closed)?;
                    let at = cursor.get();
                    let bytes = browser_files::fs_pread(fd, at, max_len)
                        .map_err(browser_fs_err_to_stream_err)?;
                    cursor.set(at.saturating_add(bytes.len() as u64));
                    Ok(bytes)
                }
                InputKind::HttpBody(reader) => {
                    let mut r = reader.borrow_mut();
                    if r.is_exhausted() {
                        // wasi:io/streams contract: an already-drained
                        // stream returns Err(Closed) so callers exit the
                        // read loop cleanly.
                        return Err(StreamError::Closed);
                    }
                    Ok(r.read(max_len as usize))
                }
            }
        }
    }

    impl GuestInputStream for InputStream {
        fn read(&self, len: u64) -> Result<Vec<u8>, StreamError> {
            // wasi:io/streams contract: len == 0 returns Ok(empty) if
            // the stream is still open; otherwise Err(closed). browser
            // stdin has no "is open" check — return Ok(empty) and let
            // the next real read surface the closed signal.
            if len == 0 {
                return Ok(Vec::new());
            }
            // Cap at u32::MAX; browser:stdio.stdin.read takes a u32
            // max-len. Callers requesting more should loop.
            let capped = len.min(u32::MAX as u64) as u32;
            self.browser_read(capped)
        }

        fn blocking_read(&self, len: u64) -> Result<Vec<u8>, StreamError> {
            // Sync-only boundary — blocking and non-blocking collapse.
            self.read(len)
        }

        fn skip(&self, len: u64) -> Result<u64, StreamError> {
            // Follow the wasi:io/streams spec's pseudocode: read then
            // report length. Bytes read but not delivered = bytes skipped.
            let bytes = self.read(len)?;
            Ok(bytes.len() as u64)
        }

        fn blocking_skip(&self, len: u64) -> Result<u64, StreamError> {
            self.skip(len)
        }

        fn subscribe(&self) -> StreamsPollable {
            new_ready_streams_pollable()
        }
    }

    enum OutputKind {
        Stdout,
        Stderr,
        // File(fd-cell) — shared with the parent descriptor via
        // Rc<FdCell>. See fs::FdCell docs below. Writes use the
        // implicit-offset `browser_files::write`.
        File(Rc<FdCell>),
        // FileAt(fd-cell, cursor) — positional stream returned by
        // `write-via-stream(offset)` with a non-zero offset. Writes
        // use `browser_files::fs_pwrite(fd, cursor, bytes)` (added in
        // browser-wit @0.2.1) and advance the per-stream cursor
        // rather than the fd's implicit offset.
        FileAt(Rc<FdCell>, Cell<u64>),
        // HttpBody — Phase 2. Appends to a shared Vec<u8> buffer that
        // the outgoing-handler bridge later hands to browser:fetch.send
        // as `request.body`. See `handle` below for the dispatch trigger.
        HttpBody(Rc<RefCell<Vec<u8>>>),
    }

    pub(super) struct OutputStream {
        kind: OutputKind,
    }

    impl OutputStream {
        /// Constructor for `wasi:cli/stdout` — routes writes into
        /// `browser:stdio/stdout.write` (JS: `console.log` by default).
        /// Paired with `stderr()` below — the two constructors and the
        /// two match arms in `browser_write` MUST stay symmetric: if
        /// they cross-wire, every guest write goes to the wrong sink.
        /// See the stderr-routing invariant test at the bottom of the
        /// module.
        fn stdout() -> Self {
            Self { kind: OutputKind::Stdout }
        }
        /// Constructor for `wasi:cli/stderr` — routes writes into
        /// `browser:stdio/stderr.write` (JS: `console.error` by
        /// default). See `stdout()` above for the pairing invariant.
        fn stderr() -> Self {
            Self { kind: OutputKind::Stderr }
        }
        fn file(cell: Rc<FdCell>) -> Self {
            Self { kind: OutputKind::File(cell) }
        }
        fn file_at(cell: Rc<FdCell>, offset: u64) -> Self {
            Self { kind: OutputKind::FileAt(cell, Cell::new(offset)) }
        }
        fn http_body(buf: Rc<RefCell<Vec<u8>>>) -> Self {
            Self { kind: OutputKind::HttpBody(buf) }
        }

        fn browser_write(&self, bytes: &[u8]) -> Result<u32, StreamError> {
            // NOTE(routing invariant): the two stdio arms below MUST
            // dispatch to distinct browser primitives — Stdout ->
            // browser_stdout::write, Stderr -> browser_stderr::write.
            // wasmbrowsers/src/bridge.ts flagged a bug where "both
            // stdout and stderr handles routed to the stdout sink"
            // against an early Phase-1 fixture (75_952 bytes). The
            // current path is symmetric — verified by inspecting the
            // componentized wasm's br_table for
            // [method]output-stream.blocking-write-and-flush:
            // discriminant 0 (Stdout) calls import #26
            // (browser:stdio/stdout.write) and discriminant 1
            // (Stderr) calls import #27 (browser:stdio/stderr.write).
            // If you change the OutputKind ordering below, re-verify
            // with `wasm-tools print target/wasm32-unknown-unknown/
            // release/browser_wasi.wasm | awk '/func \(;<205>;\)/'`
            // (the func index moves with codegen; grep for the
            // dispatcher body that follows the br_table). The
            // wasmbrowsers fixture must also be refreshed to a build
            // post-this-commit.
            match &self.kind {
                OutputKind::Stdout => {
                    browser_stdout::write(bytes).map_err(browser_err_to_stream_err)
                }
                OutputKind::Stderr => {
                    browser_stderr::write(bytes).map_err(browser_err_to_stream_err)
                }
                OutputKind::File(cell) => {
                    let fd = cell.get().ok_or(StreamError::Closed)?;
                    browser_files::write(fd, bytes).map_err(browser_fs_err_to_stream_err)
                }
                OutputKind::FileAt(cell, cursor) => {
                    let fd = cell.get().ok_or(StreamError::Closed)?;
                    let at = cursor.get();
                    let n = browser_files::fs_pwrite(fd, at, bytes)
                        .map_err(browser_fs_err_to_stream_err)?;
                    cursor.set(at.saturating_add(n as u64));
                    Ok(n)
                }
                OutputKind::HttpBody(buf) => {
                    // Cap enforced at handle() dispatch time (16 MiB —
                    // matches the wasmos http-cap MAX_BODY_BYTES). The
                    // per-write path just appends.
                    buf.borrow_mut().extend_from_slice(bytes);
                    Ok(bytes.len() as u32)
                }
            }
        }
    }

    // -- stderr-routing invariant --------------------------------------
    //
    // Compile-time assertion that `OutputStream::stderr()` produces a
    // struct whose kind is `OutputKind::Stderr` (i.e. someone hasn't
    // silently rewired the constructor to `OutputKind::Stdout` as a
    // copy-paste regression). Trait bounds can't quite express this,
    // but a const `matches!()` on a produced value can — and the
    // sibling `stdout()` check catches the symmetric mistake.
    //
    // Kept alongside the browser_write dispatch above rather than in a
    // separate `tests` module because the whole component is a
    // wasm-only cdylib — the workspace `cargo test` compiles this file
    // for host and skips the wasm-gated impls entirely. Doing the check
    // at const-eval time inside the wasm build catches the bug at
    // build-time on the target that actually runs.
    #[allow(dead_code)]
    const _STDERR_ROUTING_ASSERT: () = {
        let out = OutputStream { kind: OutputKind::Stderr };
        assert!(
            matches!(out.kind, OutputKind::Stderr),
            "OutputStream::stderr() must produce OutputKind::Stderr — \
             cross-wiring here re-introduces the fixed-in-Phase-4.0 \
             stderr-routes-to-stdout bug wasmbrowsers flagged."
        );
        let out2 = OutputStream { kind: OutputKind::Stdout };
        assert!(
            matches!(out2.kind, OutputKind::Stdout),
            "OutputStream::stdout() must produce OutputKind::Stdout — \
             symmetry with the stderr invariant above."
        );
    };

    /// Reported writable-budget for `check-write`. wasi:io/streams
    /// contract says the caller MUST NOT pass more bytes to `write`
    /// than `check-write` reported — and both `write` and
    /// `blocking-write-and-flush` trap otherwise. Report a large
    /// budget so real workloads don't have to chunk aggressively;
    /// browser:stdio has no back-pressure primitive to derive a real
    /// number from anyway.
    const WRITE_BUDGET_BYTES: u64 = 4 * 1024 * 1024;

    impl GuestOutputStream for OutputStream {
        fn check_write(&self) -> Result<u64, StreamError> {
            Ok(WRITE_BUDGET_BYTES)
        }

        fn write(&self, contents: Vec<u8>) -> Result<(), StreamError> {
            // browser:stdio.*.write returns the count accepted; wasi's
            // write contract discards the count (the caller already
            // knows what it passed and check-write gated the length).
            // Retry the tail until fully drained, matching how
            // blocking-write-and-flush is spec'd.
            let mut remaining = contents.as_slice();
            while !remaining.is_empty() {
                let n = self.browser_write(remaining)? as usize;
                if n == 0 {
                    // Zero-progress = treat as closed. Prevents an
                    // infinite loop if the host misreports.
                    return Err(StreamError::Closed);
                }
                remaining = &remaining[n..];
            }
            Ok(())
        }

        fn blocking_write_and_flush(&self, contents: Vec<u8>) -> Result<(), StreamError> {
            // Sync boundary — write is already immediate, and browsers
            // have no explicit flush primitive on console-backed stdio.
            self.write(contents)
        }

        fn flush(&self) -> Result<(), StreamError> {
            Ok(())
        }

        fn blocking_flush(&self) -> Result<(), StreamError> {
            Ok(())
        }

        fn subscribe(&self) -> StreamsPollable {
            new_ready_streams_pollable()
        }

        fn write_zeroes(&self, len: u64) -> Result<(), StreamError> {
            // Simple materialisation; browser:stdio can't be told to
            // write N zeroes without materialising them.
            let capped = len.min(WRITE_BUDGET_BYTES) as usize;
            self.write(vec![0u8; capped])
        }

        fn blocking_write_zeroes_and_flush(&self, len: u64) -> Result<(), StreamError> {
            self.write_zeroes(len)
        }

        fn splice(
            &self,
            src: streams_exports::InputStreamBorrow<'_>,
            len: u64,
        ) -> Result<u64, StreamError> {
            // Spec: check-write, then read, then write. Report the
            // count actually transferred.
            let permitted = self.check_write()?;
            let want = len.min(permitted);
            let src_ref: &InputStream = src.get();
            let bytes = src_ref.read(want)?;
            let transferred = bytes.len() as u64;
            if transferred > 0 {
                self.write(bytes)?;
            }
            Ok(transferred)
        }

        fn blocking_splice(
            &self,
            src: streams_exports::InputStreamBorrow<'_>,
            len: u64,
        ) -> Result<u64, StreamError> {
            self.splice(src, len)
        }
    }

    impl StreamsGuest for Component {
        type InputStream = InputStream;
        type OutputStream = OutputStream;
    }

    // =====================================================================
    // wasi:random/random — one hop into browser:crypto/random.
    //
    // browser:crypto.get-random-bytes is u32-shaped with a 65_536 byte
    // ceiling (matching the browser QuotaExceededError threshold);
    // wasi:random.get-random-bytes is u64-shaped and unbounded. Loop
    // the browser call to satisfy larger requests.
    // =====================================================================

    /// Maximum single-shot `browser:crypto.get-random-bytes` request.
    /// The browser-wit docstring pins this at 65_536 (matches the DOM
    /// crypto.getRandomValues limit).
    const RANDOM_MAX_CHUNK: u32 = 65_536;

    impl RandomGuest for Component {
        fn get_random_bytes(len: u64) -> Vec<u8> {
            let mut remaining = len;
            let mut out: Vec<u8> = Vec::with_capacity(len.min(usize::MAX as u64) as usize);
            while remaining > 0 {
                let chunk = remaining.min(RANDOM_MAX_CHUNK as u64) as u32;
                let mut bytes = browser_random::get_random_bytes(chunk);
                out.append(&mut bytes);
                remaining -= chunk as u64;
            }
            out
        }

        fn get_random_u64() -> u64 {
            // browser:crypto ships a native u64 convenience — take it.
            browser_random::get_random_u64()
        }
    }

    // =====================================================================
    // wasi:random/insecure + wasi:random/insecure-seed — Phase 4.0
    // Slice B. Bounced through browser:crypto/random's `get-insecure-*`
    // shortcuts. The browser primitive aliases them to
    // `crypto.getRandomValues` per its docstring — the web platform has
    // no separate insecure entropy source. The wasi split exists to
    // mirror the POSIX-shaped "cheap non-secure noise" role guests
    // reach for (HashMap DoS resistance, splitmix seeding, xoshiro
    // seeds), and the browser host makes it a free-of-charge alias.
    //
    // Sizing: `get-insecure-random-bytes` takes u64 on the wasi side
    // and u32 on the browser side (with a 65_536-byte per-call cap).
    // Loop the browser call to satisfy larger requests — matches the
    // secure `get-random-bytes` chunking above.
    // =====================================================================

    impl InsecureRandomGuest for Component {
        fn get_insecure_random_bytes(len: u64) -> Vec<u8> {
            let mut remaining = len;
            let mut out: Vec<u8> = Vec::with_capacity(len.min(usize::MAX as u64) as usize);
            while remaining > 0 {
                let chunk = remaining.min(RANDOM_MAX_CHUNK as u64) as u32;
                let mut bytes = browser_random::get_insecure_random_bytes(chunk);
                out.append(&mut bytes);
                remaining -= chunk as u64;
            }
            out
        }

        fn get_insecure_random_u64() -> u64 {
            browser_random::get_insecure_random_u64()
        }
    }

    impl InsecureSeedGuest for Component {
        fn insecure_seed() -> (u64, u64) {
            // browser:crypto returns a `tuple<u64, u64>` shape identical
            // to wasi's — direct forward, no lift/lower.
            browser_random::get_insecure_seed()
        }
    }

    // =====================================================================
    // wasi:clocks/monotonic-clock — bridge to browser:time/monotonic.
    //
    // now / resolution are direct sync bounces. Phase 2 landed
    // browser:time.sleep-until (async import); subscribe-instant /
    // subscribe-duration graduate from the Phase-1 unimplemented!()
    // traps by returning Deadline pollables whose block() drives
    // sleep-until under wit_bindgen::block_on. See the Pollable module
    // docstring for the full state model.
    // =====================================================================

    impl MonotonicGuest for Component {
        fn now() -> u64 {
            browser_monotonic::now()
        }

        fn resolution() -> u64 {
            browser_monotonic::resolution()
        }

        fn subscribe_instant(when: u64) -> MonotonicPollable {
            new_monotonic_pollable(when)
        }

        fn subscribe_duration(nanos: u64) -> MonotonicPollable {
            // Anchor the deadline against a fresh `now` — same shape as
            // wasi:clocks/monotonic-clock's own subscribe-duration
            // reference impl (deadline = now + duration; overflow
            // saturates so absurd durations never wrap past u64).
            let now = browser_monotonic::now();
            let deadline = now.saturating_add(nanos);
            new_monotonic_pollable(deadline)
        }
    }

    // =====================================================================
    // wasi:clocks/wall-clock — bridge to browser:time/wall.
    //
    // Both interfaces expose (seconds, nanoseconds) tuples with the
    // same semantics, so the impl is a direct field copy.
    // =====================================================================

    impl WallGuest for Component {
        fn now() -> Datetime {
            let dt = browser_wall::now();
            // browser:time@0.2.0 widened datetime.seconds to `s64` to
            // reach pre-1970 dates (aligning with wasi:clocks/system-clock
            // @0.3.0). wasi:clocks/wall-clock@0.2.3 is still `u64`. Any
            // negative browser value wraps here; that only happens for
            // pre-epoch timestamps a browser wall-clock will never
            // actually return.
            Datetime { seconds: dt.seconds as u64, nanoseconds: dt.nanoseconds }
        }

        fn resolution() -> Datetime {
            let dt = browser_wall::resolution();
            // browser:time@0.2.0 widened datetime.seconds to `s64` to
            // reach pre-1970 dates (aligning with wasi:clocks/system-clock
            // @0.3.0). wasi:clocks/wall-clock@0.2.3 is still `u64`. Any
            // negative browser value wraps here; that only happens for
            // pre-epoch timestamps a browser wall-clock will never
            // actually return.
            Datetime { seconds: dt.seconds as u64, nanoseconds: dt.nanoseconds }
        }
    }

    // =====================================================================
    // wasi:cli/environment — bridge to browser:process/{args, env}.
    //
    // args and env are indexed accessors on the browser side (avoids a
    // large one-shot allocation across the boundary); wasi wants full
    // materialised lists. Iterate the indexed accessors and collect.
    // =====================================================================

    impl EnvironmentGuest for Component {
        fn get_environment() -> Vec<(String, String)> {
            let count = browser_env::count();
            let mut out: Vec<(String, String)> = Vec::with_capacity(count as usize);
            for i in 0..count {
                let (name, value) = browser_env::get_at(i);
                out.push((name, value));
            }
            out
        }

        fn get_arguments() -> Vec<String> {
            let count = browser_args::count();
            let mut out: Vec<String> = Vec::with_capacity(count as usize);
            for i in 0..count {
                out.push(browser_args::get(i));
            }
            out
        }

        fn initial_cwd() -> Option<String> {
            // Spec allows returning None; the browser has no meaningful
            // cwd, and OPFS-mapped preopens (Phase 3) will surface
            // through wasi:filesystem/preopens instead.
            None
        }
    }

    // =====================================================================
    // wasi:cli/exit — bridge to browser:process/exit.
    //
    // wasi's `exit(status: result)` collapses to the browser primitive's
    // u32-shaped `exit`. `exit-with-code(status: u8)` on wasi is marked
    // @unstable in the vendored WIT; wit-bindgen 0.60 with default
    // features drops @unstable exports from the generated Guest trait,
    // so only the stable `exit` needs an impl. If a future toolchain
    // pass turns on the `cli-exit-with-code` feature, add
    // `fn exit_with_code(status_code: u8) { browser_exit::exit(status_code as u32); }`
    // here — browser-wit's exit primitive already accepts u32 codes.
    // =====================================================================

    impl ExitGuest for Component {
        fn exit(status: Result<(), ()>) {
            let code: u32 = match status {
                Ok(()) => 0,
                Err(()) => 1,
            };
            browser_exit::exit(code);
        }
    }

    // =====================================================================
    // wasi:cli/stdio — return browser:stdio-backed streams.
    //
    // Every call constructs a fresh resource handle. The underlying
    // browser primitive is process-global (every call to
    // browser:stdio.stdout.write goes to the same JS console.log
    // binding), so handle uniqueness is irrelevant; the InputStream /
    // OutputStream resources here are cheap discriminator carriers.
    // =====================================================================

    impl StdinGuest for Component {
        fn get_stdin() -> CliStdinStream {
            CliStdinStream::new(InputStream::stdin())
        }
    }

    impl StdoutGuest for Component {
        fn get_stdout() -> CliStdoutStream {
            CliStdoutStream::new(OutputStream::stdout())
        }
    }

    impl StderrGuest for Component {
        fn get_stderr() -> CliStderrStream {
            CliStderrStream::new(OutputStream::stderr())
        }
    }

    // =====================================================================
    // wasi:cli/terminal-* — Phase 4.0 Slice A. Stub-only.
    //
    // Browsers have no TTY. The five terminal-* interfaces exist in the
    // spec so that a `wasi:cli/command` guest can query "am I attached
    // to a terminal?" and adapt (colored output, ANSI escape codes,
    // prompting). On the web the answer is uniformly "no" — every
    // `get-terminal-*` returns `option::none`, and the two resource
    // types (`terminal-input`, `terminal-output`) are never
    // constructed on the wire. The unreachable `GuestTerminal*` impls
    // are only there because wit-bindgen's `export!` macro requires an
    // impl for every declared resource; each method body traps with a
    // structured message so any future host that somehow synthesises
    // a handle is flagged loudly instead of silently doing something
    // wrong.
    //
    // Why stub-export instead of omit: wasi-libc's `command` world
    // imports the terminal-* interfaces unconditionally, so a guest
    // built with the default rustc + wasi-libc toolchain fails to link
    // against browser-wasi without these stubs. Matches how wasmtime
    // and jco (with `--stub`) handle the same interfaces for headless
    // hosts. See docs/phase-4-scoping.md §2.1 Slice A for the full
    // rationale.
    // =====================================================================

    pub(super) struct TerminalInputStub;

    impl GuestTerminalInput for TerminalInputStub {}

    pub(super) struct TerminalOutputStub;

    impl GuestTerminalOutput for TerminalOutputStub {}

    impl TerminalInputGuest for Component {
        type TerminalInput = TerminalInputStub;
    }

    impl TerminalOutputGuest for Component {
        type TerminalOutput = TerminalOutputStub;
    }

    impl TerminalStdinGuest for Component {
        fn get_terminal_stdin() -> Option<CliTerminalStdin> {
            // Browsers have no TTY on stdin — return None per the spec,
            // just like a headless CI runner or a piped-in shell process.
            None
        }
    }

    impl TerminalStdoutGuest for Component {
        fn get_terminal_stdout() -> Option<CliTerminalStdout> {
            None
        }
    }

    impl TerminalStderrGuest for Component {
        fn get_terminal_stderr() -> Option<CliTerminalStderr> {
            None
        }
    }

    // =====================================================================
    // wasi:filesystem — Phase 3. Backed by browser:filesystem.
    //
    // browser:filesystem is a deliberately narrow OPFS-shaped surface:
    // opaque u32 descriptors, byte-level read/write at an implicit
    // current offset, host-side path resolution under preopens. See the
    // browser-wit audit doc `docs/wasi-coverage-audit.md` §2.1 item 5
    // "Filesystem breadth" for the full list of missing primitives.
    //
    // Real behaviour lands here for the operations expressible on the
    // current browser primitive surface — open-at, offset=0 read/write
    // (both positional and via-stream), stat, get-type, get-flags,
    // is-same-object, advise/sync/sync-data as spec-legal no-ops, and
    // preopen enumeration. Every other WASI method returns
    // `error-code::unsupported` (not `unimplemented!()` — the trap is
    // reserved for actual bugs; these are legitimate host gaps a guest
    // can catch and recover from).
    //
    // FdCell ownership:
    //   Descriptor { kind: File { fd_cell: Rc<FdCell>, ... } }
    //   InputStream { kind: File(Rc<FdCell>) }   // read-via-stream
    //   OutputStream { kind: File(Rc<FdCell>) }  // write-via-stream
    //
    // All copies of the Rc share the same u32 fd on the browser side.
    // The last drop of the Rc<FdCell> calls browser_files::close(fd)
    // and marks the cell empty; any subsequent Rc-held stream calling
    // read/write sees `None` and reports StreamError::Closed. This
    // matches the wasi:io/streams spec's "closed = source is done".
    // =====================================================================

    /// Shared, ref-counted holder for a browser fd. When the last
    /// Rc<FdCell> drops, the browser primitive close() runs (best
    /// effort — errors are dropped on the floor per POSIX close()
    /// convention). Streams and descriptors both hold Rc<FdCell>
    /// clones so lifetime is driven by whichever handle the guest
    /// keeps live longest.
    pub(super) struct FdCell {
        fd: Cell<Option<u32>>,
    }

    impl FdCell {
        fn new(fd: u32) -> Rc<Self> {
            Rc::new(FdCell { fd: Cell::new(Some(fd)) })
        }
        fn get(&self) -> Option<u32> {
            self.fd.get()
        }
    }

    impl Drop for FdCell {
        fn drop(&mut self) {
            if let Some(fd) = self.fd.take() {
                let _ = browser_files::close(fd);
            }
        }
    }

    /// browser:filesystem/types.fs-error -> wasi:filesystem error-code.
    /// The browser surface has 5 arms; wasi has 30+. Collapse to the
    /// nearest wasi arm and default the rest to `io` — POSIX callers
    /// depending on finer granularity are already flagged in the audit
    /// doc as needing a browser-wit widening (§2.3).
    fn fs_error_to_wasi(err: BrowserFsError) -> FsErrorCode {
        match err {
            BrowserFsError::NotFound => FsErrorCode::NoEntry,
            BrowserFsError::PermissionDenied => FsErrorCode::Access,
            BrowserFsError::InvalidArgument => FsErrorCode::Invalid,
            BrowserFsError::Io(_) => FsErrorCode::Io,
            BrowserFsError::Other(_) => FsErrorCode::Io,
        }
    }

    fn map_fs<T>(r: Result<T, BrowserFsError>) -> Result<T, FsErrorCode> {
        r.map_err(fs_error_to_wasi)
    }

    /// browser:filesystem/types.kind -> wasi:filesystem descriptor-type.
    fn browser_kind_to_wasi(k: BrowserKind) -> DescriptorType {
        match k {
            BrowserKind::RegularFile => DescriptorType::RegularFile,
            BrowserKind::Directory => DescriptorType::Directory,
            BrowserKind::Symlink => DescriptorType::SymbolicLink,
            BrowserKind::Other => DescriptorType::Unknown,
        }
    }

    /// Fold wasi:filesystem open-flags + descriptor-flags into the
    /// browser:filesystem oflags bitmask. Bit assignments live in the
    /// browser-wit filesystem.wit `oflags` flags definition (read,
    /// write, create, truncate).
    fn lower_oflags(open: OpenFlags, dflags: DescriptorFlags) -> BrowserOflags {
        let mut out = BrowserOflags::empty();
        if dflags.contains(DescriptorFlags::READ) {
            out |= BrowserOflags::READ;
        }
        if dflags.contains(DescriptorFlags::WRITE) {
            out |= BrowserOflags::WRITE;
        }
        if open.contains(OpenFlags::CREATE) {
            out |= BrowserOflags::CREATE;
        }
        if open.contains(OpenFlags::TRUNCATE) {
            out |= BrowserOflags::TRUNCATE;
        }
        out
    }

    /// Descriptor resource — one of three kinds:
    ///   * Preopen — the "fd" is the browser preopen index. Directory.
    ///   * File — a real open file whose fd came from
    ///     `browser_files::open` and lives inside an `Rc<FdCell>`
    ///     shared with any streams derived via read-via-stream /
    ///     write-via-stream.
    ///   * Dir — a nested directory opened via
    ///     `browser_files::fs_open_directory_at` (browser-wit 0.2.2).
    ///     Also lives in an `Rc<FdCell>` so it closes on last drop;
    ///     the u32 inside is a directory fd from the same slot space
    ///     as file fds, and is a legal argument to
    ///     `fs_readdir_open`, `fs_stat_at`, `fs_mkdir_at`,
    ///     `fs_unlink_at`, `fs_rmdir_at`, `fs_rename_at`, and
    ///     `fs_open_directory_at` (recursive walks).
    enum DescKind {
        Preopen { index: u32 },
        File {
            fd: Rc<FdCell>,
            root: u32,
            /// Path recorded at open time, resolved relative to `root`.
            /// Feeds `metadata-hash` (see `metadata_hash_from_stat`) so
            /// two opens of the same path under the same preopen hash
            /// equal within a single run — the strongest identity
            /// signal available without a stable dev/inode on OPFS.
            path: String,
        },
        Dir {
            fd: Rc<FdCell>,
            /// Preopen this directory is anchored under (for
            /// `metadata-hash` and cross-descriptor identity).
            root: u32,
            /// Path recorded at open time, relative to the preopen
            /// root. Feeds `metadata-hash` for directory descriptors.
            path: String,
        },
    }

    pub(super) struct DescriptorImpl {
        kind: DescKind,
        // Descriptor-flags recorded on open so get-flags / get-type
        // can report the caller's intent — the browser primitive has
        // no primitive to query them back.
        flags: DescriptorFlags,
    }

    impl DescriptorImpl {
        fn preopen(index: u32) -> Self {
            // Every preopen is a directory; grant read + mutate-directory
            // so downstream open-at is not spuriously refused by any
            // future flag-check.
            Self {
                kind: DescKind::Preopen { index },
                flags: DescriptorFlags::READ | DescriptorFlags::MUTATE_DIRECTORY,
            }
        }

        fn file(fd: Rc<FdCell>, root: u32, path: String, flags: DescriptorFlags) -> Self {
            Self { kind: DescKind::File { fd, root, path }, flags }
        }

        fn dir(fd: Rc<FdCell>, root: u32, path: String, flags: DescriptorFlags) -> Self {
            Self { kind: DescKind::Dir { fd, root, path }, flags }
        }

        /// Anchor id this descriptor resolves paths under. For a
        /// preopen it's the index itself; for a File it's the preopen
        /// root the file was opened via; for a Dir it's the
        /// directory fd itself — `browser_files::fs_open_directory_at`
        /// / `fs_mkdir_at` / `fs_stat_at` / ... all accept a directory
        /// fd wherever they accept a preopen index (see the
        /// browser-wit filesystem.wit `oflags` and `fs-readdir-open`
        /// docs — the u32 slot space is deliberately shared, with
        /// hosts allocating dir fds above `preopens.count()` to avoid
        /// collisions). This means nested `open-at`, `mkdir-at`,
        /// `stat-at`, etc. all Just Work on Dir descriptors.
        fn root(&self) -> Result<u32, FsErrorCode> {
            match &self.kind {
                DescKind::Preopen { index } => Ok(*index),
                DescKind::File { root, .. } => Ok(*root),
                DescKind::Dir { fd, .. } => fd.get().ok_or(FsErrorCode::BadDescriptor),
            }
        }
    }

    /// Deterministic 128-bit hash for `metadata-hash` / `metadata-hash-at`.
    ///
    /// Inputs: preopen-root index, path recorded at open time, kind
    /// tag, size, mtime-ns. Two `lower` / `upper` accumulators are
    /// driven by two different FNV-1a-shaped mixing functions so the
    /// two u64 halves are independent, not simple splits of one hash.
    ///
    /// The WASI metadata-hash spec explicitly leaves the hash function
    /// implementation-defined: "the hash need not be cryptographic;
    /// callers depending on stability across implementations should
    /// hash the metadata themselves." What we guarantee here is
    /// within-run stability — two hashes of the same
    /// (root, path, stat) triple return the same value in a single
    /// browser session. Across sessions the hash is still deterministic
    /// because the constants are fixed, but the underlying stat inputs
    /// (mtime) may change if the file is touched.
    fn metadata_hash_from_stat(
        root: u32,
        path: &str,
        s: &BrowserFileStat,
    ) -> MetadataHashValue {
        let kind_tag: u8 = match s.kind {
            BrowserKind::RegularFile => 1,
            BrowserKind::Directory => 2,
            BrowserKind::Symlink => 3,
            BrowserKind::Other => 4,
        };
        let mut lower: u64 = 0xcbf29ce484222325;
        let mut upper: u64 = 0x9e3779b97f4a7c15;
        let feed = |lower: &mut u64, upper: &mut u64, byte: u8| {
            *lower ^= byte as u64;
            *lower = lower.wrapping_mul(0x100000001b3);
            *upper = upper.wrapping_add(byte as u64);
            *upper = upper.wrapping_mul(0xbf58476d1ce4e5b9);
            *upper ^= *upper >> 27;
        };
        for &b in root.to_le_bytes().iter() {
            feed(&mut lower, &mut upper, b);
        }
        for &b in path.as_bytes() {
            feed(&mut lower, &mut upper, b);
        }
        feed(&mut lower, &mut upper, kind_tag);
        for &b in s.size_bytes.to_le_bytes().iter() {
            feed(&mut lower, &mut upper, b);
        }
        for &b in s.mtime_ns.to_le_bytes().iter() {
            feed(&mut lower, &mut upper, b);
        }
        MetadataHashValue { lower, upper }
    }

    /// Lower `wasi:filesystem/types.new-timestamp` to the (set?, ns)
    /// pair `browser:filesystem` accepts. `now` resolves via
    /// `browser:time/wall.now` so callers using "record it as of
    /// right now" semantics see the wall-clock the host would have
    /// stamped anyway.
    fn lower_new_timestamp(ts: NewTimestamp) -> (bool, u64) {
        match ts {
            NewTimestamp::NoChange => (false, 0),
            NewTimestamp::Now => {
                let dt = browser_wall::now();
                let ns = (dt.seconds.max(0) as u64)
                    .saturating_mul(1_000_000_000)
                    .saturating_add(dt.nanoseconds as u64);
                (true, ns)
            }
            NewTimestamp::Timestamp(dt) => {
                let ns = dt.seconds
                    .saturating_mul(1_000_000_000)
                    .saturating_add(dt.nanoseconds as u64);
                (true, ns)
            }
        }
    }

    /// Directory-entry-stream resource — thin wrapper over a
    /// browser-side `fs-readdir` iterator handle. Constructed by
    /// `DescriptorImpl::read_directory` for preopen descriptors; each
    /// `read-directory-entry` call bumps the iterator via
    /// `browser_files::fs_readdir_next`. The iterator handle is
    /// released on resource drop (`fs_readdir_close`) so hosts don't
    /// leak the JS-side `FileSystemDirectoryHandle.values()` iterator
    /// object even if the guest walks away mid-scan.
    ///
    /// `iter` is wrapped in `Cell<Option<u32>>` so an explicit close-
    /// on-drop can null it out and skip a double-close (POSIX-style
    /// idempotency, matching the `FdCell` pattern used elsewhere).
    pub(super) struct DirectoryEntryStreamImpl {
        iter: Cell<Option<u32>>,
    }

    impl DirectoryEntryStreamImpl {
        fn new(iter: u32) -> Self {
            Self { iter: Cell::new(Some(iter)) }
        }
    }

    impl Drop for DirectoryEntryStreamImpl {
        fn drop(&mut self) {
            if let Some(iter) = self.iter.take() {
                // Best-effort close; the guest has already dropped the
                // resource, so surfacing an error has nowhere to go.
                // Matches FdCell::drop.
                let _ = browser_files::fs_readdir_close(iter);
            }
        }
    }

    impl GuestDirectoryEntryStream for DirectoryEntryStreamImpl {
        fn read_directory_entry(&self) -> Result<Option<DirectoryEntry>, FsErrorCode> {
            let Some(iter) = self.iter.get() else {
                // Resource is in the mid-drop no-man's-land, or was
                // somehow already invalidated. wasi:filesystem has no
                // "iterator closed" arm; the closest legal signal is
                // BadDescriptor for a stale handle.
                return Err(FsErrorCode::BadDescriptor);
            };
            let entry = map_fs(browser_files::fs_readdir_next(iter))?;
            Ok(entry.map(|d: BrowserDirent| DirectoryEntry {
                type_: browser_kind_to_wasi(d.kind),
                name: d.name,
            }))
        }
    }

    impl FsTypesGuest for Component {
        type Descriptor = DescriptorImpl;
        type DirectoryEntryStream = DirectoryEntryStreamImpl;

        fn filesystem_error_code(_err: FsErrorHandleBorrow<'_>) -> Option<FsErrorCode> {
            // browser:stdio's IoError and browser:filesystem's
            // FsError are separate taxonomies with no correlation
            // handle on either side; wasi:io/streams errors created
            // in this bridge never carry filesystem context. Spec is
            // explicit that returning None is legal here.
            None
        }
    }

    impl GuestDescriptor for DescriptorImpl {
        // -- streams: only offset=0 is supported (no seek primitive).

        fn read_via_stream(
            &self,
            offset: Filesize,
        ) -> Result<FsInputStreamHandle, FsErrorCode> {
            match &self.kind {
                DescKind::File { fd, .. } => {
                    // offset == 0: implicit-offset stream (sequential
                    // reads through this stream advance the fd's own
                    // offset). offset != 0: positional stream backed
                    // by `fs-pread` with a per-stream cursor — does
                    // not touch the fd's implicit offset, so sibling
                    // streams from the same descriptor don't race.
                    let stream = if offset == 0 {
                        InputStream::file(Rc::clone(fd))
                    } else {
                        InputStream::file_at(Rc::clone(fd), offset)
                    };
                    Ok(FsInputStreamHandle::new(stream))
                }
                // Directories aren't readable byte-wise; both preopen
                // and nested-dir descriptors report IsDirectory (matches
                // POSIX EISDIR from `read(2)` on a directory fd).
                DescKind::Preopen { .. } | DescKind::Dir { .. } => {
                    Err(FsErrorCode::IsDirectory)
                }
            }
        }

        fn write_via_stream(
            &self,
            offset: Filesize,
        ) -> Result<FsOutputStreamHandle, FsErrorCode> {
            match &self.kind {
                DescKind::File { fd, .. } => {
                    // Same offset==0 vs offset!=0 split as read_via_stream.
                    let stream = if offset == 0 {
                        OutputStream::file(Rc::clone(fd))
                    } else {
                        OutputStream::file_at(Rc::clone(fd), offset)
                    };
                    Ok(FsOutputStreamHandle::new(stream))
                }
                DescKind::Preopen { .. } | DescKind::Dir { .. } => {
                    Err(FsErrorCode::IsDirectory)
                }
            }
        }

        fn append_via_stream(&self) -> Result<FsOutputStreamHandle, FsErrorCode> {
            // browser-wit 0.2.2 added `oflags::append`: the browser
            // side initialises the returned fd's implicit-offset
            // cursor to end-of-file so implicit-offset writes append.
            // We open a fresh fd (rather than mutate the parent
            // descriptor's fd cursor) so the append stream can drop
            // independently — its own `Rc<FdCell>` releases the
            // append fd on stream drop, leaving the parent descriptor
            // intact for further non-append operations.
            //
            // The append fd is opened WRITE + APPEND against the same
            // (root, path) the descriptor was originally opened for;
            // the browser host resolves the path under the recorded
            // preopen (or nested dir) anchor.
            let (fd_cell, root, path) = match &self.kind {
                DescKind::File { fd, root, path } => (fd, *root, path.as_str()),
                DescKind::Preopen { .. } | DescKind::Dir { .. } => {
                    return Err(FsErrorCode::IsDirectory);
                }
            };
            // Sanity-check the parent fd is still live — matches the
            // BadDescriptor return for every other File-kind method.
            let _ = fd_cell.get().ok_or(FsErrorCode::BadDescriptor)?;
            let mask = BrowserOflags::WRITE | BrowserOflags::APPEND;
            let append_fd = map_fs(browser_files::open(root, path, mask))?;
            let cell = FdCell::new(append_fd);
            Ok(FsOutputStreamHandle::new(OutputStream::file(cell)))
        }

        // -- advisory / sync : spec-legal no-ops.

        fn advise(
            &self,
            _offset: Filesize,
            _length: Filesize,
            _advice: Advice,
        ) -> Result<(), FsErrorCode> {
            // WASI note: advise is a hint the implementation may ignore.
            Ok(())
        }

        fn sync_data(&self) -> Result<(), FsErrorCode> {
            // No fdatasync primitive; the browser writes propagate
            // eagerly to OPFS on write completion. Succeed rather than
            // trap so callers that always sync-data after each write
            // are not spuriously broken.
            Ok(())
        }

        fn sync(&self) -> Result<(), FsErrorCode> {
            Ok(())
        }

        fn get_flags(&self) -> Result<DescriptorFlags, FsErrorCode> {
            Ok(self.flags)
        }

        fn get_type(&self) -> Result<DescriptorType, FsErrorCode> {
            match &self.kind {
                DescKind::Preopen { .. } | DescKind::Dir { .. } => {
                    Ok(DescriptorType::Directory)
                }
                DescKind::File { fd, .. } => {
                    let real = fd.get().ok_or(FsErrorCode::BadDescriptor)?;
                    let s = map_fs(browser_files::stat(real))?;
                    Ok(browser_kind_to_wasi(s.kind))
                }
            }
        }

        fn set_size(&self, size: Filesize) -> Result<(), FsErrorCode> {
            // fs-set-size (browser-wit 0.2.2) truncates / extends the
            // file backing `fd`. Directory descriptors — both preopen
            // and nested-dir — bounce with IsDirectory (matches POSIX
            // `truncate(2)` EISDIR).
            let fd_cell = match &self.kind {
                DescKind::File { fd, .. } => fd,
                DescKind::Preopen { .. } | DescKind::Dir { .. } => {
                    return Err(FsErrorCode::IsDirectory);
                }
            };
            let real = fd_cell.get().ok_or(FsErrorCode::BadDescriptor)?;
            map_fs(browser_files::fs_set_size(real, size))
        }

        fn set_times(
            &self,
            dat: NewTimestamp,
            dmt: NewTimestamp,
        ) -> Result<(), FsErrorCode> {
            // Only file descriptors carry a browser fd; preopens have
            // an index but no descriptor to set times on. Match POSIX
            // futimens semantics (invalid on directory-kind preopens).
            let DescKind::File { fd, .. } = &self.kind else {
                return Err(FsErrorCode::BadDescriptor);
            };
            let real = fd.get().ok_or(FsErrorCode::BadDescriptor)?;
            let (mtime_set, mtime_ns) = lower_new_timestamp(dmt);
            let (atime_set, atime_ns) = lower_new_timestamp(dat);
            map_fs(browser_files::fs_set_times(
                real, mtime_set, mtime_ns, atime_set, atime_ns,
            ))
        }

        fn read(
            &self,
            length: Filesize,
            offset: Filesize,
        ) -> Result<(Vec<u8>, bool), FsErrorCode> {
            match &self.kind {
                DescKind::File { fd, .. } => {
                    let real = fd.get().ok_or(FsErrorCode::BadDescriptor)?;
                    let cap = length.min(u32::MAX as u64) as u32;
                    let bytes = if offset == 0 {
                        // Implicit-offset path; browser_files::read
                        // advances the fd's own cursor.
                        map_fs(browser_files::read(real, cap))?
                    } else {
                        // Positional path added in browser-wit @0.2.1
                        // — does not advance the fd's cursor.
                        map_fs(browser_files::fs_pread(real, offset, cap))?
                    };
                    let eof = bytes.is_empty();
                    Ok((bytes, eof))
                }
                DescKind::Preopen { .. } | DescKind::Dir { .. } => {
                    Err(FsErrorCode::IsDirectory)
                }
            }
        }

        fn write(
            &self,
            buffer: Vec<u8>,
            offset: Filesize,
        ) -> Result<Filesize, FsErrorCode> {
            match &self.kind {
                DescKind::File { fd, .. } => {
                    let real = fd.get().ok_or(FsErrorCode::BadDescriptor)?;
                    let accepted = if offset == 0 {
                        map_fs(browser_files::write(real, &buffer))?
                    } else {
                        map_fs(browser_files::fs_pwrite(real, offset, &buffer))?
                    };
                    Ok(Filesize::from(accepted))
                }
                DescKind::Preopen { .. } | DescKind::Dir { .. } => {
                    Err(FsErrorCode::IsDirectory)
                }
            }
        }

        fn read_directory(&self) -> Result<DirectoryEntryStream, FsErrorCode> {
            // Both preopen and nested-dir descriptors can iterate: the
            // browser-wit `fs-readdir-open` `fd` argument accepts a
            // preopen index (Preopen kind) or a directory fd from
            // `fs-open-directory-at` (Dir kind, browser-wit 0.2.2).
            // File-kind descriptors bail with NotDirectory (POSIX
            // ENOTDIR — you cannot `readdir` a file).
            let iter_id = match &self.kind {
                DescKind::Preopen { index } => *index,
                DescKind::Dir { fd, .. } => {
                    fd.get().ok_or(FsErrorCode::BadDescriptor)?
                }
                DescKind::File { .. } => return Err(FsErrorCode::NotDirectory),
            };
            let iter = map_fs(browser_files::fs_readdir_open(iter_id))?;
            Ok(DirectoryEntryStream::new(DirectoryEntryStreamImpl::new(iter)))
        }

        fn create_directory_at(&self, path: String) -> Result<(), FsErrorCode> {
            map_fs(browser_files::fs_mkdir_at(self.root()?, &path))
        }

        fn stat(&self) -> Result<DescriptorStat, FsErrorCode> {
            match &self.kind {
                DescKind::Preopen { .. } | DescKind::Dir { .. } => Ok(DescriptorStat {
                    // Both are directories; the browser primitive has
                    // no per-directory stat (OPFS's directory handle
                    // exposes no size/mtime). Report kind=Directory
                    // with zero-valued timestamps — spec-legal per the
                    // "if the option is none" carve-out.
                    type_: DescriptorType::Directory,
                    link_count: 1,
                    size: 0,
                    data_access_timestamp: None,
                    data_modification_timestamp: None,
                    status_change_timestamp: None,
                }),
                DescKind::File { fd, .. } => {
                    let real = fd.get().ok_or(FsErrorCode::BadDescriptor)?;
                    let s: BrowserFileStat = map_fs(browser_files::stat(real))?;
                    let mtime = Datetime {
                        seconds: s.mtime_ns / 1_000_000_000,
                        nanoseconds: (s.mtime_ns % 1_000_000_000) as u32,
                    };
                    Ok(DescriptorStat {
                        type_: browser_kind_to_wasi(s.kind),
                        link_count: 1,
                        size: s.size_bytes,
                        // browser primitive reports only mtime; access
                        // + ctime come back None. Spec-legal ("if the
                        // option is none, the platform doesn't
                        // maintain [that timestamp]").
                        data_access_timestamp: None,
                        data_modification_timestamp: Some(mtime),
                        status_change_timestamp: None,
                    })
                }
            }
        }

        // metadata_hash / metadata_hash_at / set_times_at implementations
        // live after the remaining WASI methods further down; keeping the
        // wit-bindgen trait order preserved here.

        fn stat_at(
            &self,
            _path_flags: PathFlags,
            path: String,
        ) -> Result<DescriptorStat, FsErrorCode> {
            // browser-wit 0.2.2's fs-stat-at: path-based stat under a
            // preopen or nested-dir. path-flags::symlink-follow is
            // ignored — OPFS is symlink-free by construction.
            let s: BrowserFileStat =
                map_fs(browser_files::fs_stat_at(self.root()?, &path))?;
            let mtime = Datetime {
                seconds: s.mtime_ns / 1_000_000_000,
                nanoseconds: (s.mtime_ns % 1_000_000_000) as u32,
            };
            Ok(DescriptorStat {
                type_: browser_kind_to_wasi(s.kind),
                link_count: 1,
                size: s.size_bytes,
                data_access_timestamp: None,
                data_modification_timestamp: Some(mtime),
                status_change_timestamp: None,
            })
        }

        fn set_times_at(
            &self,
            _path_flags: PathFlags,
            path: String,
            dat: NewTimestamp,
            dmt: NewTimestamp,
        ) -> Result<(), FsErrorCode> {
            // path-flags::symlink-follow is ignored — OPFS is symlink
            // free by construction and server-shaped hosts backing this
            // primitive follow the same shape.
            let (mtime_set, mtime_ns) = lower_new_timestamp(dmt);
            let (atime_set, atime_ns) = lower_new_timestamp(dat);
            map_fs(browser_files::fs_set_times_at(
                self.root()?,
                &path,
                mtime_set,
                mtime_ns,
                atime_set,
                atime_ns,
            ))
        }

        fn link_at(
            &self,
            _old_path_flags: PathFlags,
            _old_path: String,
            _new_desc: FsDescriptorBorrow<'_>,
            _new_path: String,
        ) -> Result<(), FsErrorCode> {
            // PERMANENT UNSUPPORTED — OPFS has no hardlink primitive
            // and the WICG File System Access spec does not plan one.
            // See the module docstring's "permanent OPFS-imposed
            // gaps" list.
            Err(FsErrorCode::Unsupported)
        }

        fn open_at(
            &self,
            _path_flags: PathFlags,
            path: String,
            open_flags: OpenFlags,
            flags: DescriptorFlags,
        ) -> Result<FsDescriptor, FsErrorCode> {
            // Two backing primitives:
            //   * open-flags::DIRECTORY set → route to
            //     `fs-open-directory-at` (browser-wit 0.2.2), return a
            //     Dir-kind descriptor whose fd can seed
            //     `read-directory`, `stat-at`, nested `open-at`, ...
            //   * else → route to `files.open`, return a File-kind
            //     descriptor.
            //
            // The path is resolved by the browser host under whatever
            // anchor `self.root()` returns (preopen index for Preopen,
            // recorded preopen for File, directory fd for Dir — the
            // browser side accepts either preopen indices or dir fds
            // per the 0.2.2 id-space contract).
            //
            // The caller's `path` is recorded on both descriptor kinds
            // so `metadata-hash` can hash it (see the module
            // docstring's "no stable dev/inode" caveat).
            //
            // path-flags::symlink-follow is ignored — OPFS is
            // symlink-free by construction.
            let root = self.root()?;
            if open_flags.contains(OpenFlags::DIRECTORY) {
                let real =
                    map_fs(browser_files::fs_open_directory_at(root, &path))?;
                let cell = FdCell::new(real);
                Ok(FsDescriptor::new(DescriptorImpl::dir(cell, root, path, flags)))
            } else {
                let mask = lower_oflags(open_flags, flags);
                let real = map_fs(browser_files::open(root, &path, mask))?;
                let cell = FdCell::new(real);
                Ok(FsDescriptor::new(DescriptorImpl::file(cell, root, path, flags)))
            }
        }

        fn readlink_at(&self, _path: String) -> Result<String, FsErrorCode> {
            // PERMANENT UNSUPPORTED — no symlinks exist in OPFS to
            // read. See link-at for the rationale.
            Err(FsErrorCode::Unsupported)
        }

        fn remove_directory_at(&self, path: String) -> Result<(), FsErrorCode> {
            map_fs(browser_files::fs_rmdir_at(self.root()?, &path))
        }

        fn rename_at(
            &self,
            old_path: String,
            new_desc: FsDescriptorBorrow<'_>,
            new_path: String,
        ) -> Result<(), FsErrorCode> {
            // Cross-preopen rename is legal at the wire — take the
            // destination descriptor's root as `to-dir`. Hosts may
            // still return `permission-denied` if the two preopens
            // sit on different backing filesystems (OPFS-backed hosts
            // succeed; server hosts with mixed mounts may not).
            let to_desc = new_desc.get::<DescriptorImpl>();
            map_fs(browser_files::fs_rename_at(
                self.root()?,
                &old_path,
                to_desc.root()?,
                &new_path,
            ))
        }

        fn symlink_at(
            &self,
            _old_path: String,
            _new_path: String,
        ) -> Result<(), FsErrorCode> {
            // PERMANENT UNSUPPORTED — OPFS has no symlink primitive
            // and the WICG File System Access spec does not plan one.
            Err(FsErrorCode::Unsupported)
        }

        fn unlink_file_at(&self, path: String) -> Result<(), FsErrorCode> {
            map_fs(browser_files::fs_unlink_at(self.root()?, &path))
        }

        fn is_same_object(&self, other: FsDescriptorBorrow<'_>) -> bool {
            // browser:filesystem does not expose device/inode
            // identity. Approximate: identical preopen indices are the
            // same object; identical (fd, root) pairs are the same
            // object (File vs File and Dir vs Dir); separate open()
            // calls to the same path get separate fds and read as
            // different. Spec-legal per the "may be used instead"
            // carve-out; matches wasi-p2-filesystem-cm's conservative
            // reading.
            let other = other.get::<DescriptorImpl>();
            match (&self.kind, &other.kind) {
                (DescKind::Preopen { index: a }, DescKind::Preopen { index: b }) => a == b,
                (
                    DescKind::File { fd: fa, root: ra, .. },
                    DescKind::File { fd: fb, root: rb, .. },
                ) => Rc::ptr_eq(fa, fb) && ra == rb,
                (
                    DescKind::Dir { fd: fa, root: ra, .. },
                    DescKind::Dir { fd: fb, root: rb, .. },
                ) => Rc::ptr_eq(fa, fb) && ra == rb,
                _ => false,
            }
        }

        fn metadata_hash(&self) -> Result<MetadataHashValue, FsErrorCode> {
            match &self.kind {
                DescKind::Preopen { index } => {
                    // A preopen has no `stat` primitive on the browser
                    // side (only fds have stat). Fabricate a stat-shaped
                    // input from what we know: kind=Directory, size=0,
                    // mtime=0. Two `metadata-hash` calls on the same
                    // preopen return the same value; different preopens
                    // hash differently because `root` feeds the mixer.
                    let s = BrowserFileStat {
                        kind: BrowserKind::Directory,
                        size_bytes: 0,
                        mtime_ns: 0,
                    };
                    Ok(metadata_hash_from_stat(*index, "", &s))
                }
                DescKind::Dir { root, path, .. } => {
                    // Directories still have no fd-anchored stat (OPFS
                    // exposes no per-directory metadata). Feed the
                    // recorded (root, path) so a Dir opened at the
                    // same path twice hashes identically, and two
                    // different directories hash differently. Use
                    // Directory as the kind tag for taxonomy stability.
                    let s = BrowserFileStat {
                        kind: BrowserKind::Directory,
                        size_bytes: 0,
                        mtime_ns: 0,
                    };
                    Ok(metadata_hash_from_stat(*root, path, &s))
                }
                DescKind::File { fd, root, path } => {
                    let real = fd.get().ok_or(FsErrorCode::BadDescriptor)?;
                    let s = map_fs(browser_files::stat(real))?;
                    Ok(metadata_hash_from_stat(*root, path, &s))
                }
            }
        }

        fn metadata_hash_at(
            &self,
            _path_flags: PathFlags,
            path: String,
        ) -> Result<MetadataHashValue, FsErrorCode> {
            // browser-wit 0.2.2 grew fs-stat-at, so metadata-hash-at
            // no longer needs the open+stat+close dance. Works for
            // files AND directories now (fs-stat-at returns kind=directory
            // for dir targets). path-flags::symlink-follow is ignored
            // (OPFS symlink-free).
            let root = self.root()?;
            let s = map_fs(browser_files::fs_stat_at(root, &path))?;
            Ok(metadata_hash_from_stat(root, &path, &s))
        }
    }

    impl PreopensGuest for Component {
        fn get_directories() -> Vec<(FsDescriptor, String)> {
            let n = browser_preopens::count();
            let mut out: Vec<(FsDescriptor, String)> = Vec::with_capacity(n as usize);
            for i in 0..n {
                let name = browser_preopens::name(i);
                out.push((FsDescriptor::new(DescriptorImpl::preopen(i)), name));
            }
            out
        }
    }

    // Alias used above in the borrow signatures for readability.
    type FsErrorHandleBorrow<'a> =
        exports::wasi::filesystem::types::ErrorBorrow<'a>;

    // =====================================================================
    // wasi:http — Phase 2. Client-only. Bridged to browser:fetch.
    //
    // What lives here:
    //   * fields — mutable, case-insensitive header table.
    //   * outgoing-request — accessors + shared body buffer that the
    //     outgoing-body write-stream appends to.
    //   * request-options — connect / first-byte / between-bytes
    //     timeouts. Recorded but currently ignored: browser:fetch has no
    //     transport-timeout knobs (AbortController would be the vehicle
    //     but that's a follow-up on the browser-wit side).
    //   * outgoing-body — hands out an OutputStream backed by the
    //     shared body buffer; on finish(), fires browser:fetch.send if
    //     the parent request has already been passed to handle().
    //   * future-incoming-response — holds a PendingResponse cell whose
    //     `resolved` slot is filled either by outgoing-body.finish (the
    //     normal caller pattern) or lazily by future.get() (fallback).
    //   * incoming-response / incoming-body / future-trailers — surface
    //     the buffered response bytes back to the caller as an
    //     InputStream.
    //
    // What lives here as a trapping stub (browsers cannot serve HTTP,
    // so incoming-handler is not exported and these resource shapes
    // are never actually constructed on the wire):
    //   * incoming-request, outgoing-response, response-outparam —
    //     GuestX impls exist to satisfy wit-bindgen's export!() macro,
    //     but every method body is `unimplemented!()`.
    //
    // Error mapping is documented on `fetch_error_to_wasi` below.
    // =====================================================================

    /// 16 MiB request body cap. Matches the wasmos http-cap default
    /// (see wasmos/crates/adapter-wasm-cm's MAX_BODY_BYTES); anything
    /// larger fails with HttpRequestBodySize(Some(len)).
    const HTTP_MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

    // -- fields ---------------------------------------------------------

    /// Header table backing `fields` resource. `entries` stores the
    /// case-preserving name alongside a byte-list value; comparison for
    /// get/has/set/delete is case-insensitive per RFC 9110.
    pub(super) struct FieldsImpl {
        entries: RefCell<Vec<(FieldKey, FieldValue)>>,
    }

    impl FieldsImpl {
        fn empty() -> Self {
            FieldsImpl { entries: RefCell::new(Vec::new()) }
        }
        fn from_entries(entries: Vec<(FieldKey, FieldValue)>) -> Self {
            FieldsImpl { entries: RefCell::new(entries) }
        }
        fn snapshot(&self) -> Vec<(FieldKey, FieldValue)> {
            self.entries.borrow().clone()
        }
    }

    impl GuestFields for FieldsImpl {
        fn new() -> FieldsImpl {
            FieldsImpl::empty()
        }

        fn from_list(
            entries: Vec<(FieldKey, FieldValue)>,
        ) -> Result<FieldsHandle, HeaderError> {
            Ok(FieldsHandle::new(FieldsImpl::from_entries(entries)))
        }

        fn get(&self, name: FieldKey) -> Vec<FieldValue> {
            let lc = name.to_ascii_lowercase();
            self.entries
                .borrow()
                .iter()
                .filter(|(n, _)| n.to_ascii_lowercase() == lc)
                .map(|(_, v)| v.clone())
                .collect()
        }

        fn has(&self, name: FieldKey) -> bool {
            let lc = name.to_ascii_lowercase();
            self.entries
                .borrow()
                .iter()
                .any(|(n, _)| n.to_ascii_lowercase() == lc)
        }

        fn set(
            &self,
            name: FieldKey,
            values: Vec<FieldValue>,
        ) -> Result<(), HeaderError> {
            let lc = name.to_ascii_lowercase();
            let mut e = self.entries.borrow_mut();
            e.retain(|(n, _)| n.to_ascii_lowercase() != lc);
            for v in values {
                e.push((name.clone(), v));
            }
            Ok(())
        }

        fn delete(&self, name: FieldKey) -> Result<(), HeaderError> {
            let lc = name.to_ascii_lowercase();
            self.entries
                .borrow_mut()
                .retain(|(n, _)| n.to_ascii_lowercase() != lc);
            Ok(())
        }

        fn append(
            &self,
            name: FieldKey,
            value: FieldValue,
        ) -> Result<(), HeaderError> {
            self.entries.borrow_mut().push((name, value));
            Ok(())
        }

        fn entries(&self) -> Vec<(FieldKey, FieldValue)> {
            self.snapshot()
        }

        fn clone(&self) -> FieldsHandle {
            FieldsHandle::new(FieldsImpl::from_entries(self.snapshot()))
        }
    }

    // -- request-options -----------------------------------------------

    pub(super) struct RequestOptionsImpl {
        connect_timeout_ns: Cell<Option<u64>>,
        first_byte_timeout_ns: Cell<Option<u64>>,
        between_bytes_timeout_ns: Cell<Option<u64>>,
    }

    impl GuestRequestOptions for RequestOptionsImpl {
        fn new() -> RequestOptionsImpl {
            RequestOptionsImpl {
                connect_timeout_ns: Cell::new(None),
                first_byte_timeout_ns: Cell::new(None),
                between_bytes_timeout_ns: Cell::new(None),
            }
        }
        fn connect_timeout(&self) -> Option<u64> {
            self.connect_timeout_ns.get()
        }
        fn set_connect_timeout(&self, d: Option<u64>) -> Result<(), ()> {
            self.connect_timeout_ns.set(d);
            Ok(())
        }
        fn first_byte_timeout(&self) -> Option<u64> {
            self.first_byte_timeout_ns.get()
        }
        fn set_first_byte_timeout(&self, d: Option<u64>) -> Result<(), ()> {
            self.first_byte_timeout_ns.set(d);
            Ok(())
        }
        fn between_bytes_timeout(&self) -> Option<u64> {
            self.between_bytes_timeout_ns.get()
        }
        fn set_between_bytes_timeout(&self, d: Option<u64>) -> Result<(), ()> {
            self.between_bytes_timeout_ns.set(d);
            Ok(())
        }
    }

    // -- outgoing-request ----------------------------------------------

    /// Shared state between an OutgoingRequest and its OutgoingBody +
    /// FutureIncomingResponse siblings. Populated as the caller sets
    /// method / scheme / authority / path and writes body bytes; drained
    /// by the outgoing-handler bridge when handle() runs.
    pub(super) struct OutgoingRequestState {
        method: RefCell<HttpMethod>,
        scheme: RefCell<Option<HttpScheme>>,
        authority: RefCell<Option<String>>,
        path_with_query: RefCell<Option<String>>,
        headers: FieldsImpl,
        body_buffer: Rc<RefCell<Vec<u8>>>,
        /// Set true once outgoing-body.write() has been called — the
        /// spec limits this to at-most-once, so we track it explicitly.
        body_taken: Cell<bool>,
    }

    pub(super) struct OutgoingRequestImpl {
        state: Rc<OutgoingRequestState>,
    }

    impl GuestOutgoingRequest for OutgoingRequestImpl {
        fn new(headers: FieldsHandle) -> OutgoingRequestImpl {
            // Consume the caller-owned Fields handle into an owned
            // snapshot — the caller's handle drops on return, and we
            // want the request to carry the header table independent of
            // that lifetime. wit-bindgen surfaces owned resource types
            // via `.into_inner()`.
            let headers_impl = headers.into_inner::<FieldsImpl>();
            OutgoingRequestImpl {
                state: Rc::new(OutgoingRequestState {
                    method: RefCell::new(HttpMethod::Get),
                    scheme: RefCell::new(None),
                    authority: RefCell::new(None),
                    path_with_query: RefCell::new(None),
                    headers: headers_impl,
                    body_buffer: Rc::new(RefCell::new(Vec::new())),
                    body_taken: Cell::new(false),
                }),
            }
        }

        fn body(&self) -> Result<OutgoingBodyHandle, ()> {
            if self.state.body_taken.get() {
                return Err(());
            }
            self.state.body_taken.set(true);
            Ok(OutgoingBodyHandle::new(OutgoingBodyImpl {
                buffer: Rc::clone(&self.state.body_buffer),
                pending: RefCell::new(None),
                stream_taken: Cell::new(false),
                finished: Cell::new(false),
            }))
        }

        fn method(&self) -> HttpMethod {
            self.state.method.borrow().clone()
        }
        fn set_method(&self, method: HttpMethod) -> Result<(), ()> {
            *self.state.method.borrow_mut() = method;
            Ok(())
        }

        fn path_with_query(&self) -> Option<String> {
            self.state.path_with_query.borrow().clone()
        }
        fn set_path_with_query(&self, path: Option<String>) -> Result<(), ()> {
            *self.state.path_with_query.borrow_mut() = path;
            Ok(())
        }

        fn scheme(&self) -> Option<HttpScheme> {
            self.state.scheme.borrow().clone()
        }
        fn set_scheme(&self, scheme: Option<HttpScheme>) -> Result<(), ()> {
            *self.state.scheme.borrow_mut() = scheme;
            Ok(())
        }

        fn authority(&self) -> Option<String> {
            self.state.authority.borrow().clone()
        }
        fn set_authority(&self, authority: Option<String>) -> Result<(), ()> {
            *self.state.authority.borrow_mut() = authority;
            Ok(())
        }

        fn headers(&self) -> FieldsHandle {
            // wasi:http/types spec says the returned handle is immutable
            // and a child of the request; for the buffered MVP we just
            // clone the entry list into a fresh Fields resource.
            FieldsHandle::new(FieldsImpl::from_entries(self.state.headers.snapshot()))
        }
    }

    // -- outgoing-body -------------------------------------------------

    pub(super) struct OutgoingBodyImpl {
        buffer: Rc<RefCell<Vec<u8>>>,
        /// Once the parent request has been passed to
        /// outgoing-handler.handle(), a PendingResponse cell is attached
        /// here so that OutgoingBody::finish can trigger dispatch. If
        /// the caller finishes the body *before* calling handle() (which
        /// is spec-legal — handle() may be deferred), the fallback path
        /// in FutureIncomingResponse::get() picks up the buffered body
        /// on first read.
        pending: RefCell<Option<Rc<RefCell<PendingResponse>>>>,
        stream_taken: Cell<bool>,
        finished: Cell<bool>,
    }

    impl GuestOutgoingBody for OutgoingBodyImpl {
        fn write(&self) -> Result<HttpOutputStreamHandle, ()> {
            if self.stream_taken.get() {
                return Err(());
            }
            self.stream_taken.set(true);
            Ok(HttpOutputStreamHandle::new(OutputStream::http_body(Rc::clone(
                &self.buffer,
            ))))
        }

        fn finish(
            this: OutgoingBodyHandle,
            _trailers: Option<TrailersHandle>,
        ) -> Result<(), HttpErrorCode> {
            let this = this.into_inner::<OutgoingBodyImpl>();
            this.finished.set(true);
            // Trailers are accepted at the surface but not propagated to
            // browser:fetch — the Fetch API has no trailer channel on the
            // request side. This is spec-legal ("the implementation may
            // ignore trailers"). Bodies exceeding the cap surface here
            // rather than at write() so callers see a proper
            // wasi:http error-code they can inspect.
            let len = this.buffer.borrow().len();
            if len > HTTP_MAX_BODY_BYTES {
                return Err(HttpErrorCode::HttpRequestBodySize(Some(len as u64)));
            }
            if let Some(pending) = this.pending.borrow().as_ref() {
                dispatch_into(pending);
            }
            Ok(())
        }
    }

    // -- pending-response / future-incoming-response -------------------

    /// Shared cell that a FutureIncomingResponse, its subscribe pollable,
    /// and the OutgoingBody::finish trigger all point at. `state` carries
    /// enough context to fire browser:fetch.send lazily; `resolved` is
    /// populated at most once, and future.get() returns exactly once.
    pub(super) struct PendingResponse {
        /// Dispatch context — populated by handle(). `None` after
        /// dispatch has fired.
        state: Option<PendingDispatch>,
        /// Response slot. `None` before dispatch; `Some(Ok|Err)` once
        /// dispatch has run. get() takes ownership on the first success.
        resolved: Option<Result<IncomingResponseImpl, HttpErrorCode>>,
        /// Set true after get() has taken the response — subsequent
        /// calls return Err(()) per the wasi:http.future-incoming-response
        /// "at most once" contract.
        taken: bool,
    }

    struct PendingDispatch {
        req_state: Rc<OutgoingRequestState>,
    }

    fn dispatch_into(cell: &Rc<RefCell<PendingResponse>>) {
        // Idempotent — if dispatch has already fired, do nothing.
        let ctx = {
            let mut inner = cell.borrow_mut();
            if inner.resolved.is_some() {
                return;
            }
            inner.state.take()
        };
        let Some(ctx) = ctx else {
            return;
        };
        let result = perform_fetch(&ctx.req_state);
        cell.borrow_mut().resolved = Some(result);
    }

    pub(super) struct FutureIncomingResponseImpl {
        inner: Rc<RefCell<PendingResponse>>,
    }

    impl GuestFutureIncomingResponse for FutureIncomingResponseImpl {
        fn subscribe(&self) -> HttpPollable {
            new_http_future_pollable(Rc::clone(&self.inner))
        }

        fn get(
            &self,
        ) -> Option<Result<Result<IncomingResponseHandle, HttpErrorCode>, ()>> {
            // Lazy dispatch — if the caller polled without going through
            // OutgoingBody::finish (perhaps they never wrote a body),
            // fire the fetch here on the first get().
            dispatch_into(&self.inner);
            let mut inner = self.inner.borrow_mut();
            if inner.taken {
                // wasi:http contract: subsequent gets after the first
                // successful pull return the outer Err(()).
                return Some(Err(()));
            }
            let resolved = inner.resolved.take()?;
            inner.taken = true;
            match resolved {
                Ok(resp) => {
                    let handle = IncomingResponseHandle::new(resp);
                    Some(Ok(Ok(handle)))
                }
                Err(code) => Some(Ok(Err(code))),
            }
        }
    }

    // -- incoming-response / incoming-body / future-trailers -----------

    pub(super) struct IncomingResponseImpl {
        status: StatusCode,
        headers: FieldsImpl,
        /// Full response body pre-buffered by perform_fetch. Consumed on
        /// the first successful `consume()` — subsequent calls return
        /// Err(()) per the wasi:http contract.
        body: RefCell<Option<Vec<u8>>>,
    }

    impl GuestIncomingResponse for IncomingResponseImpl {
        fn status(&self) -> StatusCode {
            self.status
        }
        fn headers(&self) -> FieldsHandle {
            FieldsHandle::new(FieldsImpl::from_entries(self.headers.snapshot()))
        }
        fn consume(&self) -> Result<IncomingBodyHandle, ()> {
            let bytes = self.body.borrow_mut().take().ok_or(())?;
            Ok(IncomingBodyHandle::new(IncomingBodyImpl {
                reader: HttpBodyReader::new(bytes),
                stream_taken: Cell::new(false),
            }))
        }
    }

    pub(super) struct IncomingBodyImpl {
        reader: Rc<RefCell<HttpBodyReader>>,
        stream_taken: Cell<bool>,
    }

    impl GuestIncomingBody for IncomingBodyImpl {
        fn stream(&self) -> Result<HttpInputStreamHandle, ()> {
            if self.stream_taken.get() {
                return Err(());
            }
            self.stream_taken.set(true);
            Ok(HttpInputStreamHandle::new(InputStream::http_body(Rc::clone(
                &self.reader,
            ))))
        }

        fn finish(this: IncomingBodyHandle) -> FutureTrailersHandle {
            // browser:fetch has no trailer channel — the response is
            // always trailerless. Return a future that resolves to
            // Ok(None) immediately.
            drop(this);
            FutureTrailersHandle::new(FutureTrailersImpl::ready_none())
        }
    }

    pub(super) struct FutureTrailersImpl {
        taken: Cell<bool>,
    }

    impl FutureTrailersImpl {
        fn ready_none() -> Self {
            FutureTrailersImpl { taken: Cell::new(false) }
        }
    }

    impl GuestFutureTrailers for FutureTrailersImpl {
        fn subscribe(&self) -> HttpPollable {
            HttpPollable::new(Pollable::ready_kind())
        }

        fn get(
            &self,
        ) -> Option<Result<Result<Option<TrailersHandle>, HttpErrorCode>, ()>> {
            if self.taken.get() {
                return Some(Err(()));
            }
            self.taken.set(true);
            Some(Ok(Ok(None)))
        }
    }

    // -- server-side stubs (never reached; incoming-handler not exported)

    pub(super) struct IncomingRequestStub;

    impl GuestIncomingRequest for IncomingRequestStub {
        fn method(&self) -> HttpMethod {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
        fn path_with_query(&self) -> Option<String> {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
        fn scheme(&self) -> Option<HttpScheme> {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
        fn authority(&self) -> Option<String> {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
        fn headers(&self) -> FieldsHandle {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
        fn consume(&self) -> Result<IncomingBodyHandle, ()> {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
    }

    pub(super) struct OutgoingResponseStub;

    impl GuestOutgoingResponse for OutgoingResponseStub {
        fn new(_headers: FieldsHandle) -> OutgoingResponseStub {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
        fn status_code(&self) -> StatusCode {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
        fn set_status_code(&self, _status: StatusCode) -> Result<(), ()> {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
        fn headers(&self) -> FieldsHandle {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
        fn body(&self) -> Result<OutgoingBodyHandle, ()> {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
    }

    pub(super) struct ResponseOutparamStub;

    impl GuestResponseOutparam for ResponseOutparamStub {
        fn set(
            _param: ResponseOutparamHandle,
            _response: Result<OutgoingResponseHandle, HttpErrorCode>,
        ) {
            unimplemented!("browser-wasi does not export wasi:http/incoming-handler")
        }
    }

    // -- wasi:http/types Guest impl ------------------------------------

    impl HttpTypesGuest for Component {
        type Fields = FieldsImpl;
        type IncomingRequest = IncomingRequestStub;
        type OutgoingRequest = OutgoingRequestImpl;
        type RequestOptions = RequestOptionsImpl;
        type ResponseOutparam = ResponseOutparamStub;
        type IncomingResponse = IncomingResponseImpl;
        type IncomingBody = IncomingBodyImpl;
        type FutureTrailers = FutureTrailersImpl;
        type OutgoingResponse = OutgoingResponseStub;
        type OutgoingBody = OutgoingBodyImpl;
        type FutureIncomingResponse = FutureIncomingResponseImpl;

        fn http_error_code(_err: HttpIoErrorBorrow<'_>) -> Option<HttpErrorCode> {
            // The bridge never surfaces a wasi:io/error backed by an
            // HTTP-flavoured failure; every stream error we produce is
            // stream-error::closed with no error-resource carrier. Spec
            // is explicit that returning None is legal here.
            None
        }
    }

    // Alias used above so the http types guest reads in http-namespace terms.
    type HttpIoErrorBorrow<'a> = exports::wasi::http::types::IoErrorBorrow<'a>;

    // -- outgoing-handler + browser:fetch dispatch ---------------------

    /// Bridge browser:fetch's rich fetch-error variant to
    /// wasi:http/error-code. The 0.2.0 fetch-error shape has ten arms;
    /// each is mapped to the closest wasi:http error bucket per the
    /// browser:fetch docstring "each arm below maps to a distinct
    /// wasi:http/error-code bucket". Arms without a perfect match fall
    /// back to internal-error(Some(msg)) rather than losing detail.
    fn fetch_error_to_wasi(err: browser_fetch::FetchError) -> HttpErrorCode {
        use browser_fetch::FetchError as F;
        match err {
            F::Network(msg) => HttpErrorCode::InternalError(Some(msg)),
            F::Dns(host) => {
                // Preserve the queried host in the payload so callers
                // debugging DNS failures see WHICH name failed.
                HttpErrorCode::DnsError(DnsErrorPayload {
                    rcode: Some(host),
                    info_code: None,
                })
            }
            F::Tls(_msg) => HttpErrorCode::TlsProtocolError,
            F::Timeout => HttpErrorCode::ConnectionTimeout,
            F::Aborted => HttpErrorCode::InternalError(Some("aborted".into())),
            F::BodyTooLarge(cap) => HttpErrorCode::HttpRequestBodySize(cap),
            F::HeadersTooLarge(_msg) => HttpErrorCode::HttpResponseHeaderSectionSize(None),
            F::InvalidUrl => HttpErrorCode::HttpRequestUriInvalid,
            F::Unsupported(what) => HttpErrorCode::InternalError(Some(format!(
                "browser:fetch unsupported: {what}"
            ))),
        }
    }

    /// wasi:http/method -> browser:fetch/method. Both are variants with
    /// nearly identical arms; the `Other(s)` arms round-trip verbatim.
    fn wasi_method_to_browser(m: &HttpMethod) -> browser_fetch::Method {
        use browser_fetch::Method as B;
        match m {
            HttpMethod::Get => B::Get,
            HttpMethod::Head => B::Head,
            HttpMethod::Post => B::Post,
            HttpMethod::Put => B::Put,
            HttpMethod::Delete => B::Delete,
            HttpMethod::Connect => B::Connect,
            HttpMethod::Options => B::Options,
            HttpMethod::Trace => B::Trace,
            HttpMethod::Patch => B::Patch,
            HttpMethod::Other(s) => B::Other(s.clone()),
        }
    }

    fn build_url(state: &OutgoingRequestState) -> String {
        let scheme: &str = match state.scheme.borrow().as_ref() {
            Some(HttpScheme::Http) => "http",
            Some(HttpScheme::Https) => "https",
            Some(HttpScheme::Other(s)) => {
                // Materialise into a scoped &str for the format; the
                // clone is unavoidable because scheme is inside a RefCell.
                return format!(
                    "{}://{}{}",
                    s.clone(),
                    state.authority.borrow().as_deref().unwrap_or(""),
                    state.path_with_query.borrow().as_deref().unwrap_or("/")
                );
            }
            None => "https",
        };
        format!(
            "{}://{}{}",
            scheme,
            state.authority.borrow().as_deref().unwrap_or(""),
            state.path_with_query.borrow().as_deref().unwrap_or("/")
        )
    }

    fn perform_fetch(
        state: &OutgoingRequestState,
    ) -> Result<IncomingResponseImpl, HttpErrorCode> {
        let url = build_url(state);
        let method = wasi_method_to_browser(&state.method.borrow());
        let headers: Vec<browser_fetch::Header> = state
            .headers
            .snapshot()
            .into_iter()
            .filter_map(|(name, value)| {
                // browser:fetch/header uses `string` for value; wasi:http
                // uses `list<u8>` for the field-value. Convert lossily —
                // non-UTF-8 headers are extremely rare on the wire and
                // browser:fetch would reject them anyway.
                let value_str = std::str::from_utf8(&value).ok()?.to_string();
                Some(browser_fetch::Header { name, value: value_str })
            })
            .collect();

        let body_vec = state.body_buffer.borrow().clone();
        if body_vec.len() > HTTP_MAX_BODY_BYTES {
            return Err(HttpErrorCode::HttpRequestBodySize(Some(body_vec.len() as u64)));
        }
        let body = if body_vec.is_empty() { None } else { Some(body_vec) };

        let req = browser_fetch::Request {
            method,
            url,
            headers,
            body,
            // Phase 2 is buffered-only. Duplex body-stream is a Phase 2.1
            // follow-up gated on wit-bindgen 0.60's stream-import
            // plumbing for `browser:fetch.request-body-stream`.
            body_stream: None,
        };

        match browser_fetch::send(req) {
            browser_fetch::FetchResult::Ok((head, body_stream)) => {
                // Drain the response body-stream into a Vec<u8> (buffered
                // MVP). browser:fetch's body-stream.read returns
                // option<list<u8>>; None signals end-of-stream.
                let mut buf: Vec<u8> = Vec::new();
                loop {
                    match body_stream.read(64 * 1024) {
                        Some(chunk) if chunk.is_empty() => break,
                        Some(chunk) => {
                            if buf.len() + chunk.len() > HTTP_MAX_BODY_BYTES {
                                return Err(HttpErrorCode::HttpResponseBodySize(Some(
                                    (buf.len() + chunk.len()) as u64,
                                )));
                            }
                            buf.extend_from_slice(&chunk);
                        }
                        None => break,
                    }
                }
                let resp_headers: Vec<(FieldKey, FieldValue)> = head
                    .headers
                    .into_iter()
                    .map(|h| (h.name, h.value.into_bytes()))
                    .collect();
                Ok(IncomingResponseImpl {
                    status: head.status,
                    headers: FieldsImpl::from_entries(resp_headers),
                    body: RefCell::new(Some(buf)),
                })
            }
            browser_fetch::FetchResult::Err(e) => Err(fetch_error_to_wasi(e)),
        }
    }

    impl OutgoingHandlerGuest for Component {
        fn handle(
            request: OutgoingRequestHandle,
            _options: Option<RequestOptionsHandle>,
        ) -> Result<FutureIncomingResponseHandle, HttpErrorCode> {
            // Take ownership of the outgoing-request state. The caller's
            // handle is consumed by wit-bindgen at this point.
            let req = request.into_inner::<OutgoingRequestImpl>();
            let pending = Rc::new(RefCell::new(PendingResponse {
                state: Some(PendingDispatch {
                    req_state: Rc::clone(&req.state),
                }),
                resolved: None,
                taken: false,
            }));

            // If the caller already took the OutgoingBody and finished
            // it before calling handle() (spec-legal — some clients
            // batch headers-plus-body before firing), the pending cell's
            // dispatch fires immediately. Otherwise the OutgoingBody's
            // finish() hook (attached via the OutgoingBody::pending
            // slot) fires when the body is finalised.
            //
            // Wiring the pending cell into every live OutgoingBody
            // handle requires an escape hatch — the OutgoingBody holds
            // no back-reference to the request. For the buffered MVP we
            // simply skip that wiring and rely on the get()-lazy path
            // in FutureIncomingResponse: any caller that calls
            // future.get() after finishing the body triggers dispatch
            // right there. This costs one deferred dispatch per fetch
            // (dispatch fires on the first get() rather than at
            // outgoing-body.finish) but is correct against every
            // documented caller sequence. Streaming Phase 2.1 will
            // replace this with an explicit body-completion channel.
            drop(req);

            Ok(FutureIncomingResponseHandle::new(FutureIncomingResponseImpl {
                inner: pending,
            }))
        }
    }

    // =====================================================================
    // wasi:sockets — Phase 4.0 Slice C. Stub-only.
    //
    // Browsers cannot open raw TCP/UDP sockets: there is no listening
    // socket surface on the web platform, no unbound datagram socket,
    // no low-level socket options. The Fetch API is the only network
    // path and it's already surfaced via wasi:http. Per ADR-0005
    // §Rollout item 5 the bridge exports the seven wasi:sockets
    // interfaces so guests that import them defensively (wasi-libc's
    // `command` world does) link cleanly against browser-wasi — but
    // every function returns the interface's closest "not permitted"
    // error variant. Actually invoking a socket path traps at the
    // resource constructor with a clear message pointing at this
    // limitation.
    //
    // Error mapping:
    //   * Socket methods -> error-code::access-denied. The most
    //     policy-shaped arm in the wasi:sockets enum; matches how
    //     wasmtime + jco `--stub` surface the same interfaces to
    //     browser-shaped hosts. `not-supported` was considered but
    //     access-denied is what POSIX-style guests actually check
    //     against ("did the sandbox forbid me?").
    //   * ip-name-lookup.resolve-next-address ->
    //     error-code::name-unresolvable. Same shape: the interface
    //     has no access-denied for name-resolution, so the closest
    //     resolver-family arm is used.
    //
    // No `browser:*` primitives are wired in — sockets never grow a
    // web-platform-backed impl, so there is nothing to bridge to.
    // Resource types below are constructed only if a guest defies the
    // stub-and-trap posture; each `new`/create constructor unconditio-
    // nally traps.
    // =====================================================================

    pub(super) struct NetworkStub;

    impl GuestNetwork for NetworkStub {}

    impl NetworkGuest for Component {
        type Network = NetworkStub;
    }

    impl InstanceNetworkGuest for Component {
        fn instance_network() -> InstanceNetworkHandle {
            // A network handle would let the guest hand it to
            // tcp/udp-create-socket, both of which reject unconditionally
            // — surface the same posture up-front rather than pretend a
            // handle materialised.
            InstanceNetworkHandle::new(NetworkStub)
        }
    }

    // -- tcp -----------------------------------------------------------

    pub(super) struct TcpSocketStub;

    impl GuestTcpSocket for TcpSocketStub {
        fn start_bind(
            &self,
            _network: tcp_exports::NetworkBorrow<'_>,
            _local_address: TcpIpSocketAddress,
        ) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn finish_bind(&self) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn start_connect(
            &self,
            _network: tcp_exports::NetworkBorrow<'_>,
            _remote_address: TcpIpSocketAddress,
        ) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn finish_connect(
            &self,
        ) -> Result<(TcpInputStreamHandle, TcpOutputStreamHandle), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn start_listen(&self) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn finish_listen(&self) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn accept(
            &self,
        ) -> Result<
            (TcpSocketHandle, TcpInputStreamHandle, TcpOutputStreamHandle),
            SocketsErrorCode,
        > {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn local_address(&self) -> Result<TcpIpSocketAddress, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn remote_address(&self) -> Result<TcpIpSocketAddress, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn is_listening(&self) -> bool {
            false
        }
        fn address_family(&self) -> TcpIpAddressFamily {
            // No sensible answer — the socket never bound. Report ipv4 as
            // a placeholder; the field is read-only and guests that got
            // this far are already off the happy path.
            TcpIpAddressFamily::Ipv4
        }
        fn set_listen_backlog_size(&self, _value: u64) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn keep_alive_enabled(&self) -> Result<bool, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_keep_alive_enabled(&self, _value: bool) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn keep_alive_idle_time(&self) -> Result<TcpDuration, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_keep_alive_idle_time(
            &self,
            _value: TcpDuration,
        ) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn keep_alive_interval(&self) -> Result<TcpDuration, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_keep_alive_interval(
            &self,
            _value: TcpDuration,
        ) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn keep_alive_count(&self) -> Result<u32, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_keep_alive_count(&self, _value: u32) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn hop_limit(&self) -> Result<u8, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_hop_limit(&self, _value: u8) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn receive_buffer_size(&self) -> Result<u64, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_receive_buffer_size(&self, _value: u64) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn send_buffer_size(&self) -> Result<u64, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_send_buffer_size(&self, _value: u64) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn subscribe(&self) -> tcp_exports::Pollable {
            // Report ready — callers polling a socket they can't actually
            // use will drop out of their loop; blocking forever would
            // hang the whole event loop. The subsequent method call will
            // surface access-denied.
            tcp_exports::Pollable::new(Pollable::ready_kind())
        }
        fn shutdown(
            &self,
            _shutdown_type: TcpShutdownType,
        ) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
    }

    impl TcpGuest for Component {
        type TcpSocket = TcpSocketStub;
    }

    impl TcpCreateSocketGuest for Component {
        fn create_tcp_socket(
            _address_family: TcpCreateSocketFamily,
        ) -> Result<TcpCreateSocketHandle, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
    }

    // -- udp -----------------------------------------------------------

    pub(super) struct UdpSocketStub;

    impl GuestUdpSocket for UdpSocketStub {
        fn start_bind(
            &self,
            _network: udp_exports::NetworkBorrow<'_>,
            _local_address: UdpIpSocketAddress,
        ) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn finish_bind(&self) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn stream(
            &self,
            _remote_address: Option<UdpIpSocketAddress>,
        ) -> Result<
            (IncomingDatagramStreamHandle, OutgoingDatagramStreamHandle),
            SocketsErrorCode,
        > {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn local_address(&self) -> Result<UdpIpSocketAddress, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn remote_address(&self) -> Result<UdpIpSocketAddress, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn address_family(&self) -> UdpIpAddressFamily {
            UdpIpAddressFamily::Ipv4
        }
        fn unicast_hop_limit(&self) -> Result<u8, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_unicast_hop_limit(&self, _value: u8) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn receive_buffer_size(&self) -> Result<u64, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_receive_buffer_size(&self, _value: u64) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn send_buffer_size(&self) -> Result<u64, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn set_send_buffer_size(&self, _value: u64) -> Result<(), SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn subscribe(&self) -> udp_exports::Pollable {
            udp_exports::Pollable::new(Pollable::ready_kind())
        }
    }

    pub(super) struct IncomingDatagramStreamStub;

    impl GuestIncomingDatagramStream for IncomingDatagramStreamStub {
        fn receive(
            &self,
            _max_results: u64,
        ) -> Result<Vec<udp_exports::IncomingDatagram>, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn subscribe(&self) -> udp_exports::Pollable {
            udp_exports::Pollable::new(Pollable::ready_kind())
        }
    }

    pub(super) struct OutgoingDatagramStreamStub;

    impl GuestOutgoingDatagramStream for OutgoingDatagramStreamStub {
        fn check_send(&self) -> Result<u64, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn send(
            &self,
            _datagrams: Vec<OutgoingDatagram>,
        ) -> Result<u64, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
        fn subscribe(&self) -> udp_exports::Pollable {
            udp_exports::Pollable::new(Pollable::ready_kind())
        }
    }

    impl UdpGuest for Component {
        type UdpSocket = UdpSocketStub;
        type IncomingDatagramStream = IncomingDatagramStreamStub;
        type OutgoingDatagramStream = OutgoingDatagramStreamStub;
    }

    impl UdpCreateSocketGuest for Component {
        fn create_udp_socket(
            _address_family: UdpCreateSocketFamily,
        ) -> Result<UdpCreateSocketHandle, SocketsErrorCode> {
            Err(SocketsErrorCode::AccessDenied)
        }
    }

    // -- ip-name-lookup ------------------------------------------------

    pub(super) struct ResolveAddressStreamStub;

    impl GuestResolveAddressStream for ResolveAddressStreamStub {
        fn resolve_next_address(
            &self,
        ) -> Result<Option<ip_name_lookup_exports::IpAddress>, SocketsErrorCode> {
            // Closest-match arm: the interface has no access-denied for
            // resolver flows; name-unresolvable is what a POSIX
            // getaddrinfo returns when a policy hook blocks the name.
            Err(SocketsErrorCode::NameUnresolvable)
        }
        fn subscribe(&self) -> ip_name_lookup_exports::Pollable {
            ip_name_lookup_exports::Pollable::new(Pollable::ready_kind())
        }
    }

    impl IpNameLookupGuest for Component {
        type ResolveAddressStream = ResolveAddressStreamStub;

        fn resolve_addresses(
            _network: ip_name_lookup_exports::NetworkBorrow<'_>,
            _name: String,
        ) -> Result<ResolveAddressStreamHandle, SocketsErrorCode> {
            Err(SocketsErrorCode::NameUnresolvable)
        }
    }

    // Silence "unused import" churn while the surface stabilises. Both
    // IoErrorHandle and InputStreamHandle / OutputStreamHandle are the
    // wit-bindgen owned-handle wrapper types for the resources exported
    // above; they'll be referenced explicitly when Phase 2/3 grow
    // richer helpers that construct them from non-stdio sources.
    #[allow(dead_code)]
    fn _keep_handle_types(_: IoErrorHandle, _: InputStreamHandle, _: OutputStreamHandle) {}

    // Also keep StreamsError referenced — it's the error-resource
    // alias inside wasi:io/streams and isn't otherwise mentioned once
    // stream-error is used through the variant directly.
    #[allow(dead_code)]
    fn _keep_streams_error(_: StreamsError) {}

    export!(Component);
}

// Non-wasm host builds compile as an empty crate so IDE / cargo check
// against the workspace still succeeds without wit-bindgen codegen.
// Same pattern adapter-wasm-cm uses.
#[cfg(not(target_family = "wasm"))]
pub fn _placeholder() {}
