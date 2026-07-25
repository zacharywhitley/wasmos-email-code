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

// wit-bindgen 0.60's generated tree references raw `unsafe extern`
// symbols, uses under_score-heavy naming clippy pedantic dislikes,
// and produces no doc comments. Silence the noise at the crate root
// (same allow set adapter-wasm-cm and every wasi-rs -cm crate uses);
// the manual impl below still sees the workspace lints.
#![allow(missing_docs, unsafe_op_in_unsafe_fn, clippy::all, clippy::pedantic)]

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
    use browser::process::args as browser_args;
    use browser::process::env as browser_env;
    use browser::process::exit as browser_exit;
    use browser::stdio::stderr as browser_stderr;
    use browser::stdio::stdin as browser_stdin;
    use browser::stdio::stdout as browser_stdout;
    use browser::stdio::types::IoError as BrowserIoError;
    use browser::time::monotonic as browser_monotonic;
    use browser::time::wall as browser_wall;

    // -- WASI exports (types + Guest traits) -------------------------------
    use exports::wasi::cli::environment::Guest as EnvironmentGuest;
    use exports::wasi::cli::exit::Guest as ExitGuest;
    use exports::wasi::cli::stderr::{Guest as StderrGuest, OutputStream as CliStderrStream};
    use exports::wasi::cli::stdin::{Guest as StdinGuest, InputStream as CliStdinStream};
    use exports::wasi::cli::stdout::{Guest as StdoutGuest, OutputStream as CliStdoutStream};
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
    use exports::wasi::random::random::Guest as RandomGuest;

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
    // wasi:io/poll — always-ready pollable.
    //
    // The wasm-side boundary into browser JS is sync in Phase 1 — every
    // I/O has already completed by the time the guest calls `read` or
    // `write`, so `ready()` is unconditionally true and `block()` is a
    // no-op. `poll()` returns every index it was handed (all sources
    // are ready). This is the correct sync-shim reading of a wasi:io
    // pollable per the wasi:io/poll docstring ("Return the readiness
    // of a pollable. This function never blocks.").
    //
    // Phase 2 (async browser:fetch + async sleep) replaces this with
    // real pollable state.
    // =====================================================================

    pub(super) struct Pollable;

    impl GuestPollable for Pollable {
        fn ready(&self) -> bool {
            true
        }
        fn block(&self) {
            // Intentionally a no-op. Every browser primitive imported
            // here has already completed by the time the guest calls
            // `subscribe` on the underlying stream — see module docs.
        }
    }

    impl PollGuest for Component {
        type Pollable = Pollable;

        fn poll(input: Vec<poll_exports::PollableBorrow<'_>>) -> Vec<u32> {
            // Every pollable is always ready; hand back the full index
            // range so the caller sees every source as complete on the
            // first poll.
            (0..input.len() as u32).collect()
        }
    }

    #[allow(dead_code)]
    fn new_ready_pollable() -> PollableHandle {
        // Kept for the subscribe-* bodies on wasi:clocks/monotonic-clock
        // when the browser:time async-sleep -> pollable plumbing lands
        // in Phase 1.1. See the MonotonicGuest impl below.
        PollableHandle::new(Pollable)
    }

    fn new_ready_streams_pollable() -> StreamsPollable {
        StreamsPollable::new(Pollable)
    }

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

    #[derive(Clone, Copy)]
    enum InputKind {
        Stdin,
    }

    pub(super) struct InputStream {
        kind: InputKind,
    }

    impl InputStream {
        fn stdin() -> Self {
            Self { kind: InputKind::Stdin }
        }

        fn browser_read(&self, max_len: u32) -> Result<Vec<u8>, StreamError> {
            match self.kind {
                InputKind::Stdin => browser_stdin::read(max_len).map_err(browser_err_to_stream_err),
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

    #[derive(Clone, Copy)]
    enum OutputKind {
        Stdout,
        Stderr,
    }

    pub(super) struct OutputStream {
        kind: OutputKind,
    }

    impl OutputStream {
        fn stdout() -> Self {
            Self { kind: OutputKind::Stdout }
        }
        fn stderr() -> Self {
            Self { kind: OutputKind::Stderr }
        }

        fn browser_write(&self, bytes: &[u8]) -> Result<u32, StreamError> {
            match self.kind {
                OutputKind::Stdout => {
                    browser_stdout::write(bytes).map_err(browser_err_to_stream_err)
                }
                OutputKind::Stderr => {
                    browser_stderr::write(bytes).map_err(browser_err_to_stream_err)
                }
            }
        }
    }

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
    // wasi:clocks/monotonic-clock — bridge to browser:time/monotonic.
    //
    // now / resolution are direct sync bounces. subscribe-instant and
    // subscribe-duration trap: constructing a real timer-backed
    // pollable requires an async sleep primitive on browser:time,
    // which the audit calls Blocker #1 (browser-wit gap #2 in the
    // sibling agent's scope). Once browser:time.sleep lands, both
    // subscribe-* bodies land alongside it.
    // =====================================================================

    impl MonotonicGuest for Component {
        fn now() -> u64 {
            browser_monotonic::now()
        }

        fn resolution() -> u64 {
            browser_monotonic::resolution()
        }

        fn subscribe_instant(_when: u64) -> MonotonicPollable {
            unimplemented!(
                "browser-wasi Phase 1: subscribe-instant blocked-pending browser-wit \
                 async-sleep primitive (audit blocker #1 / browser:time growth)."
            );
        }

        fn subscribe_duration(_when: u64) -> MonotonicPollable {
            unimplemented!(
                "browser-wasi Phase 1: subscribe-duration blocked-pending browser-wit \
                 async-sleep primitive (audit blocker #1 / browser:time growth)."
            );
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
