# Phase 4 scoping — browser-wasi

**Status:** Draft — design only. No WIT or code changes in this pass.
**Date:** 2026-07-25
**Related:** `wasmos/docs/adr/0005-browser-wasi-bridge.md` §Rollout,
`browser-wit/docs/wasi-coverage-audit.md` §3.4, README §Later phases.

ADR-0005 §Rollout named Phase 4 as "the rest of `browser-wit`" —
DOM, canvas, storage, events, media, notifications. That framing
under-describes what actually remains now that Phases 1-3 have shipped
and the WASI-side gaps are visible. This doc audits the residual
surface and breaks Phase 4 into actionable slices ordered by leverage.

## 1. Audit — what's genuinely left

### 1.1 browser-wit interfaces not consumed by Phases 1-3

| browser-wit interface | Consumed? | Notes |
|---|---|---|
| `browser:crypto/random` | Yes (Phase 1) | Full |
| `browser:time/monotonic` | Yes (Phase 1 + 2) | Full |
| `browser:time/wall` | Yes (Phase 1) | Full |
| `browser:time/timezone` | **No** | Published in `browser:time@0.2.0`; no importer |
| `browser:process/{args, env, exit}` | Yes (Phase 1) | Full |
| `browser:stdio/{stdin, stdout, stderr, types}` | Yes (Phase 1) | Full |
| `browser:fetch/fetch` | Yes (Phase 2, eager bodies only) | `request-body-stream` unused |
| `browser:filesystem/{types, preopens, files}` | Yes (Phase 3) | Full — but the primitive surface is thin |
| `browser:console/console` | **No** | No WASI analogue; guests currently log to stderr |
| `tegmentum:common/errors` | Indirect (via other WITs) | — |

Two live browser-wit surfaces are un-imported: **timezone** and
**console**. Timezone maps naturally to a p3 WASI export (see §2.6);
console has no WASI target (see §3.3).

### 1.2 wasi:* interfaces browser-wasi does not export

Currently exported (`world.wit`):
`wasi:io/{error,poll,streams}`, `wasi:random/random`,
`wasi:clocks/{monotonic-clock,wall-clock}`,
`wasi:cli/{environment,exit,stdin,stdout,stderr}`,
`wasi:http/{types,outgoing-handler}`,
`wasi:filesystem/{types,preopens}`.

Missing from what a `wasi:cli/command` guest expects to link against:

| wasi surface | Status | Why missing |
|---|---|---|
| `wasi:random/insecure` | Missing | Trivial gap — browser-wit already ships `browser:crypto/random.get-insecure-random-{bytes,u64}` |
| `wasi:random/insecure-seed` | Missing | Same — `browser:crypto/random.get-insecure-seed` already exists |
| `wasi:cli/terminal-input` | Missing | Not vendored; wasi-cli deps only has `environment/exit/stdio/package.wit` |
| `wasi:cli/terminal-output` | Missing | Same |
| `wasi:cli/terminal-{stdin,stdout,stderr}` | Missing | Same — five interfaces total |
| `wasi:sockets/{types, ip-name-lookup, ...}` | Missing (accept-as-unsupported per ADR §Non-goals) | Bridge could still stub-export to permit link |
| `wasi:http/incoming-handler` | Missing (deliberate) | Browsers can't listen; belongs in sibling wit — see §3.2 |
| `wasi:clocks/timezone` (p3-only) | Missing | Land via wasi-p3-clocks-cm composition, or expose directly |
| `wasi:cli/run` | N/A (guest exports it, not host) | — |

### 1.3 wasi:filesystem partial coverage (Phase 3 gaps)

Per `README.md` §Phase 3 table, methods returning
`error-code::unsupported`: `read-directory`, `create-directory-at`,
`remove-directory-at`, `unlink-file-at`, `rename-at`, `symlink-at`,
`readlink-at`, `link-at`, `set-times`, `set-times-at`, `set-size`,
`metadata-hash`, `metadata-hash-at`, `stat-at`, `append-via-stream`,
plus positional `read`/`write` (any non-zero `offset`) and
positional `read-via-stream`/`write-via-stream`.

Every one of those is gated on a **browser-wit primitive that does not
exist today** (readdir, mkdir, unlink, rename, pread/pwrite with
offset, append-mode oflag, set-times, set-size). Growing those
primitives is browser-wit's Phase-3 growth arc
(`browser-wit/docs/wasi-coverage-audit.md` §3.4 "Phase 3"). Bridge
work is straightforward once the primitives land.

