---
milestone: M4c-browser-websocket-link
date: 2026-07-30
topic: foundation
status: shipped
patches:
scripts:
examples:
  - crates/zenoh-wasm-link-ws-browser
prerequisite_milestones:
  - M4b-wasip2-tcp-interop
  - M3-outer-reverse-adapter
followup_milestones:
  - M4c-browser-websocket-run
summary: |
  Browser WebSocket link crate — `crates/zenoh-wasm-link-ws-browser`
  implements the M2a `Link` trait over `web_sys::WebSocket` for
  `wasm32-unknown-unknown`, bridging callback-driven
  `onopen`/`onmessage`/`onclose`/`onerror` events to `async fn` via
  `oneshot` and `async_channel`, with a `spawn_local` worker task that
  hides `!Send` JS handles behind a channel wall so the outer
  `BrowserWsLink` stays `Send + Sync` under the default `send` feature.
  First non-memory `Link` implementation on the browser target and the
  third overall; `is_streamed = false` preserves WebSocket message
  boundaries via leftover buffering, matching upstream `LinkUnicastWs`.
---
# Milestone 4c — Browser WebSocket Link implementation

Status: prototype landed as `crates/zenoh-wasm-link-ws-browser`. Second
non-memory implementation of the [`Link`] trait from
`docs/milestone-2-link-abstraction.md` §5.3, and the first that targets
`wasm32-unknown-unknown` — the browser wasm environment. Compiles clean
under all three of the workspace's targets; test binary compiles under
`cargo test --target wasm32-unknown-unknown --no-run`.

---

## 1. Framing

Milestone 2a (`crates/zenoh-wasm-link`, §5.3) already reserved the
shape for this crate:

> **WebSocket via `wasm-bindgen` (future milestone).** Browser target
> `wasm32-unknown-unknown`. Wraps `web_sys::WebSocket`; send is
> straightforward, receive uses an `mpsc` channel filled by an
> onmessage handler installed on construction. `is_streamed = false`
> (WebSocket delivers whole messages, boundaries preserved).
> `is_reliable = true`. `local_addr` is unavailable in browser (returns
> `"ws:local"`); `remote_addr` returns the URL passed at construction.

The wasi-capability-map document (§4c) reinforces the choice:

> **WebSocket-as-link.** Browser `WebSocket` API. No `wasi-websocket`
> proposal exists at time of writing (unverified). Browser only.

WebSocket is now on the critical path because milestone 2b landed the
`BrowserRuntime` — the browser wasm target has a working `Runtime`,
`Clock`, and `Random` triple. That unblocks concrete browser-target
transports; WebSocket is the first because (a) it is what upstream
`zenohd` already speaks natively (`ws://` / `wss://` `Locator`s), so
it lets the browser guest interop against an unmodified router, and
(b) among the browser-only link candidates (WebSocket, WebTransport,
MessagePort — audit §4c) it is the most broadly-deployed and the one
Zenoh's `Locator` grammar already covers.

Nothing here touches `upstream/zenoh/` or any other outer crate; the
new crate joins `[workspace.members]` as an ordinary member (no
`workspace.exclude` gymnastics — the browser deps are all browser-only
via `[target.'cfg(...)'.dependencies]`).

---

## 2. The callback-to-async problem

Browser WebSocket is fundamentally callback-driven:

- **`onopen`** fires when the WebSocket handshake completes.
- **`onmessage`** fires per inbound frame.
- **`onclose`** fires when either side closes (locally or remotely).
- **`onerror`** fires on protocol errors and (pre-open) on connection
  failure.

All four callbacks run on the browser's JS event loop, not from any
Rust `.poll` context. Our `Link` trait is `async fn`-shaped, and
downstream callers `.await` its methods on an executor. We therefore
need three separate bridges:

1. **Ctor callback → `async fn connect`.** The `onopen`/`onerror` pair
   is a one-shot handshake. Bridge with a `futures_channel::oneshot`
   whose sender lives inside an `Rc<RefCell<Option<_>>>` shared
   between the two closures; whichever fires first takes the sender,
   the other finds `None`.
2. **Per-message callback → `async fn read`.** `onmessage` fires
   repeatedly; each fire enqueues one message. Bridge with an
   `async_channel::unbounded::<Vec<u8>>` (same crate MemoryLink uses).
   The onmessage closure is the producer; `read` is the consumer.
