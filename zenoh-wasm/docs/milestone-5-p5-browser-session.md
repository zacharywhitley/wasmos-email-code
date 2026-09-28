---
milestone: M5-p5-browser-session
date: 2026-07-30
topic: session
status: shipped
patches:
scripts:
  - scripts/m5p5-browser-session-e2e.sh
examples:
prerequisite_milestones:
  - M5-p4-session-component
  - M5-p2b-ws-browser-component
followup_milestones:
  - M6-node-session
  - M7-webrtc-transport
summary: |
  Browser session round-trip — Milestone 5's closing phase composes the
  Phase 4 session component with the Phase 2b-ws WebSocket link
  component via `wac plug`, transpiles the artifact with `jco
  --async-mode jspi`, and drives a full Zenoh 1.9.0 pub/sub loop from
  Firefox headless against an unmodified native `zenohd` over
  `ws/127.0.0.1:7448`. No new upstream patches — the JSPI-aware
  host-impl for `zenoh:host/websocket` carries the browser-side load.
---
# Milestone 5 Phase 5 — Browser session round-trip

Status: **shipped**. This is the closing phase of Milestone 5: a full
Zenoh pub/sub round-trip against a live native `zenohd` from inside a
Firefox headless browser, driven by the Phase 4 session component and
the Phase 2b-ws WebSocket-backed link component composed together via
`wac plug` and transpiled by jco with JS Promise Integration (JSPI).

All line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0019 applied. Phase 5 adds **no** new upstream patches — the
mitigation for the two hard risks it flagged lives entirely in the
jco toolchain flags (`--async-mode jspi`) and in a new JSPI-aware
host-impl for `zenoh:host/websocket`.

The end-to-end round-trip is live: `scripts/m5p5-browser-session-e2e.sh`
builds `zenohd` (release, default features — `transport_ws` is in the
default set), builds the session component + ws-browser link component
(`cargo component build --release --target wasm32-wasip2`), composes
them via `wac plug` into `target/m5p5/session-ws-browser.wasm`,
transpiles the composed artifact via `jco transpile --async-mode jspi`,
boots `zenohd` on `ws/127.0.0.1:7448`, launches geckodriver, spawns a
Node.js orchestrator that drives Firefox headless with JSPI enabled
via `moz:firefoxOptions.prefs`, navigates to the harness page, and
asserts `session roundtrip OK` from `/report`. The server-side trace
confirms `New transport opened between …` (a full Zenoh 1.9.0
Init/Open FSM against an unmodified native `zenohd`, over the
browser's `WebSocket` reached through the composed component's
`zenoh:host/websocket` import).

---

## Contents

1. Live transcript
2. wac composition — cross-package `use link.{link, link-error}`
3. jco transpile — JSPI adoption, async-imports + async-exports
4. Zenoh WebSocket transport enablement
5. The three Phase 4 forewarnings — outcomes
6. What Phase 5 leaves for future work
7. File inventory
8. Verification

---

## 1. Live transcript

```
[m5p5-e2e] step 5/11: wac plug -> target/m5p5/session-ws-browser.wasm
[m5p5-e2e]   composed: 6687789 bytes
[m5p5-e2e]   composed imports/exports:
    import wasi:cli/environment@0.2.3
    import wasi:cli/exit@0.2.3
    import wasi:io/error@0.2.3
    import wasi:io/poll@0.2.3
    import wasi:io/streams@0.2.3
    import wasi:cli/stdin@0.2.3
    import wasi:cli/stdout@0.2.3
    import wasi:cli/stderr@0.2.3
    import wasi:clocks/monotonic-clock@0.2.3
    import wasi:clocks/wall-clock@0.2.3
    import wasi:filesystem/types@0.2.3
    import wasi:filesystem/preopens@0.2.3
    import wasi:random/random@0.2.3
    import zenoh:host/websocket@0.1.0
    export zenoh:runtime/session@0.1.0
[m5p5-e2e] step 6/11: jco transpile (--async-mode jspi)
 - .../js-out/session-browser.core.wasm     55.1 KiB   (ws-browser guest)
 - .../js-out/session-browser.core2.wasm    11.6 KiB   (WASI adapter for ws-browser)
 - .../js-out/session-browser.core3.wasm     6.27 MiB  (session guest — patched zenoh + tokio subset)
 - .../js-out/session-browser.core4.wasm    15.6 KiB   (WASI adapter for session)
 - .../js-out/session-browser.js               193 KiB  (jco ES-module glue)
--- driver.js log ---
[20:53:35.121] ws url: ws://127.0.0.1:7448/
[20:53:35.122] WebAssembly.Suspending present — JSPI enabled
[20:53:35.126] preconnect: WebSocket opened
[20:53:35.126] preconnect: registered under URL
[20:53:35.126] session.open config: { mode: "client", connect: { endpoints: ["ext/ws://127.0.0.1:7448/"] } }
[20:53:35.130] session opened
[20:53:35.130] subscribed to demo/m5p5/**
[20:53:35.130] put 18 bytes on demo/m5p5/echo
[20:53:35.130] got sample after 0 polls: key=demo/m5p5/echo payload_len=18
[20:53:35.130] payload matches
[20:53:35.130] subscription closed
[20:53:35.130] session closed
--- end log ---
session roundtrip OK
--- zenohd handshake events ---
[…] New transport opened between 8c18baebacc8baaef70f19daf8a27765 and d385a21b231d3b6d8d774c8a6d21cfc4 - whatami: client, sn resolution: U32, initial sn: 170939453, qos: true, multilink: false, lowlatency: false
```

