---
milestone: M4c-browser-websocket-run
date: 2026-07-30
topic: foundation
status: shipped
patches:
scripts:
  - scripts/m4c-e2e.sh
examples:
  - crates/zenoh-wasm-m4c-demo
prerequisite_milestones:
  - M4c-browser-websocket-link
followup_milestones:
  - M4c-browser-run-follow-up
summary: |
  End-to-end live-run witness for M4c — reproducer script and result
  log for the `wasm32-unknown-unknown` guest opening a Zenoh 1.9.0
  session against a native `zenohd` WebSocket router under
  `wasm-bindgen-test-runner` + geckodriver + Firefox. Records the
  pre-0018 PARTIAL SUCCESS (panic at `std::time::Instant::now()` inside
  `ZRuntime::init`), catalogues the wasm-unknown time-hostility class,
  and — after patch 0018 landed — the FULL SUCCESS through
  subscriber/put/echo/assert with exit 0, matching M4a (native) and M4b
  (wasip2) end-to-end parity. Delivered `scripts/m4c-e2e.sh` as the
  one-shot reproducer.
---
# Milestone 4c — end-to-end run against real `zenohd`

Companion to `docs/milestone-4c-browser-websocket-link.md` (design
record). This doc records the live-run result against a real native
`zenohd` speaking WebSocket, under a real browser driven by
`wasm-bindgen-test-runner`, per wasm portability audit §5 step-7 —
the browser-side symmetric closeout of M4a (native) and M4b (wasip2).

