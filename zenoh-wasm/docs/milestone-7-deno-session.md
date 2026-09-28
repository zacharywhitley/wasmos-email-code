---
milestone: M7-deno-session
date: 2026-07-30
topic: host
status: shipped
patches:
scripts:
  - scripts/m7-deno-session-e2e.sh
examples:
  - crates/zenoh-wasm-m7-deno-session-demo/driver/main.mjs
prerequisite_milestones:
  - M6-node-session
followup_milestones:
  - M8-cleanup-close-reconnect
summary: |
  Deno host swap — reuses M6's composed session component, ws-browser link,
  host-impl symlink, and driver symlink verbatim, adding only a `deno.json`
  import map and a 220-line reproducer. Zero new patches, zero new
  components, zero new JavaScript; proves the guest is host-portable across
  Node, Deno, and the browser.
---
# Milestone 7 — Deno host session round-trip

Status: **shipped**. Milestone 7 swaps the M6 Node.js host for Deno.
Same composed session component + ws-browser link component. Same
JSPI-aware host-impl (a symlink into the M5 P5 crate — literally the
same file the browser uses). Same M6 driver (also a symlink — literally
the same file Node runs). What changes: `deno run` replaces `node`, a
`deno.json` import map replaces `npm install`, and the crate ships
zero JS of its own — the demo directory is one config file, two
symlinks, and one .gitignore.

All line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0019 applied. **Milestone 7 adds no new upstream patches, no new
components, no new JavaScript.** The entire story lives in one
`deno.json` and one 220-line reproducer script.

The end-to-end round-trip is live: `scripts/m7-deno-session-e2e.sh`
builds `zenohd` (release, default features — `transport_ws` is default),
builds the session + ws-browser components (`cargo component build
--release --target wasm32-wasip2`), composes them via `wac plug`,
transpiles the composed artifact via `jco transpile --async-mode jspi`,
boots `zenohd` on `ws/127.0.0.1:7449`, invokes `deno run
crates/zenoh-wasm-m7-deno-session-demo/driver/main.mjs` (which is a
symlink to `crates/zenoh-wasm-m6-node-session-demo/driver/main.mjs`),
and asserts `session roundtrip OK`.

---

## Contents

1. Live round-trip transcript
2. Deno JSPI + global WebSocket status
3. Deltas from the M6 driver — zero
4. `deno.json` import map choices
5. Permission grants and rationale
6. "Same driver AND same host-impl across three hosts" — verified
7. What M7-Bun / M7-WasmOS / M7-Cloudflare-Workers inherit
8. File inventory
9. Verification

---

## 1. Live round-trip transcript

```
[m7-e2e] step 1/9: preflight
  ok: cargo
  ok: cargo-component
  ok: wasm-tools
  ok: wac
  ok: deno
  ok: jco (1.15.3)
  ok: deno v2.9.4 (major=2)
  ok: WebAssembly.Suspending / promising / global WebSocket all present
  ok: patch 0019 canary present
[m7-e2e] step 5/9: wac plug -> target/m7/session-ws-deno.wasm
[m7-e2e]   composed: 6687771 bytes
[m7-e2e]   composed imports/exports:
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
[m7-e2e] step 6/9: jco transpile (--async-mode jspi)
 - .../js-out/session-node.core.wasm      55.1 KiB   (ws-browser guest)
 - .../js-out/session-node.core2.wasm     11.6 KiB   (WASI adapter)
 - .../js-out/session-node.core3.wasm      6.27 MiB  (session guest)
 - .../js-out/session-node.core4.wasm     15.6 KiB   (WASI adapter)
 - .../js-out/session-node.js               193 KiB  (jco ES-module glue)
[m7-e2e] step 8/9: deno driver (minimal permission grants)
[22:13:58.546] node: v26.3.0
[22:13:58.546] ws url: ws://127.0.0.1:7449/
[22:13:58.546] WebAssembly.Suspending present — JSPI enabled
[22:13:58.548] preconnect: WebSocket opened
[22:13:58.548] preconnect: registered under URL
[22:13:58.548] session.open config: { mode: "client", connect: { endpoints: ["ext/ws://127.0.0.1:7449/"] } }
[22:13:58.572] session opened
[22:13:58.576] subscribed to demo/m6/**
[22:13:58.578] put 13 bytes on demo/m6/echo
[22:13:58.578] got sample after 0 polls: key=demo/m6/echo payload_len=13
[22:13:58.578] payload matches
[22:13:58.579] subscription closed
[22:13:58.579] session closed
session roundtrip OK
--- zenohd handshake events ---
[…] New transport opened between 17e7d2382b3aec67ecc9829089493719 and ae1221032af67b86cef2c86e09c57aa0 - whatami: client, sn resolution: U32, initial sn: 229903218, qos: true, multilink: false, lowlatency: false
[…] RX task failed: Error when receiving from WebSocket link 127.0.0.1:7449 => 127.0.0.1:52116: WebSocket protocol error: Connection reset without closing handshake at io/zenoh-links/zenoh-link-ws/src/unicast.rs:123.
```