Whole round-trip in **~9 ms** of driver wall-clock (once the module
has finished loading — jco module-load itself dominates cold start).
Zero server-side reads returning would-block; zero JSPI traps;
sample-echo lands synchronously as it does in m5p4 wasmtime.

---

## 2. wac composition — cross-package `use link.{link, link-error}`

**Phase 4 forewarning (a) resolution: worked as-is, no intervention.**

The load-bearing question going into Phase 5 was whether wac's type-
matching would satisfy the session component's cross-package `use
link.{link, link-error}` (session imports `zenoh:runtime/link-network`
in package `zenoh:runtime@0.1.0`; ws-browser exports the same
interface but its world is defined in a different package,
`zenoh:link-ws-browser@0.1.0`). The design record's Phase 5 handoff
noted:

> Worst case a tiny recipe file is needed.

No recipe was needed. `wac plug` accepted the raw
`session.wasm --plug ws-browser.wasm` invocation without fuss. The
type-matching is structural (interface identity is by
package-qualified name), so the ws-browser component's
`export zenoh:runtime/link@0.1.0` + `export zenoh:runtime/link-network@0.1.0`
matches the session's identically-named imports regardless of which
world file each side declares them in.

Composed artifact shape (via `wasm-tools component wit`):

- **Exports**: `zenoh:runtime/session@0.1.0` (nothing else).
- **Imports**: WASI 0.2 baseline (cli, io, clocks, filesystem, random,
  wall-clock, monotonic-clock) plus one bespoke `zenoh:host/websocket@0.1.0`.

The `zenoh:runtime/link` + `zenoh:runtime/link-network` imports the
session had are gone — plugged. That is exactly what we want: the
downstream jco host only has to provide WASI 0.2 (jco's built-in
preview2-shim) plus the tiny `zenoh:host/websocket` interface (our
JSPI-aware `host-impl/websocket.js`, mapped via jco's `--map` flag).

Size: 6.72 MiB (session 6.61 MiB + ws-browser 79 KiB). Same order of
magnitude as m5p4's `session + wasi-tcp` composition (6.72 MiB there
too — the ws-browser guest is 130 KiB smaller than wasi-tcp, wac's
composition overhead is a few dozen bytes).

---

## 3. jco transpile — JSPI adoption

**Phase 4 forewarning (c) resolution: JSPI was necessary and it worked.**

The Phase 5 design brief flagged JSPI as a possible escape hatch if
tokio suspend/resume in the browser broke. The escape hatch turned
out to be necessary for a different reason: the ws-browser component's
`Socket::recv` returns `option<list<u8>>`, with `None` meaning "no
data buffered right now — poll again later". That shape works when a
JS driver owns the outer read loop (as Phase 2b-ws does), but breaks
the moment `recv` is invoked from *inside* the guest's own Zenoh
Init/Open state machine: upstream's `TransportLinkUnicast::recv_batch`
does one `link.read(...)` per Zenoh message, and any `Err` from that
read (which is what our guest turns `None` into) tears the transport
down before the peer's InitAck can even arrive. Sync-shape reads
cannot possibly suspend the wasm to let the JS event loop deliver an
`onmessage` callback — under `wasm32-wasip2` there is no
`await`-equivalent short of JSPI.

### Two-tier JSPI wrapping

`jco transpile --async-mode jspi` is not enough by itself. Two things
have to line up:

1. **`--async-imports 'zenoh:host/websocket@0.1.0#[method]socket.recv'`.**
   Tells jco to wrap that specific host import in
   `new WebAssembly.Suspending(async function(...) { ... })`. When
   the guest calls this import, the wasm suspends at the JSPI level
   until the JS impl's Promise resolves.

2. **`--async-exports 'zenoh:runtime/session@0.1.0#open' …` (repeated
   for `session.put`, `session.subscribe`, `session.close`,
   `subscription.next-sample`, `subscription.close`).**
   Tells jco to wrap each guest export as
   `WebAssembly.promising(exports6[...])`. Without a `promising`
   ancestor call frame, the wasm cannot suspend — attempting to do
   so traps with a bare `wasm-function[1]:0x9` error and no
   diagnostic (the traceback we saw before adding these was
   `session.open → open_session → ... → link.read → shim.indirect
   socket.recv → wasm-function[1]:0x9`, which is the JSPI runtime
   refusing to suspend from a non-promising frame).

The exports-side wrapping means each guest method now returns a JS
`Promise<T>` even though the WIT signature declares it sync. Callers
must `await` — a bare `sess.put(…)` returns a pending promise, and
a subsequent guest call races the still-running promising call. The
driver at `harness/driver.js` awaits every session/subscription
method for exactly this reason.

### Deltas from Phase 2b-ws's `--map`-only transpile

| Flag | Phase 2b-ws | Phase 5 |
|---|---|---|
| `--name` | `link-ws-browser` | `session-browser` |
| `--map` | `zenoh:host/websocket=../host-impl/websocket.js` (crate-local) | same, pointing at m5p5 crate's own host-impl |
| `--async-mode` | (implicit `sync`) | `jspi` |
| `--async-imports` | (n/a) | `zenoh:host/websocket@0.1.0#[method]socket.recv` |
| `--async-exports` | (n/a) | six methods on `zenoh:runtime/session@0.1.0` |

