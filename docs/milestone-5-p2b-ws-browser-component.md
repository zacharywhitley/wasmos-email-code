---
milestone: M5-p2b-ws-browser-component
date: 2026-07-30
topic: session
status: shipped
patches:
scripts:
  - scripts/m5p2b-ws-e2e.sh
examples:
prerequisite_milestones:
  - M5-p2b-wit-split
  - M5-p2a-wasi-tcp-component
followup_milestones:
  - M5-p5-browser-session
summary: |
  Browser WebSocket link component — third concrete link impl, targeting
  a new `link-network-ws-browser-component` world that adds a bespoke
  `zenoh:host/websocket` import satisfied by a JS reference impl via
  jco's `--map` at transpile time. Proves the shared `zenoh:runtime/link`
  ABI runs identically in Firefox headless (jco ES modules) as in
  wasmtime, and unblocks Phase 5's full browser session round-trip.
---
# Milestone 5 Phase 2b-ws — browser WebSocket link component

Status: landed. Third and final concrete link impl before Phase 3
(session component). Follows `docs/milestone-5-plan.md` §6 Phase 2 and
the Phase 2b WIT-split retro's claim that a future ws-browser
component "targets `world link-network-component` unchanged." That
claim held for the shape of the exported interfaces but not for the
world itself — see §2 below. All line numbers refer to the pinned
submodule commit `81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag
`1.9.0`) with patches 0001–0017 applied. No upstream patch is added
by this phase; upstream is not touched.

---

## 1. What Phase 2b-ws proves

Two things.

**(a) A concrete link component can run in a JS host — not just
wasmtime — with identical exported ABI.** The
`crates/zenoh-wasm-link-ws-browser-component/` component exports the
same `zenoh:runtime@0.1.0/link` + `zenoh:runtime@0.1.0/link-network`
interfaces the Phase 2a wasi-tcp component exports (verified byte-for-
byte via `wasm-tools component wit`). It is instantiated in Firefox
headless via jco-transpiled ES modules, not in a native wasmtime
binary; the peer is a Node.js `ws` echo server on loopback. The
`link-network::connect(address) → link` shape means a downstream
consumer of the shared interface — including Phase 3's `zenoh-session`
component — gets exactly one type across transports.

**(b) A bespoke host capability shape works end-to-end.** The
component reaches the browser `WebSocket` object through a new WIT
package `zenoh:host@0.1.0` with one interface (`websocket`, one
resource, five methods). The JS reference impl at
`crates/zenoh-wasm-link-ws-browser-component/host-impl/websocket.js`
satisfies that import via jco's `--map <specifier>=<path>` flag at
transpile time. Wire behaviour matches the M4c
`zenoh-wasm-link-ws-browser` crate: message-boundary-preserving,
`is_reliable = true`, MTU = `u16::MAX`, leftover buffer on short reads.
The tunnel between guest and browser event loop is a
non-blocking-`recv` + JS-driver-retry pattern (§3 below) rather than
JSPI or `wasi:io/poll`.

The round-trip host binary at `scripts/m5p2b-ws-e2e.sh` builds the
component, transpiles it, starts a WebSocket echo server, a static
HTTP server, geckodriver, drives Firefox headless via the W3C
WebDriver protocol, and asserts the driver page POSTs
`{status:'ok'}` back before exiting. On success it prints
`ws-browser link roundtrip OK`.

---

## 2. World and package layout

The retro on `docs/milestone-5-p2b-wit-split.md` §4 predicted:

> a future ws-browser component targets `world link-network-component`
> unchanged: copy the wasi-tcp crate, swap the dep + `use` line + two
> `Guest` bodies, done. Zero WIT edits.

That claim was optimistic on both fronts. Two structural changes were
unavoidable:

1. **The `zenoh-wasm-link-ws-browser` Rust crate can't be depended on.**
   It reaches `web_sys::WebSocket` directly and only compiles for
   `wasm32-unknown-unknown` (the browser wasm-bindgen flavour). The
   Phase-2b-ws component lives on `wasm32-wasip2` (the Component Model
   target) and cannot touch `web_sys` at all — it can only see the
   world through WIT imports. So the component reimplements the small
   state machine (recv → leftover buffer, send → 1-shot with
   invalid-state guard) on top of the imported host interface, rather
   than wrapping the M4c crate.

2. **A new world is required.** Adding
   `import zenoh:host/websocket@0.1.0` to
   `wit/link-network.wit`'s `link-network-component` world would force
   the Phase 2a wasi-tcp component to import a capability it doesn't
   need — the shared world's whole point is transport-family neutrality.
   So a new world lives at
   `crates/zenoh-wasm-link-ws-browser-component/wit/link-network-ws-browser.wit`,
   under a new package `zenoh:link-ws-browser@0.1.0` (§5 explains why
   the package name changed too), exporting the same two interfaces
   from the shared `zenoh:runtime@0.1.0` package.

The **exported interface shape** — the surface a Phase 3 session
component sees — is unchanged. That's the load-bearing invariant, and
it survived intact. The world is the wrapper; the interfaces are the
contract.

---

## 3. Bespoke host-WIT design

The WIT lives at `wit/deps/host/websocket.wit`. Placement matters:
`wasm-tools component wit wit/` walks the tree and recognises
`deps/<pkg>/*.wit` as WIT sub-packages, so both `zenoh:runtime@0.1.0`
and `zenoh:host@0.1.0` compose from one directory. cargo-component's
loader is stricter and needs an explicit
`[package.metadata.component.target.dependencies]` entry mapping
`"zenoh:host"` to the same path. Two conventions, one file.

### Why a separate `zenoh:host@0.1.0` package

`zenoh:runtime@0.1.0` is the guest-facing capability surface — every
concrete link/clock/random component exports pieces of it. The
imports side is different: only the ws-browser link component imports
`zenoh:host/websocket`, and only browser hosts satisfy it. Keeping it
in a separate package makes the naming honest — "what the guest
expects the host to provide" is a distinct namespace from "what the
guest exports". It also lets future bespoke host capabilities
(`indexed-db`, `message-port`, `shared-array-buffer` — audit §3
bucket J and capability-map §4c) land in the same package without
churn to `zenoh:runtime`.

### The sync-in-async problem

Browser `WebSocket` is fundamentally callback-driven: `onopen`,
`onmessage`, `onclose`, `onerror` all fire from the JS event loop.
WIT 0.2 imported functions are synchronous — they cannot suspend on
the JS side without hidden host magic. The three reconciliation
paths considered:

| Option | Approach | Verdict |
|---|---|---|
| **(a) JSPI** | `jco transpile --async-mode jspi` marks host imports as async, jco emits jspi-suspending glue, the guest's sync `read` transparently awaits the JS Promise via `WebAssembly.Function` with a suspender. | Deferred. JSPI is stable in Chrome 137+ but still behind a preference in Firefox as of mid-2026; a demo that only works in one browser is a smaller demo than one that works in both. Worth revisiting in Phase 3 or M6. |
| **(b) `wasi:io/poll`** | Model the WebSocket as a `wasi:io/pollable`; the guest awaits it via `wasi:io/poll.poll`. jco's browser shim would need to fake the pollable dispatch loop. | Deferred. Correct long-term shape but heavy — needs a fake reactor on the JS side and probably a `wasi:io/streams`-shaped byte path on top. |
| **(c) Non-blocking `recv` + driver-side retry (chosen)** | Host's `recv` returns `option<list<u8>>` — `None` if the JS queue is empty. Guest surfaces that as `LinkError::Other("would-block")`. The JS driver runs `await new Promise(r => setTimeout(r, 5))` between guest calls, letting the JS event loop drain any pending `onmessage` events. | Smallest working surface today. The async lives *outside* the WIT boundary in the driver's setTimeout loop, matching the sync-in-async trick prior phases used inside guests via `block_on`. Trade-off: driver-side complexity + polling latency. |

Path (c)'s bill is small: ~15 LOC of retry-loop in `driver.js`
(`readNBytes`), one `option`-typed WIT method, and a one-shot
"would-block" magic string that both sides agree on. Path (a) or (b)
are both compatible upgrades — the host WIT can grow a
`recv-async: func() -> future<list<u8>>` method under `zenoh:host@0.2.0`
without breaking the current interface.

### Preconnect-by-URL contract

`Socket::connect(url)` doesn't initiate a WebSocket handshake. It
looks up an already-open `WebSocket` in a URL-keyed registry that the
JS driver populated via `registerPreconnected(url, ws)` before
invoking any guest code. This dodges the async-in-connect problem
entirely: by the time the guest asks, the socket is guaranteed OPEN.

The full contract is documented in `wit/deps/host/websocket.wit`.
Alternative shapes considered and rejected:

- **Async `connect` via JSPI** — same objection as §3 above.
- **`connect` returns a `connecting` handle; guest polls
  `ready-state` until OPEN** — puts an unbounded spin loop inside the
  guest, blocking the JS event loop and preventing the WebSocket's
  own `onopen` from firing. Deadlock.
- **`connect` returns `Err(connecting)`; caller retries** — moves
  the retry to the driver but leaks the async model into a place
  callers don't expect (`connect` semantics deviate from the outer
  `link-network::connect` contract).

The preconnect registry keeps `connect`'s semantics honest at the
cost of extra JS-side ceremony. For a real Zenoh deployment this
would move to path (a) or (b); for a Phase 2b demo it's the smallest
thing that works.

---

## 4. jco transpilation flow

The recipe (from `scripts/m5p2b-ws-e2e.sh`):

```sh
jco transpile \
  crates/zenoh-wasm-link-ws-browser-component/target/wasm32-wasip1/release/zenoh_wasm_link_ws_browser_component.wasm \
  -o crates/zenoh-wasm-link-ws-browser-component/js-out \
  --name link-ws-browser \
  --map 'zenoh:host/websocket=../host-impl/websocket.js'
```

The output is 17 files totalling ~180 KiB:

- `link-ws-browser.js` (~110 KiB) — the main ES module. Contains
  jco's canonical-ABI lifting/lowering glue, resource-handle tables,
  and top-level `export * as link from './interfaces/…'`
  re-exports.
- `link-ws-browser.core.wasm` (~55 KiB) and `link-ws-browser.core2.wasm`
  (~12 KiB) — the two core wasm modules produced by cargo-component
  (guest code + WASI adapter, respectively). jco pulls them via
  `WebAssembly.compile` inside the ES module.
- `interfaces/*.d.ts` — TypeScript type surfaces for every imported
  and exported interface. Not consumed at runtime; used to type the
  driver's calls (e.g. `link.Link.prototype.read(maxBytes: number):
  Uint8Array`).
- `link-ws-browser.d.ts` — top-level world types.

### `--map` and how the host import is resolved

Without `--map`, jco generates
`import { Socket } from 'zenoh:host/websocket';` and leaves it to the
consumer to satisfy that specifier (via an import map, a bundler
alias, a Node.js loader, etc.). With `--map 'zenoh:host/websocket=<path>'`,
jco rewrites the import statement literally, so the transpiled JS
loads the JS reference impl directly. **The path is resolved relative
to the output directory**, which caught me on the first attempt —
`--map 'zenoh:host/websocket=./host-impl/websocket.js'` looks under
`js-out/host-impl/`, not the crate root's `host-impl/`. Passing
`../host-impl/websocket.js` fixed it.

An alternative would be `--stub`, which generates a JS stub module
matching the interface shape that the consumer fills in — closer to
`wit-bindgen`'s C-side "you fill in these functions" pattern.
Rejected for this milestone because the impl is authored by hand
anyway and `--map` is one less indirection layer to debug.

### `@bytecodealliance/preview2-shim` and browser deployment

The transpiled JS imports a handful of WASI 0.2 interfaces that Rust
`std` pulls in incidentally (wasi:cli, wasi:io, wasi:filesystem,
wasi:clocks/wall-clock). jco routes these to
`@bytecodealliance/preview2-shim` — an npm package with both Node.js
and browser flavours (its `package.json` exports pick the browser one
via the `default` condition). The browser flavour lives at
`node_modules/@bytecodealliance/preview2-shim/lib/browser/*.js`; the
harness page copies it under `harness/vendor/preview2-shim/` and
resolves `@bytecodealliance/preview2-shim/*` via a `<script
type="importmap">` at the top of `index.html`. Native-in-Firefox
importmaps have been supported since Firefox 108 (Dec 2022), so no
bundler is required.

---

## 5. Browser end-to-end plumbing

`scripts/m5p2b-ws-e2e.sh` orchestrates six steps:

1. **Preflight** — verifies cargo, cargo-component, wasm-tools, jco,
   node, npm, and geckodriver are on PATH. Fails loudly with pointers
   if any is missing.
2. **Build** — `cargo component build --release --target wasm32-wasip2`.
   Produces the ~79 KiB component wasm.
3. **Transpile** — `jco transpile` with the `--map` above. Idempotent —
   `rm -rf js-out` first to catch stale output.
4. **npm install** — `npm i --no-save ws` inside the crate directory
   (needed by the Node.js orchestrator to run the echo server).
   Skipped when `node_modules/ws` already exists.
5. **geckodriver** — launched as a background process on
   `127.0.0.1:4444`. `curl -sf /status` polled until it reports
   `{ready: true}`.
6. **Orchestrator** — `node harness/orchestrator.mjs`:
   - Starts an ephemeral WS echo server (bound port).
   - Starts an ephemeral HTTP server serving `harness/`, `host-impl/`,
     `js-out/` and accepting `POST /report`.
   - W3C-WebDriver-creates a Firefox headless session.
   - Navigates it to
     `http://.../index.html?ws=ws://.../` with the echo server's
     URL query-string-encoded.
   - `driver.js` runs inside the browser: preconnect WS, register,
     `linkNetwork.connect(url)`, probe metadata, write payload, read
     echo (with would-block retry), close, POST result.
   - Node orchestrator awaits `POST /report` or a 15 s overall
     timeout, exits with the reported status.

Cleanup fires on any exit: WebDriver session teardown → geckodriver
kill → HTTP + WS server close.

Total wall-clock: ~4 s cold (dominated by `cargo component build`
codegen) and ~2 s warm (skip build, skip npm install).

---

## 6. Comparison against M4c's wasm-bindgen approach

M4c (`crates/zenoh-wasm-m4c-demo/`) also ran a browser WebSocket link,
but pre-Component-Model:

- Target: `wasm32-unknown-unknown` (not `wasm32-wasip2`).
- Tooling: `wasm-bindgen-cli` (not `jco transpile`).
- Test harness: `wasm-bindgen-test-runner` (not raw WebDriver).
- Rust code: reached `web_sys::WebSocket` directly.

What's better under the Component Model shape:

- **Interface stability.** M4c's `BrowserWsLink` was an internal Rust
  type reachable only through the M4c demo crate; anyone else who
  wanted browser WebSocket had to link the same Rust source. The
  Phase 2b-ws component exports the same `zenoh:runtime/link` shape
  as wasi-tcp, so a Phase 3 session component consumes either
  interchangeably. That interchangeability is what M5 exists for.
- **Distribution model.** The component is a single ~79 KiB wasm
  artifact. To swap wasi-tcp for ws-browser in Phase 3's Zenoh
  session, you swap components — you don't rebuild.
- **Host flexibility.** Same wasm bytes run under wasmtime (as the
  Phase 2a wasi-tcp component does) OR under jco-in-a-browser (as
  this component does), depending on which host capability provider
  is composed in. The M4c crate could only run in a browser.

What's more complex:

- **No `web_sys` shortcut.** M4c's Rust code used
  `web_sys::WebSocket::send_with_u8_array` directly. Under the
  Component Model that path is closed — the guest is on wasm32-wasip2
  and web-sys is wasm32-unknown-unknown-only. The Phase 2b-ws
  component instead delegates through a WIT-defined host interface
  and hand-written JS glue.
- **Sync-in-async ceremony.** M4c's `browser_impl.rs` bridged
  callbacks to async via `wasm_bindgen_futures::spawn_local` — the
  `!Send` WebSocket handle lived inside a worker task, only `Send`
  channel messages crossed. Phase 2b-ws puts the same shape on the
  JS side (the `Socket` class owns the WebSocket and buffers inbound
  messages in a plain JS array) but the guest has to *poll* rather
  than await; the async coordination moved from Rust futures to
  JS setTimeout.
- **Toolchain sprawl.** M4c needed `wasm-bindgen-cli` (which
  auto-installs); Phase 2b-ws needs `cargo-component`,
  `wasm-tools`, `jco`, `node`, `npm` (for `ws`), and geckodriver.
  The bench for a component-based browser demo is higher.

The trade-off is well-known: componentisation adds ceremony in
exchange for composability. Phase 3 (session component) is what
makes the ceremony pay off — one Zenoh session component, three
choose-one link providers, one composed artifact per deployment
target.

---

## 7. Surprises with jco and `--map`

Three worth calling out:

**`--map` paths are resolved relative to the OUTPUT dir, not the
CWD.** The Cargo-toml-shaped mental model is "paths are relative to
the file they're in"; the jco mental model is "the output JS is what
imports the mapped module, so paths are relative to the output JS".
First attempt used `--map 'zenoh:host/websocket=./host-impl/websocket.js'`
and got a module-not-found at import time because
`js-out/host-impl/websocket.js` doesn't exist. Passing
`../host-impl/websocket.js` fixed it, but the error was diagnosed
via `curl http://.../driver.js`-and-eyeball; jco's error reporting
does not name the offending map at all.

**`getErrorPayload` unwraps `.payload` on `Error` subclasses.** jco
wraps guest-returned `Err(variant)` in a `ComponentError extends
Error` whose `.payload` is the raw variant object. Driver JS that
catches these and pattern-matches on `e.tag` — the obvious naïve
shape — silently misses every guest error because `e.tag` is
`undefined` on the wrapper. The fix is `e.payload.tag`. Diagnosed
via ~10 minutes of `console.log(e)` in the driver; jco's TypeScript
`.d.ts` files don't document this shape at all (they type errors as
the plain variant type, not the wrapper).

**cargo-component and wasm-tools have divergent WIT-directory
loaders.** `wasm-tools component wit wit/` recognises
`wit/deps/<pkg>/*.wit` as sub-packages of the tree rooted at `wit/`
and composes them silently. cargo-component 0.21's loader is
stricter: it parses every `.wit` file in the target `path`, and if
any file references a package it hasn't been told about via
`[package.metadata.component.target.dependencies]`, it errors. This
bit me twice: first when the ws-browser world lived in
`wit/link-network-ws-browser.wit` (broke every OTHER component whose
`target.path = "../../wit"` scanned that new file), then when the
world moved to the crate-local `wit/` but still referenced
`zenoh:runtime` under the same package name (cargo-component saw the
name defined in two places and refused to disambiguate). Landing
shape: crate-local `wit/` uses a distinct package name
(`zenoh:link-ws-browser@0.1.0`) and pulls the shared package via
`target.dependencies = {"zenoh:runtime" = {path = "../../wit"}}`.

None of the three surprises were deal-breakers, but each was ~30
minutes of debug-loop that a mature ecosystem doc would have
saved. Worth calling out for the next component author.

---

## 8. Verification

Reproducible from the worktree root:

```sh
# 1. Confirm WIT composes cleanly (both packages: zenoh:runtime and zenoh:host)
wasm-tools component wit wit/                   # composes without error

# 2. Build the ws-browser component
cargo component build --release --target wasm32-wasip2 \
  --manifest-path crates/zenoh-wasm-link-ws-browser-component/Cargo.toml

# 3. Verify the exported interface shape matches wasi-tcp's byte-for-byte
wasm-tools component wit \
  crates/zenoh-wasm-link-ws-browser-component/target/wasm32-wasip1/release/*.wasm \
  | grep -A50 "package zenoh:runtime"

# 4. Turnkey e2e
./scripts/m5p2b-ws-e2e.sh                       # prints "ws-browser link roundtrip OK"

# 5. Prior four round-trips still pass
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml

# 6. Workspace clean
cargo check --workspace
```

Verified on Firefox 141 headless with geckodriver 0.37.1, jco 1.15.3,
cargo-component 0.21.1, wasm-tools 1.254.0.

---

## 9. Deferred to Phase 3+

* **JSPI upgrade.** When Firefox ships JSPI unflagged (tracking bug
  is [1965183][] as of writing), the host `websocket` interface can
  grow `recv-async` / `send-async` variants under
  `zenoh:host@0.2.0` and the driver-side setTimeout loop goes away.
  Not blocking Phase 3 — the session component can use the current
  poll-based shape.
* **`wasi:io/streams`-shaped byte transport.** Same open question the
  Phase 1 record §6 raised; benchmarking should live in Phase 3
  when a real Zenoh session's traffic shape is measurable.
* **Non-preconnect `connect` grammar.** The preconnect-by-URL contract
  is a demo-shape. A real deployment initiates its own WebSocket
  handshake from the guest's call. That needs either JSPI or a
  handshake-completion-notification path (`connect(url) -> handshake`
  resource, `handshake.poll() -> option<result<socket, ws-error>>`).
  Design deferred until the ergonomic pressure surfaces.

[1965183]: https://bugzilla.mozilla.org/show_bug.cgi?id=1965183