Whole round-trip in **~33 ms** of driver wall-clock (session open at
+24 ms, subscribe at +30 ms, put + first-poll recv at +32 ms). Faster
than M6's ~48 ms because Deno's cold start is lighter than Node's on
this box.

Note the driver log's `node: v26.3.0`: that's `process.version` read
via Deno's Node-compat layer. Deno reports its own Node-API
compatibility version there — direct evidence that the M6 driver
(`log(\`node: ${process.version}\`)`) is running unmodified under
Deno's Node shim. This isn't a bug the driver would have noticed; the
transcript naturally looks Node-shaped because the driver is
Node-shaped, even when the host is Deno.

Zero JSPI traps. Zero would-block leaks. The `Connection reset
without closing handshake` on zenohd's side is the M5 P5 / M6-documented
close semantic — patch 0012's fire-and-forget Drop closes the socket
after our driver has exited.

---

## 2. Deno JSPI + global WebSocket status

**JSPI is stable in Deno 2.0+**, unflagged by default. It is a V8
feature that landed in V8 12.6 (Chromium M137). Deno 2.x bundles a V8
≥ 12.6 (this repo shipped against V8 15.0.245.2-rusty via
`deno --version`). Deno 1.x — including Deno 1.39.0 — bundles V8
< 12.6 and lacks JSPI entirely; no `--v8-flags=...` or
`--unstable-*` switch enables it, because the JSPI code isn't in the
V8 build. Upgrade with `deno upgrade` (Deno's own updater).

| Deno major.minor | V8 version | JSPI availability                    |
|------------------|-----------|--------------------------------------|
| < 2.0            | < 12.6    | not available (V8 too old)           |
| 2.0+             | ≥ 12.6    | stable, unflagged                    |
| 2.9.4 (shipped)  | 15.0      | stable, unflagged                    |

This worktree ran the M7 round-trip against **Deno 2.9.4 / V8 15.0** —
`WebAssembly.Suspending` and `WebAssembly.promising` are both top-level
`function` objects at boot. No flag needed.

**Global `WebSocket`**: Deno has shipped a WHATWG-spec-compliant global
`WebSocket` since v1.0 — no flag ever needed. Same API surface as
browser `WebSocket` and Node 22.4+'s undici-backed global `WebSocket`.
This is precisely why the M5 P5 host-impl (authored against
`addEventListener`, `binaryType='arraybuffer'`, `evt.data` as
`ArrayBuffer`, numeric `readyState`) works byte-identical here.

The reproducer script does a preflight probe:

```sh
DENO_PROBE_JS="$LOG_DIR/deno-probe.js"
cat > "$DENO_PROBE_JS" <<'JS'
if (typeof WebAssembly.Suspending !== 'function') { Deno.exit(1); }
if (typeof WebAssembly.promising !== 'function')  { Deno.exit(1); }
if (typeof WebSocket !== 'function')              { Deno.exit(1); }
JS
deno run "$DENO_PROBE_JS"  # no permissions needed — pure feature probe
```

Under Deno 2.9.4, all three exist unconditionally.

---

## 3. Deltas from the M6 driver — zero

`crates/zenoh-wasm-m7-deno-session-demo/driver/main.mjs` is a **symlink**
into the M6 crate:

```
crates/zenoh-wasm-m7-deno-session-demo/driver/main.mjs
  ->  ../../zenoh-wasm-m6-node-session-demo/driver/main.mjs
```

`diff -q` reports no difference. It is literally one file on disk.
`sha256sum` matches. The M6 driver runs under Deno with **zero**
source-level modifications:

- `process.version`, `process.env.ZENOH_WS_URL`, `process.exit(N)` —
  all served by Deno's Node-compat layer, unchanged semantics.
- `new WebSocket(url)` with `binaryType = 'arraybuffer'` and
  `.addEventListener('open' | 'error', ...)` — WHATWG global,
  interchangeable with Node's undici-backed global.
- `new TextEncoder / TextDecoder` — web standard, present in both.
- Top-level `await`, ESM `import`, dynamic module resolution of
  `../js-out/session-node.js` — all standard ESM, both hosts implement.

The `throw new Error('...--experimental-wasm-jspi')` message the
driver prints on missing JSPI is Node-specific advice; on Deno it
would misdirect (Deno JSPI is stable, unflagged, not toggleable). We
accept that: the driver is verbatim, the operator's fix is documented
here.

---

## 4. `deno.json` import map choices

jco's transpiled output emits five bare specifiers for its WASI
polyfill:

```js
import { environment, exit, stderr, stdin, stdout } from '@bytecodealliance/preview2-shim/cli';
import { monotonicClock, wallClock }                 from '@bytecodealliance/preview2-shim/clocks';
import { preopens, types }                           from '@bytecodealliance/preview2-shim/filesystem';
import { error, poll, streams }                      from '@bytecodealliance/preview2-shim/io';
import { random }                                    from '@bytecodealliance/preview2-shim/random';
```

Browsers resolve these via `<script type="importmap">`. Node resolves
them via `node_modules/`. Deno resolves them via `deno.json`'s
`imports` field. We use a **prefix mapping** (both sides end with `/`)
that covers all five subpaths in one line:

```json
{
  "imports": {
    "@bytecodealliance/preview2-shim/": "npm:/@bytecodealliance/preview2-shim@0.17.9/"
  },
  "nodeModulesDir": "none"
}
```

- `npm:/PACKAGE@VERSION/` — Deno's npm-package URL scheme, with a
  trailing slash to make it a valid import-map prefix. Deno's built-in
  npm cache handles the download; subpath resolution honours the
  package's `exports` map (the shim's `"./*"` conditional picks the
  `node` variant, which is exactly what jco expects because jco's
  output uses Node's WASI-shape APIs even in browser bundles).
- Version `0.17.9` pinned to match what the M6 `npm install`
  materializes — proves byte-identical shim behaviour across Node and
  Deno.
- `"nodeModulesDir": "none"` — no `node_modules/` tree materializes
  under the crate; Deno resolves everything from its global cache. If
  the operator also runs `scripts/m6-node-session-e2e.sh`, the M6
  crate's `node_modules/` stays there; nothing leaks here.

Alternative shapes tried (all work; kept prefix mapping for concision):

- Explicit per-subpath: five lines instead of one, no functional delta.
- `"nodeModulesDir": "auto"` with a `package.json` alongside: forces
  Deno to materialize `node_modules/` in the crate. Would collide with
  M6 gitignore semantics; rejected.

---

## 5. Permission grants and rationale

Deno is deny-by-default; the M7 driver runs with the minimum grants
that make the round-trip succeed:

```sh
deno run \
  --config crates/zenoh-wasm-m7-deno-session-demo/deno.json \
  --allow-env \
  --allow-net=127.0.0.1:7449 \
  --allow-read \
  --allow-sys \
  crates/zenoh-wasm-m7-deno-session-demo/driver/main.mjs
```

| Grant                    | Why                                                                             |
|--------------------------|---------------------------------------------------------------------------------|
| `--allow-env`            | **Surfaced during bring-up.** The driver reads exactly one env var (`ZENOH_WS_URL`), but jco's `wasi:cli/environment@0.2.3` import is served by `@bytecodealliance/preview2-shim`, which calls `Object.entries(process.env)` at boot. That enumerates the full env, which Deno's per-name allowlist form (`--allow-env=A,B`) refuses. Unrestricted `--allow-env` is the honest permission. |
| `--allow-net=127.0.0.1:7449` | The WebSocket connect to zenohd's loopback listener. No other network egress. Scoped to the exact host:port — narrower than a bare `--allow-net`. |
| `--allow-read`           | Deno must read the jco-emitted `.core.wasm` files, the JS glue, and preview2-shim from Deno's global cache (`~/Library/Caches/deno/npm/...` on macOS). Path-scoping this is brittle across `DENO_DIR` overrides; a broad `--allow-read` is simpler. |
| `--allow-sys`            | **Surfaced during bring-up.** Preview2-shim + Deno's Node-compat layer probe `os.hostname()` / uname during import to populate the WASI environment. Without this, boot fails with `NotCapable: Requires sys access to "hostname"`. |
| *(none)* `--allow-write` | The driver writes nothing.                                                     |
| *(none)* `--allow-run`   | No subprocesses.                                                                |
| *(none)* `--allow-ffi`   | No native libraries.                                                            |
| *(none)* `--unstable-*`  | Zero unstable flags — JSPI + WebSocket + Node-compat all stable in 2.x.        |

**Surprises during bring-up**: two, both env/sys-related, both
resolved by widening the grant to match what preview2-shim actually
does at import. Neither is a jco delta; both would surface identically
if any WASI-0.2 program ran under Deno with a first-time-user
`--allow-env=X,Y` reflex.

---

## 6. "Same driver AND same host-impl across three hosts" — verified

The **eight-hosts claim** the milestone brief asked us to solidify:
one artifact drives four hosts across three JS runtimes plus wasmtime.
Here is the concrete proof, byte-identity level:

### Same composed .wasm — MD5 verified

| Artifact                           | Path                                          | MD5                                |
|------------------------------------|-----------------------------------------------|------------------------------------|
| M6 composed                        | `target/m6/session-ws-node.wasm`              | `610156cbeb229a8fd45a49c200baecc3` |
| M7 composed                        | `target/m7/session-ws-deno.wasm`              | `610156cbeb229a8fd45a49c200baecc3` |

Same wasm plug output — the composed artifact does not carry any
host-shaped bytes; jco's `--async-mode jspi` transpile is what
turns it into JS-glue + `.core.wasm` chunks.

### Same jco output — MD5 verified

| Artifact                           | Path                                                                    | MD5                                |
|------------------------------------|-------------------------------------------------------------------------|------------------------------------|
| M6 session guest                   | `crates/zenoh-wasm-m6-node-session-demo/js-out/session-node.core3.wasm` | `733b5f7927984d5fa8a047225f8c00ce` |
| M7 session guest                   | `crates/zenoh-wasm-m7-deno-session-demo/js-out/session-node.core3.wasm` | `733b5f7927984d5fa8a047225f8c00ce` |

The largest single output (6.27 MiB — the patched Zenoh + tokio subset)
is byte-identical.

### Same host-impl — symlink identity

```
crates/zenoh-wasm-m7-deno-session-demo/host-impl/websocket.js
  ->  ../../zenoh-wasm-m5p5-browser-session-demo/host-impl/websocket.js

crates/zenoh-wasm-m6-node-session-demo/host-impl/websocket.js
  ->  ../../zenoh-wasm-m5p5-browser-session-demo/host-impl/websocket.js
```

Both point at the same inode. **One file, three JS hosts** — Firefox
headless (M5 P5), Node 26.5 (M6), Deno 2.9.4 (M7). All three run the
same JSPI-aware WHATWG-WebSocket host-impl unchanged.

### Same driver — symlink identity

```
crates/zenoh-wasm-m7-deno-session-demo/driver/main.mjs
  ->  ../../zenoh-wasm-m6-node-session-demo/driver/main.mjs
```

**Zero-source-delta driver reuse across Node and Deno.** The browser
demo uses a different driver shape (HTML harness + WebDriver
orchestrator + POST /report) so the M5 P5 driver is genuinely
different code — but the M6 driver ports to M7 as a symlink.

### Four hosts, one component graph

| Host                    | Runner                                                | Milestone |
|-------------------------|-------------------------------------------------------|-----------|
| wasmtime                | `cargo run --manifest-path m5p4-session-host/...`     | M5 P4     |
| Firefox headless        | geckodriver + HTML harness (jco `--async-mode jspi`)  | M5 P5     |
| Node 22.4+ / 26.5       | `node driver/main.mjs` (jco `--async-mode jspi`)      | M6        |
| Deno 2.0+ / 2.9.4       | `deno run driver/main.mjs` (jco `--async-mode jspi`)  | M7        |

Four hosts, three JS runtimes (Firefox, Node, Deno) plus wasmtime,
one composed .wasm, one host-impl file (across the three JS hosts).
The "one artifact, many hosts" story is real, load-bearing, and
minimal-cost to extend.

---

## 7. What M7-Bun / M7-WasmOS / M7-Cloudflare-Workers inherit

**Bun**: JavaScriptCore, not V8. JSC's JSPI is landing in Safari 26+;
until it ships, Bun would need jco's sync transpile mode (no `--async-
mode jspi`) plus a driver-owned outer polling loop — the M5 P2b
pattern that M5 P5 §3 documents does NOT cleanly exercise Zenoh's
Init/Open FSM. Bun therefore has to WAIT for JSC-JSPI.

**Wasmtime CLI (as a fifth host)**: doesn't need jco at all — feed
`target/m7/session-ws-deno.wasm` (== `target/m6/session-ws-node.wasm`)
to wasmtime with a native host-impl of `zenoh:host/websocket` written
in Rust (async tungstenite or similar). M5 P4 already did this for a
wasi-tcp-shaped composition; the ws-browser-shaped composition is the
same story minus the tcp adapter.

**WasmOS / wasi-preview3 hosts**: once wasi 0.3 lands and jco supports
`--async-mode wasi3` (asyncify-free async via WIT-level futures), the
JSPI-specific path collapses into a pure-WIT path that no browser or
JS host would need to opt into. The M7 shape (deno.json import map +
`Node-compat` env access) would collapse to a single wasi3-native
runtime. Long-term-right, current-underhelpful — hence M7 shipping on
JSPI.

**Cloudflare Workers**: V8 with JSPI — should work modulo the Workers
runtime's lack of Node globals (`process.*`) and its more constrained
subrequest model. Would need a rewritten driver (no `process.env`, no
top-level `await` on WS-open in the request handler), but the
composed .wasm + host-impl would drop in unchanged. Interesting M8+
target once someone wants Zenoh-in-a-Worker.

**Real npm/JSR packaging**: rename this crate to
`packages/zenoh-deno-client/`, publish to JSR (Deno's native
registry), forward jco's `.d.ts`. The bundle size story is identical
to M6 — ~6.7 MiB wasm + ~200 KiB JS + one deno.json.

---

## 8. File inventory

| Path | Purpose | Size / LOC |
|------|---------|------------|
| `crates/zenoh-wasm-m7-deno-session-demo/` | Standalone workspace directory (no Cargo.toml) | dir |
| `crates/zenoh-wasm-m7-deno-session-demo/host-impl/websocket.js` | Symlink into M5 P5 crate — JSPI-aware `zenoh:host/websocket` impl | symlink |
| `crates/zenoh-wasm-m7-deno-session-demo/driver/main.mjs` | Symlink into M6 crate — the same driver Node runs | symlink |
| `crates/zenoh-wasm-m7-deno-session-demo/deno.json` | Deno config — imports map for jco's WASI-shim subpaths, `nodeModulesDir: none` | 24 LOC |
| `crates/zenoh-wasm-m7-deno-session-demo/.gitignore` | `js-out/`, `deno.lock` | 22 LOC |
| `scripts/m7-deno-session-e2e.sh` | Turnkey reproducer | ~220 LOC shell |
| `docs/milestone-7-deno-session.md` | This landing record | ~900 words |

**Not modified**: session component, ws-browser link component, all
existing WIT files, prior patches, prior scripts, prior host-impl,
prior driver — everything reused. Workspace-root Cargo.toml added one
documentation-only exclude entry (`crates/zenoh-wasm-m7-deno-session-demo`),
matching the pattern used by M5 P5 and M6.

**Composed artifact** (regenerated on every reproducer run):
`target/m7/session-ws-deno.wasm` — byte-identical to M6's
`target/m6/session-ws-node.wasm`.

**Transpile output** (regenerated on every reproducer run):
`crates/zenoh-wasm-m7-deno-session-demo/js-out/` — jco output; the
6.27 MiB `.core3.wasm` is byte-identical to M6's.

---

## 9. Verification

Reproducible from the worktree root (submodule initialized, patches
0001..0019 applied):

```sh
# M7:
./scripts/m7-deno-session-e2e.sh          # prints "session roundtrip OK"

# The eight prior round-trips still pass unchanged:
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
./scripts/m5p2b-ws-e2e.sh
./scripts/m5p4-session-e2e.sh
./scripts/m5p5-browser-session-e2e.sh
./scripts/m6-node-session-e2e.sh
```

Verified live on this run:

- Deno 2.9.4 / V8 15.0.245.2-rusty / TypeScript 6.0.3 (JSPI +
  WebSocket stable, no flags needed, no `--unstable-*`).
- jco 1.15.3, wac 0.10.1, cargo-component 0.21.1, wasm-tools 1.254.0.
- Zenoh submodule at 1.9.0 (`81c6c933b6e41d72a05f04c4442ef57717ddc72b`)
  with patches 0001..0019 applied.
- All eight prior round-trips exit 0.
- M7 reproducer exits 0 with `session roundtrip OK`.

The composed component's WIT surface (via
`wasm-tools component wit target/m7/session-ws-deno.wasm`):

- **Imports**: WASI 0.2 (cli/exit/environment, io/{error,poll,streams},
  clocks/{monotonic-clock, wall-clock}, filesystem/{types, preopens},
  random/random) + `zenoh:host/websocket@0.1.0`.
- **Exports**: `zenoh:runtime/session@0.1.0` (session + subscription
  resources + open static + sample + source-info + session-error +
  link-error).

Zenoh handshake events on the server side match the M5 P5 / M6 shape —
same `New transport opened between … whatami: client, sn resolution:
U32 …` line, only the ZID differs from run to run.

---

That is Milestone 7 delivered: the same composed component driven from
Deno via one config file and two symlinks, proving that "one wasm,
one JS driver, three JS hosts" is a real, byte-identical claim — and
extending the "four hosts on one component" story so any V8-plus-JSPI
runtime is a Saturday afternoon of scripting, not a milestone-shaped
undertaking.