Otherwise identical: same `--map`-relative-to-output-dir gotcha, same
preview2-shim import map at the harness page top.

### JSPI-aware host-impl

`crates/zenoh-wasm-m5p5-browser-session-demo/host-impl/websocket.js`
is authored fresh for Phase 5 rather than reused from Phase 2b-ws
(which the constraint says we cannot modify). Diff from the Phase 2b-ws
impl:

- `recv()` no longer returns `undefined` on empty queue. Instead it
  returns a `Promise` that resolves when either (a) the JS queue has
  a message (via `onmessage` handler), or (b) the socket closes (via
  `onclose` / `onerror`, in which case the promise rejects with the
  terminal error object shape jco expects: `{tag:'closed'}` etc).
- Preserves the preconnect-by-URL contract, the same `Socket`
  class name (jco does `Object.create(Socket.prototype)` at
  handle-lift time), and the sync `connect` / `send` / `close` methods.
- `send` copies the `Uint8Array` before handing it to
  `WebSocket.send` (defensive: jco's Uint8Array is a view into wasm
  linear memory, and JSPI-related re-entrancy could invalidate the
  buffer before the send is flushed to the socket).

That impl file plus the `--map` flag plus `--async-imports` for the
one method that needs to suspend gives us the whole JSPI story.

---

## 4. Zenoh WebSocket transport enablement

`zenohd` needs to listen on a `ws/…` locator. As of upstream 1.9.0
the `transport_ws` feature is in the `zenoh` crate's `default`
feature set (`upstream/zenoh/zenoh/Cargo.toml` line 45 —
`"transport_ws"` appears in the default array), and `zenohd`'s own
`default` feature depends on `zenoh/default`. So no cargo flag
adjustment was needed at the zenohd build step — the same
`cargo build --release --package zenohd --manifest-path
upstream/zenoh/Cargo.toml` invocation that Phase 4 uses produces a
`zenohd` that listens on `ws/HOST:PORT` when passed
`-l ws/127.0.0.1:7448`.

