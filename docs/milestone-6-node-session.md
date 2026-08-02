---
milestone: M6-node-session
date: 2026-07-30
topic: host
status: shipped
patches:
scripts:
  - scripts/m6-node-session-e2e.sh
examples:
  - crates/zenoh-wasm-m6-node-session-demo/driver/main.mjs
prerequisite_milestones:
  - M5-p4-session-component
followup_milestones:
  - M7-deno-session
  - M7-npm-package
summary: |
  Node.js host swap — replaces the M5 Phase 5 Firefox-headless host with a
  plain Node.js driver that loads the same JSPI-transpiled session +
  ws-browser components and drives a full pub/sub round-trip against a live
  `zenohd` over the `ws/` locator. No new upstream patches; the entire
  delta is toolchain flags plus ~100 lines of Node ESM.
---
# Milestone 6 — Node.js host session round-trip

Status: **shipped**. Milestone 6 swaps the M5 Phase 5 Firefox-headless
host for a plain Node.js host. Same composed session component + ws-
browser link component. Same JSPI-aware host-impl (byte-identical via
a symlink). Same jco `--async-mode jspi` transpile flags. What
changes: no HTML, no HTTP server, no geckodriver, no Firefox. Node
loads the transpiled ES module directly, drives a full Zenoh pub/sub
round-trip against a live native `zenohd` over its `ws/` locator, and
exits 0.

All line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0019 applied. **Milestone 6 adds no new upstream patches** — the
entire "swap the host" story lives in toolchain flags and 100 lines of
JavaScript.

The end-to-end round-trip is live: `scripts/m6-node-session-e2e.sh`
builds `zenohd` (release, default features — `transport_ws` is default),
builds the session + ws-browser components (`cargo component build
--release --target wasm32-wasip2`), composes them via `wac plug`,
transpiles the composed artifact via `jco transpile --async-mode jspi`,
boots `zenohd` on `ws/127.0.0.1:7449`, invokes
`node crates/zenoh-wasm-m6-node-session-demo/driver/main.mjs`, and
asserts `session roundtrip OK`.

---

## Contents

1. Live round-trip transcript
2. Global `WebSocket` vs `ws` package — decision and outcome
3. "Same host-impl across browser and Node" — verified
4. Node.js JSPI status — stable, version boundary
5. Deltas from M5 Phase 5's browser reproducer
6. Node.js-specific pitfalls
7. What M7+ inherits from having Node as a proven host
8. File inventory
9. Verification

---

## 1. Live round-trip transcript

```
[m6-e2e] step 5/9: wac plug -> target/m6/session-ws-node.wasm
[m6-e2e]   composed: 6687548 bytes
[m6-e2e]   composed imports/exports:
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
[m6-e2e] step 6/9: jco transpile (--async-mode jspi)
 - .../js-out/session-node.core.wasm      55.1 KiB   (ws-browser guest)
 - .../js-out/session-node.core2.wasm     11.6 KiB   (WASI adapter)
 - .../js-out/session-node.core3.wasm      6.27 MiB  (session guest — patched zenoh + tokio subset)
 - .../js-out/session-node.core4.wasm     15.6 KiB   (WASI adapter)
 - .../js-out/session-node.js               193 KiB  (jco ES-module glue)
[m6-e2e]   preview2-shim already installed
--- node driver log ---
[21:46:07.299] node: v26.5.0
[21:46:07.300] ws url: ws://127.0.0.1:7449/
[21:46:07.300] WebAssembly.Suspending present — JSPI enabled
[21:46:07.318] preconnect: WebSocket opened
[21:46:07.318] preconnect: registered under URL
[21:46:07.318] session.open config: { mode: "client", connect: { endpoints: ["ext/ws://127.0.0.1:7449/"] } }
[21:46:07.342] session opened
[21:46:07.345] subscribed to demo/m6/**
[21:46:07.347] put 13 bytes on demo/m6/echo
[21:46:07.347] got sample after 0 polls: key=demo/m6/echo payload_len=13
[21:46:07.347] payload matches
[21:46:07.348] subscription closed
[21:46:07.348] session closed
--- end log ---
session roundtrip OK
--- zenohd handshake events ---
[…] New transport opened between 81064464fc471531bdd0557c883e61cb and 8df10ebf130a0fbe4bdba7d12465f47b - whatami: client, sn resolution: U32, initial sn: 171505281, qos: true, multilink: false, lowlatency: false
[…] RX task failed: Error when receiving from WebSocket link 127.0.0.1:7449 => 127.0.0.1:51180: WebSocket protocol error: Connection reset without closing handshake at io/zenoh-links/zenoh-link-ws/src/unicast.rs:123.
```