3. **Local action → JS-side effect.** `write` and `close` need to call
   `WebSocket::send()` / `.close()` synchronously on the JS handle.
   The handle is `!Send`, so we can't stash it on the outer struct
   under the default `send` feature. Bridge by running the entire
   WebSocket lifetime inside a `spawn_local` "worker" task, and
   forwarding commands to it through another `async_channel`. The
   command payload carries a oneshot reply channel so the caller
   `await`s the JS-side result.

The design intent is: **every `!Send` value lives behind a
`spawn_local` wall; only `Send` payloads cross the channel boundary.**
That is the exact trick `BrowserRuntime` used for `Clock::sleep` in
M2b (§5.5, "Deviations from the original §5.3 design note", item 1),
and it lets `BrowserWsLink` be `Send + Sync` under the default `send`
feature without a `send_wrapper` dep or any `unsafe impl`. The
compile-time assertion at the bottom of `browser_impl.rs`
(`fn assert_send_sync<T: Send + Sync>()`) locks that invariant.

---

## 3. `send`-feature dance

The `send` Cargo feature is default-on across the workspace and
propagates through to `zenoh-wasm-link/send`, which makes the
`async_trait`-generated futures on `Link` methods `Send`-required.
For a `Link` impl to satisfy that:

- The impl struct's fields must be `Send + Sync` (so `&self`
  crosses `.await` under `Send` bounds).
- Every value the async body captures must be `Send`.

`web_sys::WebSocket`, `js_sys::Function`, and `wasm_bindgen::Closure`
are all `!Send`. Storing any of them on `BrowserWsLink` would make the
struct `!Send` and the impl unusable under `send`. Options considered:

| Option | Approach | Verdict |
|---|---|---|
| **(A) `SendWrapper<T>`** | Wrap the handle in a `send_wrapper::SendWrapper`, which pretends to be `Send` but panics on cross-thread access. | Ruled out — adds a dep with `unsafe impl Send`, and the panic behavior is invisible until it fires. |
| **(B) `unsafe impl Send`** | Assert manually that wasm32-unknown-unknown is single-threaded. | Ruled out — brittle, and future browser threading (SharedArrayBuffer + Workers) would make it unsound. |
| **(C) Worker task + channels** | Handle lives inside `spawn_local`; the struct holds only channel endpoints. | **Chosen.** Same shape BrowserRuntime uses; no `unsafe`, no `SendWrapper`; the compile-time `assert_send_sync::<BrowserWsLink>()` is the invariant. |
| **(D) Feature-gate off `send`** | Force browser callers to `--no-default-features`. | Ruled out — breaks the workspace convention that `send` is on by default and every impl matches. |

Option (C)'s cost is one extra `async_channel` round-trip per `write`
and `close`. On a single-threaded wasm executor the trip is cheap:
`spawn_local` tasks run cooperatively on the same executor as the
awaiter, so a `write` is a channel send + resume-worker + JS call +
channel send-back + resume-caller — all in the same microtask
sweep. On the read path there is no per-message round-trip; the
onmessage closure enqueues directly and the reader takes from the
queue.

---

## 4. `is_streamed = false` — the message-boundary decision

TCP is a byte-stream: bytes written on one side may split across
multiple reads on the other, or two writes may coalesce into one
read. WebSocket is not: `WebSocket::send(bytes)` on the peer maps 1:1
to `onmessage(event)` on this side, with `event.data` being the exact
byte sequence the peer sent (as a `Blob` by default, or an
`ArrayBuffer` if `binaryType == "arraybuffer"` — which we force at
connect time).

Our `Link` trait exposes byte-oriented `read(&mut [u8]) -> usize`, so
even a message-preserving transport has to answer: what happens if the
caller's buffer is smaller than an incoming message?