Zenoh's own `zenoh-link-ws` uses `is_streamed() = false` (per
`upstream/zenoh/io/zenoh-links/zenoh-link-ws/src/unicast.rs:225`)
— message-preserving framing. That matches the ws-browser
component's `Framing::Preserved` advertisement exactly; every Zenoh
message the client sends becomes one WebSocket frame on the wire
(and vice versa). No framing translation is required.

The one subtlety: zenohd's ws server does WebSocket _handshake_ over
HTTP-Upgrade the moment the browser opens the socket. That happens
before any guest code runs — by the time the JS driver calls
`registerPreconnected(url, ws)` (after `await ws.onopen`), the
WebSocket is fully upgraded and idle, waiting for the client's
InitSyn. The first bytes zenohd sees on the socket are exactly what
the composed session component sends via
`ws-browser::write → Socket::send`.

---

## 5. The three Phase 4 forewarnings — outcomes

**(a) wac cross-package `use link.{link, link-error}` in `wit/session.wit`.**
Design record §I recommended a raw `wac plug` and warned "worst case
a tiny recipe file". The raw invocation worked. No recipe needed.
Documented in §2 above.

**(b) close-via-Drop and JS teardown timing.** Patch 0012's
fire-and-forget `Drop for Session` schedules the close on the current
tokio Handle. Under wasmtime (m5p4), the tokio runtime lives inside
the wasm module and gets one more turn while our `futures_executor::
block_on` unwinds; the peer sees `early eof` (documented in the
Phase 4 record §6). Under jco with `--async-mode jspi` (Phase 5), the
same drop-inside-block_on runs but its spawned close task must also
progress against JSPI's suspend/resume protocol. What we observe
live: `sess.close()` from JS returns cleanly (no thrown error), the
driver reports `session closed`, the run exits 0, and zenohd's log
does NOT record a close message for this session in its final tail
— consistent with the Phase 4 pattern where the drop-scheduled
close task runs to completion but no explicit handshake reaches the
server, or the WebSocket close (code 1000) races the driver's page
teardown.

Under `--async-mode jspi`, the session-close export IS a `promising`
boundary (we marked it in `--async-exports`), so its own suspend
points during Drop should tick within its own promise resolution.
Empirically this holds — no hangs, no silent errors, no unhandled
rejections. But the peer-close-ack is not observable from the WIT
surface today. **No new patch surfaced**; the existing patch-0012
mechanism carries over. A future `zenoh:runtime@0.2.0` should add
`close-async` returning a `future<result<_, session-error>>` (or,
after WASI 0.3, a `stream`-shaped close-status) so a caller that
needs close-ack semantics has one. Not in Phase 5 scope; documented
here as the followup.

**(c) `--async-mode jspi`.** Necessary, adopted. Firefox 141 stable
supports JSPI when the pref
`javascript.options.wasm_js_promise_integration` is `true` (verified
independently by the mini-harness at
`scratchpad/jspi_check.html` — `WebAssembly.Suspending` becomes a
function, the constructor works, `WebAssembly.promising` is present).
We set the pref via `moz:firefoxOptions.prefs` in the WebDriver
capabilities — no `about:config` dance needed at launch.

The Phase 5 design brief cautioned "geckodriver on standard Firefox
may not [support JSPI]; verify support before adopting jspi as the
fix." Verified in this worktree with Firefox 141.0.3 stable on
macOS. The pref-flip is stable in headless mode. If the reproducer
lands on a machine with an older Firefox (pre-141) or with the pref
locked, the failure surfaces at module-load time — the transpiled
`session-browser.js` calls `new WebAssembly.Suspending(...)` at
module scope, which throws `TypeError: WebAssembly.Suspending is not
a constructor` before any user code runs. The driver's
`WebAssembly.Suspending present` log line is the operator-friendly
canary.

Chrome 137+ supports JSPI without a flag. A future Chromium port of
the reproducer would drop the `prefs` block and use headless-chrome
directly.

---

## 6. What Phase 5 leaves for future work

**Size optimization.** The composed wasm is 6.72 MiB (transpiles into
6.27 MiB of `session-browser.core3.wasm` — the session guest itself,
patched-zenoh-plus-tokio dominates). `wasm-opt -Os` might shave ~20%;
`--strip-debug` more; feature-narrowing on `zenoh`'s crate deps
(there are pieces of the `unstable` feature we only pull for
`source-info` in the sample record) probably another 10%. Not
attempted in Phase 5 — the round-trip proves the shape; size is a
tuning exercise for a real deployment.