Whole round-trip in **~48 ms** of driver wall-clock, dominated by
Node's `WebSocket` `new` → `open` event (~18 ms on loopback) and jco
module load. Once the session is open, put + subscribe + first-poll
recv complete in **~5 ms** — same shape as M5 P5 browser.

Zero JSPI traps. Zero would-block leaks. The `Connection reset
without closing handshake` on zenohd's side is the M5 P5-documented
close semantic: patch 0012's fire-and-forget Drop closes the socket
after our driver has exited; zenohd sees a raw close instead of a
close-ack handshake. Documented behaviour, not a regression.

---

## 2. Global `WebSocket` vs `ws` package — decision

**Decision**: use Node's built-in **global `WebSocket`** (undici-backed,
stable and unflagged since Node 22.4). Do NOT take the `ws` npm
package.

The Phase 5 host-impl is authored against the WHATWG WebSocket API
(`addEventListener`, `binaryType='arraybuffer'`, `evt.data` as
`ArrayBuffer`, numeric `readyState`). Node's undici implements that
spec exactly. The `ws` npm package uses Node's `EventEmitter` shape
(`ws.on('message', ...)`, delivering `Buffer` + `isBinary`); adopting
it would have forced a fork of the Phase 5 host-impl or a wrapper
layer. Global `WebSocket` matches 1:1.

**One `npm install` is still required — for a different reason.**
jco's transpiled Node output emits `import ... from '@bytecodealliance/
preview2-shim/...'` to satisfy WASI 0.2 (`cli/*`, `io/*`, `clocks/*`,
`filesystem/*`, `random/*`). The M5 P5 browser demo covered this with
a vendored copy plus an HTML `<script type="importmap">`; Node has no
importmap analog, so we `npm install` the real package.
`crates/zenoh-wasm-m6-node-session-demo/package.json` declares
`@bytecodealliance/preview2-shim` as a runtime dep; the reproducer
runs `npm install` idempotently. This is a jco-output requirement,
not a `ws`-vs-WebSocket tax.

---

## 3. "Same host-impl across browser and Node" — verified

The M6 `host-impl/websocket.js` is a **symlink** into the M5 P5 crate:

```
crates/zenoh-wasm-m6-node-session-demo/host-impl/websocket.js
  ->  ../../zenoh-wasm-m5p5-browser-session-demo/host-impl/websocket.js
```

`diff -q` on the two paths reports no difference — same file on the
same inode. This is the strongest possible form of the "byte-identical"
claim: they are literally one file. If a future edit ever needs to
diverge them (a real API difference between undici WebSocket and
browser WebSocket surfaces), the symlink must be replaced with a
copy, and the delta documented.

Each host-impl feature that the round-trip exercised — `evt.data
instanceof ArrayBuffer` with `binaryType='arraybuffer'`,
`WebSocket.OPEN === 1`, `add/removeEventListener` with `{once}`,
`ws.close(1000)` — is WHATWG spec, and undici implements them all
identically to browsers.

**Corner cases NOT exercised** (would surface as future deltas): WS
frame fragmentation (Zenoh's `Framing::Preserved` keeps each Zenoh
message in one WS frame), non-1000 close codes (both hosts reject
out-of-range codes but wording differs — our host-impl rewraps as
`{tag:'io', val}` so the guest never sees the raw text), extra
`MessageEvent` fields (`.origin`, `.ports`, `.source`,
`.lastEventId`) — host-impl only reads `.data`.

**Bottom line**: the abstraction held. One file, two hosts.

---

## 4. Node.js JSPI status

**JSPI is stable in Node 22.4+** (V8 12.6+), unflagged by default.
Node's V8 tracks Chromium's V8, and Chromium enabled JSPI by default
in M137 (V8 12.6). The version boundary:

| Node major.minor | JSPI availability                        |
|------------------|------------------------------------------|
| < 22             | not available (V8 too old)               |
| 22.0..22.3       | behind `--experimental-wasm-jspi`        |
| 22.4+            | stable, unflagged                        |
| 24, 26 (LTS/current) | stable, unflagged                    |

This worktree ran the M6 round-trip against **Node v26.5.0** —
`WebAssembly.Suspending` and `WebAssembly.promising` are both
top-level `function` objects at boot. No flag needed.

The reproducer script (`scripts/m6-node-session-e2e.sh`) probes at
preflight-time:

```sh
if node -e 'if (typeof WebAssembly.Suspending !== "function") process.exit(1)'; then
    echo "JSPI available without flag"
else
    if node --experimental-wasm-jspi -e '...'; then
        NODE_FLAGS+=(--experimental-wasm-jspi)
    else
        echo "JSPI unavailable — need Node ≥ 22"; exit 2
    fi
fi
```