The impl answers with a **leftover buffer** (identical shape to
MemoryLink's `ReceiveState`): a message that doesn't fit is drained
across multiple reads, but no `read` ever *starts* mid-message. Two
consecutive `send`s from the peer therefore surface as two disjoint
read sequences — the caller can always tell where the first message
ended by consuming until the leftover drains and then noticing the
next `recv` returned a distinct chunk.

That preserves what `is_streamed = false` promises: **boundaries
between the peer's writes are preserved on this side.** Zenoh's
transport layer uses `is_streamed` to decide its own fragmentation
strategy — a datagram-shaped link doesn't need Zenoh's length-prefix
framing because the transport already frames — and returning `false`
lets the outer stack skip that layer. Same call the upstream
`LinkUnicastWs` makes; we deliberately match.

---

## 5. Testing story

Runtime tests need a real browser and a real WebSocket peer, which is
a bigger runner story than `cargo test` covers out of the box. The
milestone commits to:

1. **Compile-time proof.** `const _: fn() = || { fn
   assert_link<T: Link>(); assert_link::<BrowserWsLink>(); };` in
   `browser_impl.rs`. Fails at compile time if the trait shape drifts.
2. **Send-invariance proof.** `assert_send_sync::<BrowserWsLink>()`
   under `#[cfg(feature = "send")]`. Fails at compile time if a
   `!Send` field sneaks in.
3. **`wasm-bindgen-test` skeleton.** One test (`connect_bad_url_errors_cleanly`)
   that connects to a closed port and asserts the error shape. It
   compiles under `cargo test --target wasm32-unknown-unknown --no-run`
   with no runner installed; execution requires the runner recipe
   below.

Runner recipe (mirrors M2b §5.5 verbatim, with the crate name swapped):

```sh
# Match the wasm-bindgen version resolved for THIS target — the
# runner rejects artifacts built against a different version.
WBG=$(cargo tree -p wasm-bindgen \
    --manifest-path crates/zenoh-wasm-link-ws-browser/Cargo.toml \
    --depth 0 --target wasm32-unknown-unknown 2>/dev/null \
    | head -n1 | awk '{print $2}' | sed 's/^v//')
cargo install -f wasm-bindgen-cli --version "$WBG"

# Pick a driver.
export CHROMEDRIVER=$(which chromedriver)   # or:
export GECKODRIVER=$(which geckodriver)

# Wire the runner into .cargo/config.toml (not committed; the
# compile-check catches drift and the M2b design deliberately kept the
# runner out of CI):
#   [target.wasm32-unknown-unknown]
#   runner = "wasm-bindgen-test-runner"

cargo test -p zenoh-wasm-link-ws-browser \
    --target wasm32-unknown-unknown -- --nocapture
```

A future "real echo peer" test would either (a) run a co-located
websocket echo server (via a `spawn` from the runner harness) or (b)
exercise the impl against a running `zenohd` in `--listen ws/…` mode.
Both are deferred to a follow-up milestone that also tackles the
end-to-end M4d browser-zenohd interop story.

---

## 6. API shape

Two public items:

```rust
pub struct BrowserWsLink { /* opaque */ }

pub async fn connect(url: &str) -> Result<BrowserWsLink, LinkError>;
```

`connect` resolves on `onopen`. If `onerror` fires before `onopen` (or
if `WebSocket::new` throws synchronously — invalid URL, mixed-content
violation, blocked by a Content Security Policy directive), the future
resolves with `LinkError::Io` carrying the browser's error text.

`BrowserWsLink` implements the `Link` trait with:

- `mtu() -> u16::MAX` (matching MemoryLink, WasiTcpLink — the transport
  imposes no meaningful MTU visible to the guest).
- `local_addr() -> "ws-browser://local"`. The browser JS API does not
  expose the local 4-tuple for privacy reasons; the fixed placeholder
  is what the trait doc allows ("format is impl-defined; callers must
  not parse it").
- `remote_addr() -> <url>` where `<url>` is what the caller passed to
  `connect`.
- `is_reliable() -> true`, `is_streamed() -> false` (§4).
- `write` / `write_all` — one send per call (no fragmentation), atomic
  per WebSocket message.
- `read` / `read_exact` — pull from the inbound queue, honoring
  message boundaries via leftover buffering (§4).
- `close` — sends WebSocket close code 1000 ("Normal Closure"),
  idempotent via an `AtomicBool` swap guard (matching WasiTcpLink).

There is no listener half. The browser JS API does not expose an
inbound WebSocket accept — only servers (native `zenohd`, node.js
processes, etc.) do. Browser guests are always the WebSocket client.

---

## 7. Open questions

1. **No `local_addr` from the browser side.** The JS `WebSocket` API
   deliberately hides the 4-tuple: the guest has no way to learn the
   local port or the local IP. We return the fixed
   `"ws-browser://local"` string. This is consistent with the trait's
   `local_addr` doc ("format is impl-defined") but means every
   `BrowserWsLink` on a given page reports the same string.
   Followups: (a) accept it as-is; (b) mangle in a per-instance
   counter for debugging (`"ws-browser://local/N"`); (c) plumb a
   caller-supplied "identity" tag through `connect`. Not blocking;
   revisit at first debugging pain point.
2. **`bufferedAmount` and back-pressure.** `WebSocket.send()` always
   returns synchronously — the browser queues into `bufferedAmount`
   with no back-pressure signal to the guest. Under sustained
   over-send, `bufferedAmount` grows unbounded until either the
   browser tab is killed or the OS runs out of memory. Options:
   (a) do nothing (today's stance) — the caller's problem; (b) poll
   `bufferedAmount` inside the worker's send path and gate on a
   configurable soft cap; (c) surface `bufferedAmount` on the link as
   an inspection method for callers to gate themselves. Zenoh's own
   transport layer has flow control at a higher level, so (a) is
   probably adequate for the first milestone; revisit if we see
   memory-blowup regressions in interop tests.
3. **Subprotocol negotiation for `zenohd` interop.** Native `zenohd`'s
   WS link speaks a specific subprotocol (upstream constant, likely
   `"zenoh"` or similar — needs verification against
   `upstream/zenoh/io/zenoh-links/zenoh-link-ws/`). The browser
   `WebSocket` constructor takes an optional `protocols` argument
   that lets the client advertise supported subprotocols during the
   handshake; if a native `zenohd` peer requires a specific
   subprotocol and rejects the handshake otherwise, we'll need to
   pass one via `WebSocket::new_with_str_sequence` and expose it on
   the connect API. Not blocking today because M4c stops at "the
   crate compiles and its trait shape is correct"; the M4d interop
   milestone will surface this if it matters.
4. **`Debug` on `BrowserWsLink`?** The struct doesn't implement
   `Debug`; the test uses a `match` instead of `.expect_err`. Same
   open question as sec 6 of the M2a doc — deliberately deferred so
   the format doesn't get set in stone before we know the right
   fields to include.
5. **`onerror` post-open behavior.** Currently a post-open error
   closes the inbound queue (so `read` fails with `Closed`) but
   leaves the worker running. A subsequent `write` will error via
   `WebSocket.send()`'s `InvalidStateError`. Alternative: promote
   post-open error to an outer "link is now broken" state that all
   methods return early on. The current shape matches WasiTcpLink's
   "shutdown drops the socket, next op sees the error naturally";
   revisit if the M4d interop tests want a stronger signal.

---

## 8. Verification output

Three-target `cargo check` per the milestone's own checklist:

```text
$ cargo check --manifest-path crates/zenoh-wasm-link-ws-browser/Cargo.toml \
      --target aarch64-apple-darwin
   Checking zenoh-wasm-link v0.0.0
   Checking zenoh-wasm-link-ws-browser v0.0.0
    Finished dev profile [unoptimized + debuginfo] target(s) in 4.73s

$ cargo check --manifest-path crates/zenoh-wasm-link-ws-browser/Cargo.toml \
      --target wasm32-wasip2
   Checking zenoh-wasm-link v0.0.0
   Checking zenoh-wasm-link-ws-browser v0.0.0
    Finished dev profile [unoptimized + debuginfo] target(s) in 0.18s

$ cargo check --manifest-path crates/zenoh-wasm-link-ws-browser/Cargo.toml \
      --target wasm32-unknown-unknown
   Checking zenoh-wasm-link v0.0.0
   Checking web-sys v0.3.103
   Checking js-sys v0.3.103
   Checking wasm-bindgen-futures v0.4.76
   Checking async-channel v2.5.0
   Checking futures-channel v0.3.33
   Checking async-lock v3.4.2
   Checking zenoh-wasm-link-ws-browser v0.0.0
    Finished dev profile [unoptimized + debuginfo] target(s) in 12.38s
```

Workspace-wide, all three targets clean:

```text
$ cargo check --workspace --target aarch64-apple-darwin
    Finished dev profile [unoptimized + debuginfo] target(s) in 4.73s

$ cargo check --workspace --target wasm32-wasip2
    Finished dev profile [unoptimized + debuginfo] target(s) in 2.05s

$ cargo check --workspace --target wasm32-unknown-unknown
    Finished dev profile [unoptimized + debuginfo] target(s) in 2.35s
```

Test binary compiles under the browser test harness (compile only —
no runner installed):

```text
$ cargo test --manifest-path crates/zenoh-wasm-link-ws-browser/Cargo.toml \
      --target wasm32-unknown-unknown --no-run
    Finished test profile [unoptimized + debuginfo] target(s) in 0.80s
  Executable unittests src/lib.rs
    (target/wasm32-unknown-unknown/debug/deps/zenoh_wasm_link_ws_browser-<hash>.wasm)
```

Native `cargo test` on this crate is a no-op (empty non-browser lib):

```text
$ cargo test --manifest-path crates/zenoh-wasm-link-ws-browser/Cargo.toml \
      --target aarch64-apple-darwin
test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out
```