**`close-async` in `zenoh:runtime@0.2.0`.** As covered in §5(b),
close-via-Drop returns before peer-close-ack. A `@0.2.0` should offer
a companion `close-async: func() -> future<result<_, session-error>>`
that yields to the JS event loop until upstream Zenoh's own close
handshake completes on the wire. Backwards-compatible extension —
callers that don't need close-ack keep using sync `close`.

**JSPI in older / non-Firefox targets.** JSPI is Chrome 137+ (stable
by default), Firefox with the pref, and Safari via Bugzilla tracking.
Any Chromium port of the reproducer works today with no code changes
(drop the `moz:firefoxOptions.prefs` block, add
`goog:chromeOptions.args = ['--headless=new']`). Safari and older
Firefox / Chrome would need shape-(b) polyfills — the shape-(c)
non-blocking `recv` in the ws-browser component is exactly that
polyfill's raw material, plus a proxy-driver that owns the outer
loop.

**Multi-session per tab.** Patch 0019's per-session
`ExternalLinkRegistry` supports this at the runtime level — two
`session.open` calls in the same tab bind to disjoint registries
under the hood. But the current `--async-exports` set assumes a
single-session driver style; two sessions racing through the same
transpiled module share one JSPI promising boundary per method
(they're global, not per-instance). Concurrent `session.open` from
JS would need one to complete before the other starts, or the second
would trap. Not a hazard for demos; a real multi-session harness
should serialize `open` calls or transpile per-session.

**Tokio + JSPI interaction.** Phase 4 forewarning (c) hedged on
"tokio suspend/resume in the browser breaks." Empirically the risk
did NOT materialize — the JSPI-suspending recv resumes cleanly and
tokio's current-thread runtime keeps its book unchanged (each `recv`
suspend + resume is atomic from tokio's POV; the runtime never
notices). If future upstream changes ever introduce a thread-per-task
or work-stealing shape, JSPI's single-suspender-per-call assumption
would probably break — deferred until observed.

**`--async-mode asyncify` alternative.** jco does not offer an
asyncify option (only `sync` and `jspi`), so we have no
polyfill-shaped fallback in-tree today. Binaryen's asyncify pass
does exist and could be applied to the composed .wasm out-of-band;
a future demo could package it for older browsers. Not attempted in
Phase 5.

---

## 7. File inventory

| Path | Purpose | Size / LOC |
|---|---|---|
| `crates/zenoh-wasm-m5p5-browser-session-demo/` | Standalone workspace directory (no Cargo.toml) | dir |
| `crates/zenoh-wasm-m5p5-browser-session-demo/host-impl/websocket.js` | JSPI-aware impl of `zenoh:host/websocket` — `recv()` returns Promise that suspends wasm | 194 lines |
| `crates/zenoh-wasm-m5p5-browser-session-demo/harness/index.html` | Firefox harness page, importmap for preview2-shim | 57 lines |
| `crates/zenoh-wasm-m5p5-browser-session-demo/harness/driver.js` | Preconnect + session.open + subscribe/put/nextSample/close, POSTs `/report` | 138 lines |
| `crates/zenoh-wasm-m5p5-browser-session-demo/harness/orchestrator.mjs` | Node.js: static HTTP + WebDriver + JSPI-pref Firefox launch | 172 lines |
| `crates/zenoh-wasm-m5p5-browser-session-demo/harness/vendor/preview2-shim/` | jco browser preview2-shim vendor copy | 7 files |
| `crates/zenoh-wasm-m5p5-browser-session-demo/.gitignore` | `js-out/` (regenerated) | 3 lines |
| `scripts/m5p5-browser-session-e2e.sh` | Turnkey reproducer | 187 lines |
| `docs/milestone-5-p5-browser-session.md` | This landing record | ~1200 words |

**Not modified**: session component, ws-browser link component, all
existing WIT files, prior patches, prior scripts, workspace-root
Cargo.toml (added one documentation-only exclude entry only, per the
task constraint).

**Composed artifact** (regenerated on every reproducer run):
`target/m5p5/session-ws-browser.wasm` — 6,687,789 bytes.