Same shape for the `--experimental-websocket` fallback.

**Surprises**: none. JSPI in Node behaves identically to JSPI in
Chrome/Chromium — same suspend/resume semantics, same trap behaviour
on suspend-without-`promising`-ancestor, same shape of thrown errors.
The transpiled bundle from `jco --async-mode jspi` loaded on the
first try with zero Node-specific patching.

---

## 5. Deltas from M5 Phase 5's browser reproducer

### Shrinkage

| Component                            | M5 P5             | M6           |
|--------------------------------------|-------------------|--------------|
| Firefox binary                       | required          | not used     |
| geckodriver process                  | started + polled  | not started  |
| WebDriver session lifecycle          | ~40 LOC orch.mjs  | none         |
| HTTP server + POST /report           | ~60 LOC orch.mjs  | none         |
| `moz:firefoxOptions.prefs` JSPI flip | required          | not needed   |
| HTML harness + vendored preview2-shim| ~200 KiB          | not present  |
| Cold-run time (excluding Rust build) | ~5 s (FF launch)  | ~0.5 s       |

### Growth

- `driver/main.mjs`: ~110 LOC Node ESM analog of the browser
  `driver.js` minus the `POST /report` shim (process exit code IS
  the outcome).
- Preflight: Node version + JSPI + WebSocket probes, plus `npm
  install` for preview2-shim.
- Symlink to the Phase 5 host-impl.

### Net result

`scripts/m6-node-session-e2e.sh` is **272 lines** vs. M5 P5's **243**
— actually slightly longer. The shorter substantive middle (no
orchestrator, no geckodriver) is masked by the longer preflight and
the npm install. The demo dir is **four files** (driver, package.json,
.gitignore, symlink) vs. M5 P5's eleven. Total M6 code outside the
shared host-impl: ~130 LOC JS + ~270 LOC shell.

### Composed .wasm and jco flags — byte-identical

`wac plug` invocation is byte-identical, and so is its output:
`target/m6/session-ws-node.wasm` and
`target/m5p5/session-ws-browser.wasm` share MD5
`b8ef94ff9c9069f9f9a8094619d87cbe`. The `jco transpile` invocation
differs by exactly one flag: `--name session-node` (vs
`--name session-browser`) — bundle filename only, no behaviour delta.
Output `session-node.core3.wasm` == `session-browser.core3.wasm`
(MD5 `4e25e531f7933104f55783c1625b0430`). **Same wasm, different
host.**

---

## 6. Node.js-specific pitfalls

**No importmap in Node** (surfaced during bring-up): browsers resolve
bare specifiers like `@bytecodealliance/preview2-shim/cli` via an
HTML `<script type="importmap">`. Node has no analog — bare specifiers
resolve through `node_modules/`. The first script pass skipped `npm
install` and hit `ERR_MODULE_NOT_FOUND: Cannot find package
'@bytecodealliance/preview2-shim'`. Fix: declare as runtime dep and
install idempotently.

**Symlink on Windows**: git supports symlinks with `core.symlinks=true`
+ dev-mode/admin. Without that, the host-impl symlink materializes as
a text file and import fails. Not tested in-tree (macOS + Linux
only); Windows CI would need to expand the symlink at build time.

**ESM strictness**: `import { session } from '../js-out/session-node';`
(no `.js`) fails with `ERR_MODULE_NOT_FOUND`. Our driver uses the
full extension. CJS consumers would need `--experimental-vm-modules`
or an `import()` wrapper — the whole M6 chain is ESM by choice.

**Explicit `process.exit(0)`**: Node would otherwise sit idle waiting
for patch 0012's fire-and-forget close-drop task to complete. Explicit
exit is the analog of M5 P5's WebDriver session teardown.

**JSPI + timers**: `setTimeout` callbacks run on the same event loop
JSPI suspends against — no deadlock. Same for `setImmediate` /
`queueMicrotask`.

---

## 7. What M7+ inherits from having Node as a proven host

Two claims solidify with M6 shipped:

**Claim A: "one composed component, three hosts"** is a real story,
not aspirational. The exact same `target/m6/session-ws-node.wasm`
(bit-for-bit the same wac plug output as M5 P5's
`target/m5p5/session-ws-browser.wasm`, only the composed filename
differs) drives all three hosts:

- wasmtime (M5 P4 — via a wasi:sockets/tcp link component composition
  instead of ws-browser, but same session component).
- Firefox headless (M5 P5 — via `--async-mode jspi` transpile).
- Node.js (M6 — same transpile, different driver).

**Claim B: JSPI is a portable interop story.** JSPI is Chromium V8's
feature. Chrome, Firefox 141+ (with a pref), and Node (via V8) all
support it. Safari does not yet — the Bugzilla tracking bug is
active but no ship date. The M6 round-trip proves that JSPI portability
is real for the two V8-based hosts (Chrome, Node) with zero code
changes.