**Parallel agent note:** `read-directory` (and the browser-wit
`browser:filesystem/directory` primitive it needs) is being handled
by a sibling agent in this cycle. This doc scopes around that work.

### 1.4 wasi:p3 surfaces beyond p2

Per ADR-0005 §Decision, p3 lands **via composition** (wasi-p3-*-cm
crates from `wasi-rs`, wac-plugged on top of browser-wasi). Concrete
p3 deltas the composition surfaces:

- `wasi:clocks/timezone@0.3.0` — `iana-id`, `utc-offset-seconds`.
  Already sourceable from `browser:time/timezone`.
- `wasi:cli/exit@0.3.0` — added `exit-with-code(u8)` (browser-wit
  already ships the primitive; bridge just wires the p2 export).
- `wasi:filesystem/*@0.3.0` — `stream<u8>` body, richer descriptor
  surface. wasi-p3-filesystem-cm translates to the p2 shape; no direct
  browser-wasi work needed.
- `wasi:http/*@0.3.0` — `async handle`, trailers as futures. Same:
  wasi-p3-http-cm carries the translation.
- `wasi:sockets/*@0.3.0` — unchanged posture (accept-as-unsupported).

Practical read: **the p3 story does not add Phase 4 slices by itself**
— it validates the composition pipeline end-to-end. Blocker for
Route B (three-level `wac plug`) is jco's component→core extractor
per ADR-0005 §Consequences, not browser-wasi.

## 2. Slice recommendations, ordered by leverage

Each slice lists (a) what browser-wit needs (none / grow / new), (b)
what browser-wasi implements, (c) rough LOC estimate for the bridge
side. Slices are independently landable.

### 2.1 Slice A — `wasi:cli/terminal-*` stubs

- **browser-wit needs:** none. p3 spec says `get-terminal-*` returns
  `option<terminal-*>`; browsers always return `none`.
- **browser-wasi implements:** five interfaces (`terminal-input`,
  `terminal-output`, `terminal-stdin`, `terminal-stdout`,
  `terminal-stderr`). Each has one function returning `None` (or
  empty resource impl). Vendor the p2 WIT files under
  `wit/deps/wasi-cli/`.
- **LOC:** ~80 (mostly Guest trait boilerplate).
- **Leverage:** **highest.** wasi-libc's `command` world imports the
  terminal-* interfaces; guests built with default rustc + wasi-libc
  currently fail to link without them. Unblocks the standard-Rust
  guest lane.

### 2.2 Slice B — `wasi:random/insecure` + `wasi:random/insecure-seed`

- **browser-wit needs:** none. `browser:crypto/random` already ships
  `get-insecure-random-bytes`, `get-insecure-random-u64`,
  `get-insecure-seed: func() -> tuple<u64, u64>`.
- **browser-wasi implements:** two Guest impls; each function is a
  one-hop bounce into the browser primitive. Vendor the p2 WITs.
- **LOC:** ~40.
- **Leverage:** high per LOC. Many WASI guests (anything using
  `HashMap` DoS resistance, splitmix seeding, non-crypto RNGs) import
  `wasi:random/insecure-seed` unconditionally.

### 2.3 Slice C — `wasi:sockets` stub-only exports (accept-as-unsupported)