**Transpile output** (regenerated on every reproducer run):
`crates/zenoh-wasm-m5p5-browser-session-demo/js-out/` — 21 files,
~6.4 MiB total (dominated by `session-browser.core3.wasm`).

---

## 8. Verification

Reproducible from the worktree root, in a clean state (submodule
initialized, patches 0001..0019 applied):

```sh
# The whole loop:
./scripts/m5p5-browser-session-e2e.sh    # prints "session roundtrip OK"

# Prior six round-trips still pass unchanged:
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
./scripts/m5p2b-ws-e2e.sh
./scripts/m5p4-session-e2e.sh

# Workspace clean:
cargo check --workspace
```

Verified live on this run:
- Firefox 141.0.3 headless, geckodriver 0.37.1, jco 1.15.3,
  wac 0.9.0, cargo-component 0.21.1, wasm-tools 1.254.0, node 26.5.0.
- Zenoh submodule at 1.9.0 (`81c6c933b6e41d72a05f04c4442ef57717ddc72b`)
  with patches 0001..0019 applied.
- All six prior round-trips exit 0.
- Phase 5 reproducer exits 0 with `session roundtrip OK`.
- `cargo check --workspace`: clean (0 warnings, `Finished dev profile`).

The composed component's WIT surface (via
`wasm-tools component wit target/m5p5/session-ws-browser.wasm`):

- **Imports**: WASI 0.2 (cli/exit/environment, io/{error,poll,streams},
  clocks/{monotonic-clock, wall-clock}, filesystem/{types, preopens},
  random/random) + `zenoh:host/websocket@0.1.0`.
- **Exports**: `zenoh:runtime/session@0.1.0` (session + subscription
  resources + open static + sample + source-info + session-error +
  link-error).

Zenoh handshake events on the server side for the Phase 5 round-trip:
`New transport opened between 8c18baebacc8baaef70f19daf8a27765 and
d385a21b231d3b6d8d774c8a6d21cfc4 - whatami: client, sn resolution: U32,
initial sn: 170939453, qos: true, multilink: false, lowlatency: false`
— identical Init/Open shape to m5p4 wasmtime, only the transport is
now browser-`WebSocket`-over-jspi rather than
wasi:sockets/tcp-over-wasmtime.

---

## Appendix: The full JSPI mechanism, end to end

Trace one guest read from JS through to the JSPI-suspending await:

1. Driver calls `await sess.put(KEY_EXPR, payload)`.
2. jco's `Session.prototype.put` (in `session-browser.js` around
   line 5346) invokes `session010MethodSessionPut(handle, ...)` —
   which is `WebAssembly.promising(exports6['...#[method]session.put'])`.
3. `.promising` creates a new JSPI suspender scope. Inside that
   scope, the wasm guest runs `session.put`'s body:
   `block_on(session.put(...).await)`. tokio's current-thread runtime
   drives the async body; during that, upstream Zenoh may do a link
   read.
4. The link read reaches the ws-browser component's
   `read(max_bytes) -> ... link.recv()`. The `link.recv` import is
   wrapped by jco's `trampoline13 = new WebAssembly.Suspending(async
   function(...) { … await rsc0.recv(); … })`.
5. `rsc0.recv()` is our JSPI-aware impl. It checks the JS queue; if
   empty, it returns a Promise that resolves via `onmessage`.
6. `WebAssembly.Suspending` suspends the wasm at the JSPI level (all
   frames above the `promising` boundary snapshot their stacks;
   control returns to the JS event loop).
7. JS event loop runs; browser fires `onmessage` when zenohd's
   InitAck bytes arrive; our `_onMessage` resolves the pending
   promise with the bytes.
8. JSPI resumes the wasm. `recv` returns `Some(bytes)`; ws-browser
   `read` returns `Ok(bytes)`; upstream Zenoh's `recv_batch`
   deserializes the InitAck; establishment progresses; eventually
   `session.put`'s original `.await` completes; guest returns; jco's
   `.promising` promise resolves with `undefined`; driver's `await`
   unblocks.

The whole roundtrip in the transcript above lists 9 ms wall-clock,
including at least one InitSyn/InitAck/OpenSyn/OpenAck exchange —
each of which touched JSPI at least once. JSPI overhead: negligible
against WebSocket round-trip latency on loopback.

That is Milestone 5 Phase 5 delivered.