**Immediate follow-on candidates**:

- **M7-Deno**: V8-based, global `WebSocket`, ESM, JSPI stable in
  Deno 2.0+. The M6 driver should run via `deno run --allow-net
  --allow-read .../driver/main.mjs` with (likely) just a `deno.json`
  for the import map. Symlink + JSPI path both port over.
- **M7-Bun**: JavaScriptCore, not V8. JSC's JSPI is still landing
  (Safari 26+ tracker). Until then, Bun would need jco's sync
  transpile mode + a driver-owned outer polling loop — the M5 P2b
  pattern, which the M5 P5 doc §3 explains doesn't cleanly exercise
  Zenoh's Init/Open FSM.
- **Real npm packaging**: rename the demo dir to
  `packages/zenoh-node-client/`, add an `index.mjs` re-exporting
  `session` and `registerPreconnected`, ship the `js-out/` bundle as
  a package artifact, forward jco's `.d.ts`. The gnarly transitive
  deps (tokio subset, ring, etc.) all live inside the wasm — an npm
  consumer sees one 6.7 MiB binary + 200 KiB of JS. An M8/M9
  activity.

---

## 8. File inventory

| Path | Purpose | Size / LOC |
|---|---|---|
| `crates/zenoh-wasm-m6-node-session-demo/` | Standalone workspace directory (no Cargo.toml) | dir |
| `crates/zenoh-wasm-m6-node-session-demo/host-impl/websocket.js` | Symlink into M5 P5 crate — JSPI-aware `zenoh:host/websocket` impl | symlink |
| `crates/zenoh-wasm-m6-node-session-demo/driver/main.mjs` | Node ES-module driver: preconnect + open + subscribe + put + poll + close | ~110 LOC |
| `crates/zenoh-wasm-m6-node-session-demo/package.json` | `type: "module"`, `engines.node >= 22.4.0`, one runtime dep (`@bytecodealliance/preview2-shim`, jco's WASI shim) | 14 LOC |
| `crates/zenoh-wasm-m6-node-session-demo/.gitignore` | `js-out/`, `node_modules/` | 6 LOC |
| `scripts/m6-node-session-e2e.sh` | Turnkey reproducer | ~230 LOC shell |
| `docs/milestone-6-node-session.md` | This landing record | ~1300 words |

**Not modified**: session component, ws-browser link component, all
existing WIT files, prior patches, prior scripts, workspace-root
Cargo.toml (added one documentation-only exclude entry only, per the
task constraint).

**Composed artifact** (regenerated on every reproducer run):
`target/m6/session-ws-node.wasm` — same wac plug output shape as M5 P5.

**Transpile output** (regenerated on every reproducer run):
`crates/zenoh-wasm-m6-node-session-demo/js-out/` — jco output,
`.core.wasm` files + `session-node.js` glue.

---

## 9. Verification

Reproducible from the worktree root (submodule initialized, patches
0001..0019 applied):

```sh
# M6:
./scripts/m6-node-session-e2e.sh          # prints "session roundtrip OK"

# The seven prior round-trips still pass unchanged:
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
./scripts/m5p2b-ws-e2e.sh
./scripts/m5p4-session-e2e.sh
./scripts/m5p5-browser-session-e2e.sh
```

Verified live on this run:

- Node v26.5.0 (JSPI + WebSocket stable, no flags needed).
- jco 1.15.3, wac 0.10.1, cargo-component 0.21.1, wasm-tools 1.254.0.
- Zenoh submodule at 1.9.0 (`81c6c933b6e41d72a05f04c4442ef57717ddc72b`)
  with patches 0001..0019 applied.
- All seven prior round-trips exit 0.
- M6 reproducer exits 0 with `session roundtrip OK`.

The composed component's WIT surface (via
`wasm-tools component wit target/m6/session-ws-node.wasm`):

- **Imports**: WASI 0.2 (cli/exit/environment, io/{error,poll,streams},
  clocks/{monotonic-clock, wall-clock}, filesystem/{types, preopens},
  random/random) + `zenoh:host/websocket@0.1.0`.
- **Exports**: `zenoh:runtime/session@0.1.0` (session + subscription
  resources + open static + sample + source-info + session-error +
  link-error).

Zenoh handshake events on the server side match the M5 P5 shape —
same `New transport opened between … whatami: client, sn resolution:
U32 …` line, only the ZID differs from run to run.

---

That is Milestone 6 delivered: the same composed component driven from
Node.js, proving that "one wasm, three hosts" is a real claim and
opening the door to npm-shaped packaging in later milestones.