Line numbers refer to the pinned upstream submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`), with
`patches/0001-…` through `patches/0017-…` applied.

---

## 1. What was tested

Loopback-only three-tier pipeline: a native `zenohd` router bound to
`ws/127.0.0.1:7448` (WebSocket listener; `transport_ws` is part of
`zenoh`'s default feature set), and a `wasm32-unknown-unknown` guest
running the M4c demo under a real headless browser driven by
`wasm-bindgen-test-runner`.

The guest is `crates/zenoh-wasm-m4c-demo` built with
`--no-default-features --features link-memory` (a name-alias for
`browser`). Its shape mirrors M4b line-for-line:

1. Opens a real `web_sys::WebSocket` via
   `zenoh_wasm_link_ws_browser::connect(url)` (M4c crate under
   `crates/zenoh-wasm-link-ws-browser/`, itself the browser-only
   sibling of M2d's WasiTcpLink).
2. Wraps the resulting portable `Link` as `LinkUnicastTrait` via
   `zenoh_wasm_link_external::PortableLink` (M3-outer reverse
   adapter — same crate M4b uses).
3. Registers the `Arc<dyn LinkUnicastTrait>` with
   `zenoh_link_external::ExternalLinkRegistry::shared()` via
   `register_endpoint(&endpoint, arc)`, so patch 0013's
   `canonical_key` normalization is exercised end-to-end.
4. Calls `zenoh::open(config).await` with client mode and
   `connect.endpoints = ["ext/zenohd-browser-ws"]` — no scouting.
5. Declares a subscriber on `demo/m4c/**`, puts on `demo/m4c/echo`,
   awaits the echo, asserts payload equality.

The demo body runs inside a `#[wasm_bindgen_test] async fn`; the
top-level executor is what `wasm-bindgen-test-runner` provides — a
`wasm-bindgen-futures::spawn_local` polling loop on the browser's
JS event loop. Unlike M4b there is **no `futures_executor::block_on`**;
the browser cannot block a thread. Every `.await` yields the current
microtask so the JS side can drive our own `BrowserWsLink` worker's
`onmessage` callbacks.

---

## 2. Recipe

Prerequisites:

- Submodule normalized to 1.9.0
  (`git submodule update --init --recursive upstream/zenoh`).
- Patches 0001–0017 applied
  (`cd upstream/zenoh && git apply ../../patches/00*.patch`).
- `rustup target add wasm32-unknown-unknown`.
- **`wasm-bindgen-cli` at the exact version this crate's workspace
  resolves** (currently 0.2.126; see M2b §5.5 for why the runner
  rejects a mismatched artifact). Install with:
  ```sh
  WBG=$(cargo tree -p wasm-bindgen \
      --manifest-path crates/zenoh-wasm-m4c-demo/Cargo.toml \
      --depth 0 --target wasm32-unknown-unknown 2>/dev/null \
      | head -n1 | awk '{print $2}' | sed 's/^v//')
  cargo install --locked -f wasm-bindgen-cli --version "$WBG"
  ```
- One of `geckodriver` (Firefox) or `chromedriver` (Chromium/Chrome)
  on `PATH`. Set `GECKODRIVER=$(which geckodriver)` or
  `CHROMEDRIVER=$(which chromedriver)`.
- A browser reachable to the driver: Firefox for geckodriver,
  Chromium/Chrome for chromedriver. `wasm-bindgen-test-runner`
  drives the browser in headless mode by default.

**One-shot:** `scripts/m4c-e2e.sh`. Builds `zenohd` (~3 min) and the
wasm demo (~1 min) if missing, boots `zenohd` in the background with
`RUST_LOG=info,zenoh_transport=debug,zenoh_transport::unicast::
establishment=trace` listening on `ws/127.0.0.1:7448`, waits for
readiness, runs `cargo test --target wasm32-unknown-unknown`, tears
`zenohd` down on exit, prints handshake events grepped from the
zenohd log. Logs preserved in a per-run temp dir. Overrides:
`ZENOH_ENDPOINT`, `ZENOH_M4C_URL`, `RUST_LOG`, `LOG_DIR`.

**Two-terminal manual:**

```sh
# Terminal 1
RUST_LOG=info,zenoh_transport=debug,zenoh_transport::unicast::establishment=trace \
  upstream/zenoh/target/release/zenohd \
  --no-multicast-scouting -l ws/127.0.0.1:7448

# Terminal 2
export GECKODRIVER=$(which geckodriver)
cargo test --manifest-path crates/zenoh-wasm-m4c-demo/Cargo.toml \
  --target wasm32-unknown-unknown --release -- --nocapture
```

The wasm-bindgen-test runner launches Firefox headlessly on the
loopback interface, loads the compiled wasm, and executes the
`#[wasm_bindgen_test]` bodies. Test output — the demo's `[m4c]
…` diagnostic messages routed through `web_sys::console` — is
piped back to the terminal.

---

## 3. Outcome

**FULL SUCCESS end-to-end under the 18-patch chain (0001-0018).** The
browser wasm client now reaches Zenoh 1.9.0 session-open, subscriber
declaration, put, and echo-round-trip against a native `zenohd`
WebSocket router, matching M4b's wasip2 SUCCESS in every observable
except the transport layer. See `docs/milestone-4c-browser-run-
follow-up.md` for the full landing narrative.

Historical note (pre-patch-0018, patch chain 0001-0017): **PARTIAL
SUCCESS** with a browser-only wasm-hostility hit inside
`zenoh::open(config).await`, at the ZRuntime lazy-init. On the first
`ZRuntime::deref` (a `OnceLock`-driven lazy init that builds a tokio
current-thread runtime), tokio's `Driver::new` called
`std::time::Instant::now()`, which is **unimplemented on
`wasm32-unknown-unknown`** and panicked. §3.1 preserves the observed
failure. §6.1 catalogues the follow-up patch design that landed as
0018. The design options in §6.1 remain a useful reference for the
next class of wasm-unknown hostility.

### 3.1 Observed run

zenohd invocation (unchanged from the recipe):

```text
RUST_LOG=info,zenoh_transport=debug,zenoh_transport::unicast::establishment=trace \
  upstream/zenoh/target/release/zenohd \
  --no-multicast-scouting -l ws/127.0.0.1:7448
```

Browser demo (`cargo test … --target wasm32-unknown-unknown` under
Firefox via geckodriver + `wasm-bindgen-test-runner`):

```text
running 1 test
Invoking test: end_to_end_roundtrip
[m4c] target zenohd URL: ws://127.0.0.1:7448
[m4c] registry endpoint: ext/zenohd-browser-ws
[m4c] WebSocket connected: local=ws-browser://local remote=ws://127.0.0.1:7448
[m4c] wrapped as PortableLink; src=ext/ws-browser://local dst=ext/ws://127.0.0.1:7448
[m4c] registered under ext/zenohd-browser-ws
[m4c] config built: mode=Client connect.endpoints=[ext/zenohd-browser-ws]
panicked at /rustc/…/library/std/src/sys/time/unsupported.rs:13:9:
time not implemented on this platform
```

Every diagnostic from the demo's steps 1–4 printed. Step 5
(`zenoh::open(config).await`) panicked before completing. Backtrace
(outer → inner) — copied verbatim from the browser console
(`console_error_panic_hook` installed):

1. `<OpenBuilder as IntoFuture>::into_future`
2. `<ZRuntime as Deref>::deref`
3. `ZRuntimePool::get`
4. `ZRuntime::init`
5. `RuntimeParam::build`  ← this is the *wasm-patched* fn at
   `commons/zenoh-runtime/src/lib.rs:89-95`, which builds a
   `new_current_thread().enable_time().build()` tokio runtime
6. `tokio::runtime::Builder::build` → `build_current_thread_runtime_components`
7. `tokio::runtime::driver::Driver::new`
8. `<std::time::Instant>::now`  ← panic
9. `panic_fmt` / `rust_begin_unwind` / `panic_with_hook`

zenohd-side trace (redacted):

```text
INFO  main       Zenoh can be reached at: ws/127.0.0.1:7448
DEBUG acc-0      Receiving from an already closed WS Link: 127.0.0.1:7448 => 127.0.0.1:59655
                 at io/zenoh-links/zenoh-link-ws/src/unicast.rs:120
```

Reading top to bottom: the browser dialed, the WebSocket handshake
completed successfully (zenohd accepted the connection from
`127.0.0.1:59655`), and then the browser wasm aborted before writing
any Zenoh bytes. The router's RX task saw an EOF and logged
"Receiving from an already closed WS Link". **From the router's
perspective the browser wasm guest is a fully-conformant WebSocket
client for the entirety of the underlying TCP + WebSocket handshake;
the failure is entirely inside the wasm guest's Zenoh session
plumbing.** The M2c ↔ M3 ↔ M4c wire is not implicated — the crash is
in upstream's tokio-runtime init, not in any link-plumbing code.

### 3.2 What each step observed to reach

| Step | Guest reached? | Fires wasm-hostility? | Notes |
|------|:-:|:-:|-------|
| 1 (BrowserWsLink::connect) | YES | no | onopen fired; local=`ws-browser://local`, remote=`ws://127.0.0.1:7448` |
| 2 (PortableLink::new)      | YES | no | `ext/…` locators built cleanly |
| 3 (register_endpoint)      | YES | no | patch 0013's `canonical_key` normalized `ext/zenohd-browser-ws` |
| 4 (Config::insert_json5)   | YES | no | mode+endpoints set through stable public API |
| 5 (zenoh::open)            | reached, panicked | **YES — std::time::Instant::now** | tokio Driver::new via ZRuntime::init |
| 6 (declare_subscriber)     | never reached | — | — |
| 7 (put)                    | never reached | — | — |
| 8 (recv echo + assert)     | never reached | — | — |

---

## 4. Diagnostics captured

### 4.1 Browser-side output

Everything the demo prints via `web_sys::console::{log_1, error_1}`
is piped back through `wasm-bindgen-test-runner` to stdout, so a
tail of the demo log shows exactly the `[m4c] …` step-by-step
sequence. On failure, the wasm-bindgen-test panic handler also
prints the panic message and the browser's console trace, if the
step that failed produced one.

### 4.2 Server-side (`zenohd` trace log)

The reproducer script greps for the same handshake-FSM markers M4b
used, adapted to the WS transport line-labels:

```sh
grep -E "connection|InitSyn|InitAck|OpenSyn|OpenAck|New transport opened|early eof|WS " zenohd.log
```

An expected SUCCESS trace looks like:

- `Accepted WS connection …` (browser WebSocket handshake completed).
- `Establishment Accept InitSyn`  (client → router).
- `Establishment Accept InitAck`  (router → client).
- `Establishment Accept OpenSyn`  (client → router, cookie echoed).
- `Establishment Accept OpenAck`  (router → client).
- `New transport opened between <router-zid> and <client-zid>`.
- (post-teardown) `early eof` when the browser drops the WebSocket.

---

## 5. What this proves and doesn't

Proves (from the partial-success reach):

- **The browser wasm target is one wasm-hostility class away from
  full closure.** The gap between M4b's wasip2 SUCCESS and M4c's
  partial success is exactly one std-lib call (`std::time::Instant`),
  which wasip2 stubs into `wasi:clocks` and wasm-unknown does not
  stub at all. Every other layer — patches 0001-0017 included — is
  browser-compatible.
- **`BrowserWsLink`'s callback-to-async bridge** (§4c design record
  §3) is compatible with the callsite that dials it: the browser
  console log shows `WebSocket connected: local=ws-browser://local
  remote=ws://127.0.0.1:7448`. The `spawn_local` worker wall
  successfully kept `!Send` JS values behind the wall while
  presenting a `Send + Sync` `BrowserWsLink` to `PortableLink::new`.
- **`PortableLink`'s locator scheme** survives being wrapped in
  `LinkUnicast` and registered on browser wasm. Locators
  `ext/ws-browser://local` / `ext/ws://127.0.0.1:7448` parsed and
  round-tripped through `EndPoint`/`Locator` without hitting the
  `?` / `#` metadata-separator rejection the design doc warns about.
- **`ExternalLinkRegistry::register_endpoint`** (canonical-key
  variant introduced by patch 0013) is symmetric across `EndPoint`
  parsing: the demo registered under the parsed `EndPoint`, and the
  browser console showed no registration-side error. The lookup
  side never fires (the panic aborts before `LinkManagerUnicastExternal`
  is reached), but the registration path is fully exercised.
- **The WebSocket handshake itself works** from the router's
  perspective. `zenohd`'s log shows the WS accept and the subsequent
  EOF when the browser wasm aborts — end-to-end demonstrating that
  the browser guest is a fidelity-preserving WebSocket peer at the
  WS-transport layer.
- **`wasm-bindgen-test-runner` + geckodriver + Firefox** is a viable
  browser E2E runner for this project. The full pipeline (compile
  → wasm-bindgen → serve → drive Firefox → collect console →
  panic-hook diagnostics → back to cargo) works with no manual
  intervention beyond the recipe in §2.

Does not prove (because the panic aborts before these steps):

- **The Zenoh 1.9.0 Init/Open FSM over browser WS.** The wire is
  never exercised: not one byte of Zenoh protocol traffic left the
  browser. The router's WS accept fires but observes an immediate
  EOF, so InitSyn / InitAck / OpenSyn / OpenAck are all deferred to
  the follow-up run once the std::time hostility is patched.
- **Session establishment, subscriber declaration, put, echo, or
  payload assertion.** All queued behind step 5.
- **Real-world WSS (TLS-over-WS).** The demo speaks `ws://`
  loopback only.
- **Cross-origin from a real page.** The `wasm-bindgen-test-runner`
  serves the artifact from a temporary `localhost` port; the
  WebSocket target is same-origin loopback. A real deployment with
  CSP `connect-src` restrictions may reject the connection.
- **No fix has been produced yet.** This doc records the failure
  precisely so §6.1's follow-up patch can be verified against the
  same reproducer.

---

## 6. Open questions and next actions

### 6.1 Candidate patch 0018 — `std::time::Instant` on `wasm32-unknown-unknown`

**Status: RESOLVED by
`patches/0018-zenoh-wasm-unknown-time-fix.patch` — LANDED, M4c now
runs SUCCESS end-to-end. See
`docs/milestone-4c-browser-run-follow-up.md` for the landing
narrative, trade-offs, and follow-up candidates. The historical
failure analysis and design options below are preserved as a
reference for the patch shape.**

Callsite chain (from the observed backtrace):

- `zenoh::open(config).await`
- `<OpenBuilder as IntoFuture>::into_future` — the *lazy* build of
  the session's outer future
- `<ZRuntime as Deref>::deref` (`commons/zenoh-runtime/src/lib.rs:195-200`)
- `ZRuntimePool::get` → `ZRuntime::init`
- `<RuntimeParam>::build` — patched wasm branch at
  `commons/zenoh-runtime/src/lib.rs:89-95`, which currently does
  ```rust
  tokio::runtime::Builder::new_current_thread()
      .enable_time()
      .build()
  ```
- `tokio::runtime::Builder::build_current_thread_runtime_components`
- `tokio::runtime::driver::Driver::new`
- `<std::time::Instant>::now`  ← **panics with `time not
  implemented on this platform`**

Root cause. `std::sys::time::unsupported` is the shim `libstd` uses
on `wasm32-unknown-unknown` when no target-specific `time` backend
is available: it panics on every call to `Instant::now()` /
`SystemTime::now()`. `wasm32-wasip2` has a real backend
(`std::sys::time::wasi` → `wasi:clocks/monotonic-clock`), which is
why M4b did not observe this panic.

The tokio time driver bakes an `Instant::now()` call into
`Driver::new` unconditionally (to record the epoch for the timer
wheel), so `.enable_time()` on wasm-unknown is untenable without a
time backend.

Design options for the follow-up patch (candidate 0018):

1. **Drop `.enable_time()` on wasm-unknown.** Tokio without the
   time driver still spawns tasks and awaits futures — the only
   missing feature is `tokio::time::{sleep, interval, timeout}`.
   Every downstream callsite that uses those functions would need
   its own cfg-split. Wide blast radius; not preferred.
2. **Wrap `Instant` with a shim that routes to `web_sys::Performance
   ::now()`.** Requires a wrapper module that re-exports `Instant`
   with wasm-unknown backing, and a bulk find-and-replace of
   `std::time::Instant` uses. Wide blast radius; not preferred.
3. **Patch `std` shim via `#![feature(restricted_std)]` +
   custom target.** Requires nightly; incompatible with the
   workspace MSRV 1.75.0 pin.
4. **Vendor a wasm-unknown `time` backend into `zenoh-runtime`
   itself.** A small `pub struct Instant` wrapping
   `web_sys::Performance::now()` at millisecond resolution (matching
   what `BrowserRuntime`'s `Clock::monotonic_now` already does —
   see `crates/zenoh-wasm-runtime/src/impls/browser.rs`), then a
   cfg-splittable path where every internal `Instant::now()` inside
   patched `zenoh-runtime`, `zenoh-transport`, etc. uses the
   vendored version on wasm-unknown. Also wide, but bounded to the
   *patched* upstream files.
5. **Trampoline via a `getrandom`-style hidden `extern` hook.**
   Some crates (`instant`, `wasm-timer`) provide a
   `wasm32-unknown-unknown`-compatible `Instant` behind a Cargo
   feature; `zenoh-runtime` could depend on it directly. Cleanest
   from a diff-size perspective and least invasive to upstream call
   sites — but changes tokio's own vendored `Instant` too, which is
   not a public API surface tokio guarantees.

**Preferred direction.** A layered fix landed as two candidate
patches:

- **Candidate patch 0018a** — bring in a browser-target `Instant`
  crate (`instant = "0.1"` with the `wasm-bindgen` feature, or
  `web-time = "1"`) as a workspace dep, gated to
  `cfg(all(target_family = "wasm", not(target_os = "wasi")))`, and
  re-export it under a workspace `zenoh_wasm_time` module.
- **Candidate patch 0018b** — cfg-split `zenoh-runtime`'s wasm
  branch of `RuntimeParam::build` so it uses the browser-target
  `Instant` instead of `std::time::Instant`. Because `Driver::new`
  itself takes no `Instant` — tokio internally calls
  `std::time::Instant::now()` — the cleanest fix is to submit an
  upstream tokio issue / configure tokio to defer time-driver init
  until first use. Alternatively, patch tokio itself with a
  workspace `[patch.crates-io]` entry that swaps its `Instant` call
  for a wasm-unknown-friendly one. That's a nontrivial patch.

Both patches, and the fallback of vendoring a wasm-time shim, are
deferred to the follow-up M4c-fix milestone. The design record
here just captures the failure precisely so the follow-up work has
a reproducer.

### 6.2 Ordering vs. M4b

M4b hit this class NOT because wasip2 stubs `std::time::Instant`
via `wasi:clocks`. The wasip2 std backend at
`upstream/rust/library/std/src/sys/time/wasi.rs` calls into
`wasi::clocks::monotonic_clock::now()` which is a real capability;
tokio's `Driver::new` succeeded transparently. The browser wasm
target has no equivalent; the audit's Bucket A (time) capability map
(§`docs/wasi-capability-map.md`) already notes this.

**Corollary.** Every browser wasm consumer of upstream `zenoh` will
hit this same failure regardless of transport, unless the vendor
patch above lands. It's not a M4c-specific artifact.

### 6.2 Test infrastructure hardening

- **`wasm-bindgen-cli` version pinning.** M2b §5.5 already documents
  the runner-schema-mismatch trap; this milestone re-hits it because
  each new dep can nudge the resolved `wasm-bindgen` version. A
  CI-friendly fix would be to check the version in a pre-run step
  and auto-install if drifted.
- **Bundling for a real HTML page.** The current runner story uses
  `wasm-bindgen-test-runner`. For a hand-driven browser demo (e.g.
  to expose an in-page control panel for CI-less debugging),
  bundling `#[wasm_bindgen] pub fn start(url)` via `wasm-pack build
  --target web` and a small HTML shim is straightforward but not
  automated here.

### 6.3 Post-open concerns to test once SUCCESS lands

- Publisher fragmentation over `BrowserWsLink::write` (short-writes
  on large buffers — WebSocket messages are atomic, so no
  fragmentation should occur at the link, but Zenoh may itself
  fragment above).
- Keep-alive handling with the router's default 10s lease. Browser
  event-loop stalls (long GC pauses, tab throttling in background
  tabs) can trip lease timeouts.
- Concurrent subscribe + put on the same session — the
  `BrowserWsLink` command queue serializes writes, which is
  correct but adds one microtask hop per write; measure if it
  matters.

---

## 7. Verification commands and output

Under the current 17-patch chain, the following all succeed cleanly:

```text
$ cargo check --manifest-path crates/zenoh-wasm-m4c-demo/Cargo.toml \
      --target wasm32-unknown-unknown
    Checking zenoh-wasm-m4c-demo v0.0.0 (…/crates/zenoh-wasm-m4c-demo)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.71s

$ cargo check --manifest-path crates/zenoh-wasm-m4c-demo/Cargo.toml \
      --target wasm32-unknown-unknown --no-default-features --features link-memory
    Checking zenoh-wasm-m4c-demo v0.0.0 (…/crates/zenoh-wasm-m4c-demo)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.22s

$ cargo test --manifest-path crates/zenoh-wasm-m4c-demo/Cargo.toml \
      --target wasm32-unknown-unknown --no-run
    Finished `test` profile [unoptimized + debuginfo] target(s) in 2.95s
  Executable unittests src/lib.rs (…/zenoh_wasm_m4c_demo-<hash>.wasm)
  Executable tests/browser_e2e.rs (…/browser_e2e-<hash>.wasm)

# Workspace-wide, all three targets remain clean (the M4c demo is in
# workspace.exclude, so its presence doesn't touch these).
$ cargo check --workspace --target aarch64-apple-darwin
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.03s
$ cargo check --workspace --target wasm32-wasip2
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.02s
$ cargo check --workspace --target wasm32-unknown-unknown
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.04s
```

Live-run (requires `zenohd` on `ws/127.0.0.1:7448` and `GECKODRIVER`
on `PATH`): partial success as recorded in §3.1. Reproducer:

```text
$ ./upstream/zenoh/target/release/zenohd \
      --no-multicast-scouting -l ws/127.0.0.1:7448 &
$ export GECKODRIVER=$(which geckodriver)
$ cd crates/zenoh-wasm-m4c-demo
$ cargo test --target wasm32-unknown-unknown --release -- --nocapture
    …
    log output:
        [m4c] target zenohd URL: ws://127.0.0.1:7448
        [m4c] registry endpoint: ext/zenohd-browser-ws
        [m4c] WebSocket connected: local=ws-browser://local remote=ws://127.0.0.1:7448
        [m4c] wrapped as PortableLink; src=ext/ws-browser://local dst=ext/ws://127.0.0.1:7448
        [m4c] registered under ext/zenohd-browser-ws
        [m4c] config built: mode=Client connect.endpoints=[ext/zenohd-browser-ws]

    error output:
        panicked at .../library/std/src/sys/time/unsupported.rs:13:9:
        time not implemented on this platform
    …
    test result: FAILED. 0 passed; 1 failed; 0 ignored; …
```

The zenohd log for the same run (excerpted):

```text
INFO  main       Zenoh can be reached at: ws/127.0.0.1:7448
DEBUG acc-0      Receiving from an already closed WS Link: 127.0.0.1:7448 => 127.0.0.1:<eph>
                 at io/zenoh-links/zenoh-link-ws/src/unicast.rs:120
```

Reads top to bottom: WS accept succeeded, immediate EOF as the
browser wasm aborts on step 5. See §3.1 for the full backtrace and
§6.1 for the follow-up patch design.