- **browser-wit needs:** none.
- **browser-wasi implements:** Vendor `wasi:sockets/{types,
  ip-name-lookup, instance-network, tcp, tcp-create-socket, udp,
  udp-create-socket, network}` (p2). Every function returns
  `error-code::access-denied`; every resource constructor traps or
  returns `access-denied`. Matches the ADR §Rollout item 5 posture
  ("bridge returns `access-denied`; guests requiring sockets fail
  composition at build/boot").
- **LOC:** ~250 (many resource impls, all trivial).
- **Leverage:** medium. Unblocks any guest whose import list mentions
  sockets even for a code path that never runs (common for wasi-libc
  builds targeting `command`). Alternative is to require guests to
  build without sockets, which is not always in caller control.
- **Open sub-decision:** stub-export vs. omit. Recommend **stub-export**
  — matches the ADR's stated posture and matches how ecosystem
  hosts (wasmtime, jco with `--stub`) handle sockets for browser
  targets.

### 2.4 Slice D — `wasi:filesystem` breadth (mkdir / unlink / rename)

- **browser-wit needs:** grow `browser:filesystem/files` with
  `mkdir-at(dir: u32, path: string) -> result<_, fs-error>`,
  `unlink-at(dir: u32, path: string) -> result<_, fs-error>`,
  `rename-at(old-dir: u32, old-path: string, new-dir: u32, new-path: string) -> result<_, fs-error>`.
  Per `browser-wit/docs/wasi-coverage-audit.md` §3.2 recommendation
  ("expand `browser:filesystem` to the full p3 descriptor surface").
- **browser-wasi implements:** replace the three `unsupported` bodies
  in `lib.rs` (`create_directory_at`, `remove_directory_at`,
  `unlink_file_at`, `rename_at`) with real bounces. `map_fs` already
  handles error mapping.
- **LOC:** ~40 bridge; ~80 browser-wit (WIT + host JS shim in
  wasi-polyfill / wasmbrowsers).
- **Leverage:** high — unblocks any guest that touches directories
  (package managers, extract-tar, git-porcelain, sqlite with WAL).
- **Coordination:** landing `read-directory` in a sibling agent covers
  the readdir primitive. This slice adds the write-side mutations
  once that primitive lands.

### 2.5 Slice E — `wasi:http` streaming bodies (Phase 2.1)

- **browser-wit needs:** none — `browser:fetch@0.2.0` already ships
  `request-body-stream` resource + response `body-stream`.
- **browser-wasi implements:** replace the buffered
  `HttpBodyReader` / `Rc<RefCell<Vec<u8>>>` on the outgoing-body and
  incoming-body sides with a pump backed by the browser-fetch stream
  resources. Mirrors `wasmos/crates/adapter-wasm-cm/src/lib.rs`'s
  `HttpStreamingGuest` pump pattern.
- **LOC:** ~300 (the streaming state machine is the bulk).
- **Leverage:** medium-high. Unblocks large-upload use cases and
  server-sent-events / long-polling patterns. Currently capped at
  the 16 MiB `MAX_BODY_BYTES` ceiling.
- **Dependencies:** wit-bindgen 0.60's `stream<u8>` import plumbing for
  `browser:fetch` needs to land end-to-end (mirrors the native-lane
  path). Verify current status before committing.

### 2.6 Slice F — `wasi:clocks/timezone` direct export

- **browser-wit needs:** none — `browser:time/timezone` already exists.
- **browser-wasi implements:** import `browser:time/timezone@0.2.0`;
  export `wasi:clocks/timezone@0.2.3` (if p2 vendors it) or gate
  behind p3 composition. Two funcs: `iana-id`, `utc-offset-seconds`.
- **LOC:** ~30.
- **Leverage:** medium — mostly wasi-libc `localtime_r` callers.
- **Note:** wasi p2 does not have a stable `timezone` interface in
  most published snapshots; verify vendored `wasi-clocks` deps before
  committing. If p2 lacks it, this slice defers to composition with
  wasi-p3-clocks-cm.

### 2.7 Slice G — `browser:console` routing (deferred, needs WASI target)

- **browser-wit needs:** none.
- **browser-wasi implements:** nothing today — `wasi:logging` is not
  a stabilised interface, and the ADR is explicit that
  `browser:console` is out-of-band (DevTools escape hatch), not
  wasi-routed. This slice is listed for completeness; deferred until
  wasi:logging (or an equivalent) stabilises.
- **LOC:** N/A.

### 2.8 Slice priority recommendation

**Recommended Phase 4 landing order:**

1. **Slice A** (terminal-*) — highest leverage, zero external deps,
   unblocks the standard wasi:cli/command Rust guest lane.
2. **Slice B** (insecure random + insecure-seed) — trivial wiring, all
   primitives already exist, wide guest impact.
3. **Slice C** (sockets stub-only) — makes browser-wasi a drop-in for
   guests that import sockets defensively.
4. **Slice D** (filesystem breadth) — coordinated with the parallel
   readdir agent + a browser-wit growth PR.
5. **Slice E** (streaming HTTP bodies) — Phase 2.1 tail; land after
   Slices A-D so the p2 export surface is complete first.
6. **Slice F** (timezone direct export) — verify p2 vendoring; may
   drop into p3-composition territory.

Slices A + B + C together are ~370 LOC and no browser-wit growth —
they are the "close the p2 surface" bundle and would be a natural
single-PR Phase 4.0.

## 3. Architectural questions raised

### 3.1 WebSocket — browser-wit, sibling wit, or wasi:sockets subset?

`browser-wit/docs/wasi-coverage-audit.md` §3.2 proposes
`browser:websocket@0.1.0` (one resource: `open`, `send`, `receive`,
`close`). The ADR is silent on where this lands. Options:

- **(a) `browser:websocket` in browser-wit.** Consistent with the
  "browser primitives live here" charter. Bridge exposes it as
  `wasi:sockets/tcp` subset? Or as a separate `wasi:websocket` (does
  not exist upstream). Recommend a separate wasi export namespace to
  avoid impersonating raw TCP. **This is likely a new WASI proposal,
  not a browser-wasi decision.**
- **(b) Sibling `websocket-wit` package.** Only if the interface
  serves non-browser hosts too (Deno, Node, workers). Deno / Node
  both have WebSocket APIs, so the sibling story has weight.
- **(c) Defer entirely.** WebSocket-driven guests are rare in the
  current wasi ecosystem; adopting an interface before there's a
  wasi export target risks orphaning it.

**Recommendation:** defer to a follow-up ADR. Not Phase 4 material.

### 3.2 `wasi:http/incoming-handler` — routes to sibling wit

The ADR §Non-goals is explicit: browsers cannot receive HTTP. But
**Cloudflare Workers can** (Fetch handler), Deno can (`Deno.serve`),
Node can (`http.createServer`). Those are not browser-wasi's problem
— they belong in sibling bridges (`workers-wasi`, `deno-wasi`) that
import `workers-wit` / `deno-wit` respectively.

**Recommendation:** no browser-wasi work. Phase 4 does not export
`wasi:http/incoming-handler`. Route in the platform-wit strategy
memo's fanout (workers-wit is the pilot).

### 3.3 `browser:console` — no WASI target today

Not a Phase 4 slice on the wasi side. Options for guest access:

- Route `stderr` writes to `console.error` at the JS host layer (this
  is what wasmbrowsers already does — no bridge work needed).
- Expose `browser:console` as a **passthrough export** (bridge
  exports `browser:console/console` directly). Breaks the pattern
  (bridge is meant to only export `wasi:*`) but gives guests structured
  levels. Not recommended.
- Wait for `wasi:logging` to stabilise, then wire it in.

**Recommendation:** no browser-wasi work. Guests use stderr; the JS
loader routes appropriately.

### 3.4 accept-as-unsupported policy: stub-export vs. omit

Precedent so far is mixed. Filesystem: bridge exports the interface
and returns `error-code::unsupported` per-method. Sockets (proposed):
same posture. `wasi:http/incoming-handler`: **not exported** (not
even trap-stubbed).

The distinguishing question is whether the export appears in a
guest's linking manifest. `command` world imports include sockets +
terminal but not incoming-handler. Stub-export the former; omit the
latter.

**Recommendation:** codify in a short §Non-exports table in the
world.wit docstring. Any interface that appears in `wasi:cli/command`
imports MUST be stub-exported; anything else MAY be omitted.

## 4. Punts (accept-as-unsupported or route to siblings)

- **Raw TCP/UDP sockets** — accept-as-unsupported per ADR-0005
  §Non-goals. Slice C above ships trap-only exports.
- **`wasi:http/incoming-handler`** — route to `workers-wasi` /
  `deno-wasi` per §3.2. No browser-wasi work.
- **WebRTC, MediaStreams, WebAudio, WebGPU, Canvas, DOM,
  Notifications, service-workers** — no WASI target exists. These are
  browser-wit growth items (see `browser-wit/README.md` migration
  surface), not browser-wasi Phase 4. When wasi surfaces exist (e.g.
  the wasi-webgpu proposal), a Phase 5 opens.
- **`wasi:logging`** — not stabilised. Defer.
- **Preview-3 native implementation** — ADR §Decision commits to p3
  via composition. No p3-native code paths in browser-wasi.

## 5. Recommended next Phase 4 sub-priority

**Ship Slices A + B + C as Phase 4.0 in a single PR.** Rationale:

- Total ~370 LOC bridge, zero browser-wit growth, no upstream blockers.
- Closes the "does a wasi:cli/command guest link?" gap that Phases 1-3
  left open (terminal-* stubs + sockets stubs + insecure random).
- Makes browser-wasi a drop-in replacement for `@tegmentum/wasi-polyfill`
  for the majority of Rust wasi-libc-built guests.
- Slice D depends on the parallel readdir agent + a browser-wit PR;
  land after 4.0 as Phase 4.1.
- Slice E is a self-contained refactor (buffered → streaming) landable
  as Phase 4.2 (formerly "Phase 2.1").

Phase 4 is meaningfully smaller than the ADR §Rollout item suggested
— **most of the "rest of browser-wit" turns out to be either already
covered, deliberately punted (WebRTC / DOM / canvas / notifications),
or routed to sibling repos (incoming-handler → workers-wasi)**. The
residual wasi-side work is ~400 LOC across three self-contained
slices plus one browser-wit growth PR for the filesystem breadth.
