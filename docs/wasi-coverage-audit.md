# browser-wit coverage audit — WASI Preview 3 (and Preview 2)

**Status:** Draft — snapshot of browser-wit against the wasi:* surface
a `browser-wasi` bridge component (planned in the
[`next-browser-wasi-repo`](https://github.com/tegmentum/browser-wasi)
sibling) must satisfy.

**Scope:** The bridge component imports `browser:*` from this repo and
exports `wasi:*` (clocks, random, cli, filesystem, sockets, http, io).
This audit checks whether the eight current browser-wit interfaces
carry enough semantic weight to source those exports on a browser-shaped
host (Chrome, Firefox, Safari, Edge, Workers, Deno with polyfills).

**Sources compared:**

- Bridge input (this repo): `time.wit`, `crypto.wit`, `console.wit`,
  `fetch.wit`, `stdio.wit`, `filesystem.wit`, `process.wit`,
  `common.wit`.
- Bridge output (wasi-rs, upstream WITs): `wasi-rs/wit/wasip3/*` plus
  the p2 vendored copies under `wasi-rs/crates/wasi-p2-*-cm/wit/deps/`.

## 1. Coverage matrix

| wasi interface (version)            | browser-wit interface(s)                    | Status           | Notes |
|-------------------------------------|----------------------------------------------|------------------|-------|
| `wasi:clocks/monotonic-clock@0.3.0` | `browser:time/monotonic`                     | Partial          | `now` + `resolution` covered; `wait-until`/`wait-for` (async timers) absent |
| `wasi:clocks/system-clock@0.3.0`    | `browser:time/wall`                          | Partial          | `datetime.seconds: u64` vs p3 `instant.seconds: s64` — cannot represent pre-1970 |
| `wasi:clocks/timezone@0.3.0`        | —                                            | Missing          | IANA id + UTC-offset lookup unimplemented |
| `wasi:clocks/monotonic-clock@0.2.0` | `browser:time/monotonic`                     | Partial          | `subscribe_*` (poll-based) needs a stub via CM poll shims |
| `wasi:clocks/wall-clock@0.2.0`      | `browser:time/wall`                          | Partial          | Same s64/u64 mismatch as p3 system-clock |
| `wasi:random/random@0.3.0`          | `browser:crypto/random`                      | Partial          | `get-random-bytes` semantics differ (short-read vs exact-fill) |
| `wasi:random/insecure@0.3.0`        | `browser:crypto/random` (by reuse)           | Partial          | No dedicated insecure interface — bridge would alias to secure |
| `wasi:random/insecure-seed@0.3.0`   | —                                            | Missing          | No `tuple<u64,u64>` seed primitive |
| `wasi:cli/environment@0.3.0`        | `browser:process/env` + `browser:process/args` | Partial        | `get-initial-cwd: option<string>` has no browser-side backing |
| `wasi:cli/exit@0.3.0`               | `browser:process/exit`                       | Wrong shape      | browser takes `u32`; p3 splits `exit(result)` + `exit-with-code(u8)` |
| `wasi:cli/stdin@0.3.0`              | `browser:stdio/stdin`                        | Wrong shape      | p3 returns `stream<u8> + future`; browser is sync `list<u8>` |
| `wasi:cli/stdout@0.3.0`             | `browser:stdio/stdout`                       | Wrong shape      | p3 consumes `stream<u8>`; browser is sync `list<u8>` |
| `wasi:cli/stderr@0.3.0`             | `browser:stdio/stderr`                       | Wrong shape      | Same as stdout |
| `wasi:cli/terminal-{input,output,stdin,stdout,stderr}@0.3.0` | — | Missing         | Bridge can stub `get-terminal-* -> none`; no browser-wit primitive needed |
| `wasi:cli/run@0.3.0`                | n/a                                          | Exported by guest| Bridge does not implement |
| `wasi:filesystem/types@0.3.0`       | `browser:filesystem/types` + `.../files`     | Severely under   | 20+ p3 descriptor methods vs 5 in browser-wit; no streams, no offsets, no dir ops, no timestamps, no symlinks, no rename |
| `wasi:filesystem/preopens@0.3.0`    | `browser:filesystem/preopens`                | Wrong shape      | browser gives `count`+`name(i)`; p3 gives `list<tuple<descriptor,string>>` |
| `wasi:sockets/types@0.3.0`          | —                                            | Missing (WAD)    | Browsers cannot expose raw TCP/UDP — bridge stubs to `access-denied` |
| `wasi:sockets/ip-name-lookup@0.3.0` | —                                            | Missing          | DNS could be polyfilled via `fetch`, but out of scope for MVP |
| `wasi:http/types@0.3.0`             | `browser:fetch` (records only)               | Severely under   | No trailers, no request-options, no streaming request body, no `fields` resource, method enum too narrow |
| `wasi:http/client@0.3.0`            | `browser:fetch/send`                         | Wrong shape      | Sync return, no async, response body is lazy resource but no CM `stream<u8>` |
| `wasi:http/handler@0.3.0`           | —                                            | Missing          | Server-side incoming-handler — plausibly Workers-only, defer |
| `wasi:io/streams@0.2.0`             | `browser:stdio` shape (bytes only)           | Partial          | p2 poll-based `input-stream`/`output-stream` resources have no browser-wit resource; bridge synthesizes via CM stream shims |
| `wasi:io/poll@0.2.0`                | —                                            | Missing          | Bridge must build a wall/monotonic-driven poll stub |
| `wasi:io/error@0.2.0`               | `tegmentum:common/errors`, `browser:stdio/types` | Partial     | Different taxonomy — bridge maps arms |

Unmapped from the browser side (not required by any wasi:*):

- `browser:console/console` — no wasi analogue; guests log to `stderr`.
  Kept as an out-of-band DevTools escape hatch; the bridge does not
  route it through wasi:cli/stderr.

## 2. Gaps, ordered by severity

### 2.1 Missing entirely

1. **Async timers.** `wasi:clocks/monotonic-clock@0.3.0.wait-for` /
   `wait-until` have no browser-side primitive. `performance.now()`
   only reads the clock — it does not schedule. Even a
   `wasi-p3-cli/command` guest links these transitively.
2. **Timezone.** `wasi:clocks/timezone` needs
   `iana-id -> option<string>` and `utc-offset(instant) -> option<s64>`.
   Web platform ships both (`Intl.DateTimeFormat().resolvedOptions().timeZone`,
   `Date.prototype.getTimezoneOffset()`), but browser-wit exposes neither.
3. **Insecure-seed.** `wasi:random/insecure-seed.get-insecure-seed ->
   tuple<u64,u64>` — trivial to satisfy from `crypto.getRandomValues`,
   but there is no browser-wit function that returns a pair of u64s
   directly.
4. **Terminal detection.** `terminal-{input,output,stdin,stdout,stderr}`
   at p3 are optional (`get-terminal-* -> option<*>`). Bridge can return
   `none` without a browser-wit primitive, but a helper such as
   `browser:stdio/is-tty: func(stream: stream-kind) -> bool` would
   avoid stubbing lies for embedders (Deno, Bun) that *do* have TTYs.
5. **Filesystem breadth.** The p3 `descriptor` resource carries the
   POSIX-adjacent surface (`open-at`, `read-directory`, `stat`,
   `stat-at`, `link-at`, `rename-at`, `symlink-at`, `unlink-file-at`,
   `remove-directory-at`, `readlink-at`, `create-directory-at`,
   `set-times`, `set-times-at`, `advise`, `sync`, `sync-data`,
   `set-size`, `get-flags`, `get-type`, `metadata-hash`,
   `metadata-hash-at`, `is-same-object`, `read-via-stream`,
   `write-via-stream`, `append-via-stream`). browser-wit has
   `open/read/write/close/stat` on an opaque `u32` fd. Everything else
   is missing.
6. **HTTP surface.** `wasi:http/types@0.3.0` is roughly 220 lines of
   WIT (fields resource, request/response resources, request-options,
   30+ error-code arms, trailers, streaming bodies). `browser:fetch`
   is 74 lines and mostly records. The bridge can express only the
   subset that fetch can fulfill.
7. **Raw sockets.** `wasi:sockets` has no browser-wit analogue. This
   is **accept-as-unsupported** — browsers do not expose TCP/UDP. The
   bridge must still export the interfaces so `wasi:cli/command`
   guests link; every socket op returns `access-denied`.

### 2.2 Wrong shape (mapping loses information)

- **`browser:process/exit(status: u32)` vs `wasi:cli/exit`.** p3 splits
  the surface into `exit(status: result)` (success/failure only) and
  `exit-with-code(status-code: u8)` (numeric code, u8 range). u32 is
  a superset of u8 for exit-with-code but has no way to express the
  bare `result` variant without inventing a sentinel. **Bridge cannot
  round-trip the distinction.**
- **`browser:filesystem/preopens.count/name(index)` vs
  `wasi:filesystem/preopens.get-directories`.** p3 hands out
  `descriptor` resources bundled with their paths; browser-wit hands
  out an integer id space and a `name(index)` accessor. Bridge has to
  synthesize a `descriptor` resource per preopen and remember the
  mapping — wasteful, but works.
- **`browser:time/wall.datetime.seconds: u64` vs `system-clock.instant.seconds: s64`.**
  Pre-1970 timestamps unrepresentable. Not a practical blocker for
  bridge-level guests, but the mapping should be documented.
- **`browser:crypto/random.get-random-bytes(len)` vs
  `wasi:random.get-random-bytes(max-len)`.** browser mandates exact
  fill or trap; wasi:random permits short reads and requires the caller
  to loop. Direction of the mismatch is safe (bridge can always
  short-return), but the browser-wit docstring's *"host MUST NOT
  return bytes shorter than `len`"* is stricter than wasi:random needs
  and blocks a future browser impl that legitimately wants to short-read.
- **`browser:fetch.method: enum` vs `wasi:http/types.method: variant`.**
  wasi:http admits `other(string)` (WebDAV, PROPFIND, custom methods)
  and includes `connect`, `trace`. browser-wit's enum omits those and
  cannot round-trip.
- **`browser:fetch.header: list<record{name,value}>` vs
  `wasi:http/types.fields: resource`.** wasi:http headers are a mutable
  resource with `append`, `delete`, `get-and-delete`, `clone`. Passing
  the wire-format `list<record>` through a bridge that must produce a
  `fields` resource forces the bridge to materialize a resource on
  every call; acceptable for outbound requests, awkward for inbound
  proxy scenarios.
- **`browser:fetch.body: option<list<u8>>` (eager) vs p3 body
  `option<stream<u8>>` + trailers future.** Eager buffering breaks
  large-upload use cases and defeats the point of Fetch's duplex
  streams (Chrome 105+). Bridge cannot back-fill without a
  browser-side lazy source.
- **`browser:stdio.write: func(bytes: list<u8>) -> result<u32, io-error>`
  (sync) vs `wasi:cli/stdout.write-via-stream(data: stream<u8>) ->
  future<result<_, error-code>>` (async).** Bridge synthesizes the
  stream/future by consuming the CM stream in a loop and forwarding
  chunks to `browser:stdio.write`. Substrate is OK; the shape gap is
  entirely in the bridge, not in browser-wit itself.

### 2.3 Underspecified (present but thin)

- `browser:filesystem/types.fs-error` has 5 arms (`not-found`,
  `permission-denied`, `invalid-argument`, `io(string)`, `other(string)`).
  wasi:filesystem `error-code` has 30+ arms. Bridge must fold — many
  filesystem callers depend on the finer granularity for POSIX
  compatibility.
- `browser:fetch.fetch-error` has three arms
  (`network(string)`, `headers-too-large(string)`, `invalid-url`).
  wasi:http `error-code` has 30+ (DNS-timeout, TLS-alert, HTTP/1.1
  parse, connection-limit, ...). Bridge collapses everything to
  `internal-error(some(...))` and drops information.
- `browser:process/env` uses `count/get-at(index)/lookup(name)` —
  works, but forces two RPCs to satisfy p3's one-shot
  `get-environment -> list<tuple<string,string>>`. Add an `all: func()
  -> list<tuple<string,string>>` and mark the existing three as
  compat.

## 3. Recommendations

### 3.1 Extend existing interfaces (small, cheap)

- **`browser:time`:**
  - `sleep: async func(ns: u64)` — backed by `setTimeout(_,
    ms=ns/1e6)`. Unlocks `wasi:clocks/monotonic-clock.wait-for`.
  - `sleep-until: async func(mark: u64)` — backed by same.
  - `iana-id: func() -> option<string>` — backed by
    `Intl.DateTimeFormat().resolvedOptions().timeZone`.
  - `utc-offset-seconds: func(seconds-since-epoch: s64) -> option<s32>` —
    backed by `new Date(t*1000).getTimezoneOffset() * -60`.
  - Widen `datetime.seconds` to `s64`. Breaks 0.1 → 0.2.
- **`browser:crypto`:**
  - `get-insecure-random-bytes(len)`, `get-insecure-random-u64()` — alias
    to secure impl; documented as "no separate insecure source on the
    web platform."
  - `get-insecure-seed: func() -> tuple<u64, u64>`.
  - Relax the "MUST NOT short-return" docstring on
    `get-random-bytes` so bridges can pass short-read semantics
    through.
- **`browser:process`:**
  - `exit-with-code: func(status: u8)` alongside the existing
    `exit(u32)`. Deprecate `exit(u32)` in the next minor.
  - `env.all: func() -> list<tuple<string, string>>` for one-shot
    reads.
  - `initial-cwd: func() -> option<string>` to source
    `wasi:cli/environment.get-initial-cwd`.
- **`browser:fetch`:**
  - Widen `method` to `variant { get, head, post, put, delete, patch,
    options, connect, trace, other(string) }`.
  - Enrich `fetch-error` with at least
    `dns-error(string)`, `tls-error(string)`, `timeout`, `aborted`,
    `body-too-large(option<u64>)` — enough to fill wasi:http
    `error-code` without collapsing to `internal-error`.
  - Add `request-body-stream` resource mirroring `body-stream` for
    lazy uploads (Chrome duplex streams). Behind a feature flag; hosts
    without duplex fetch fall back to eager `option<list<u8>>`.

### 3.2 Add new browser-wit interfaces

- **`browser:websocket@0.1.0`** — one resource with `open`, `send`,
  `receive`, `close`. Not part of wasi:sockets, but the closest thing
  a browser can offer any TCP-shaped guest; document as a separate
  namespace (not a wasi:sockets substitute).
- **`browser:opfs@0.2.0`** (or expand `browser:filesystem`) — the p3
  descriptor surface is large enough that a straight expansion of the
  current interface will double its size. Consider a second package,
  or bump `browser:filesystem` to `@0.2.0` and add: `open-at`,
  `read-directory`, `create-directory-at`, `remove-directory-at`,
  `rename-at`, `unlink-file-at`, `read-via-stream(offset)`,
  `write-via-stream(offset)`, `append-via-stream`, `set-times`,
  `metadata-hash`. Keep the u32 fd shape for the bare-core adapter;
  add a parallel `descriptor` resource for CM consumers per
  `docs/wit-conventions.md`.
- **`browser:subtle-crypto@0.1.0`** — hashing, signing, HKDF.
  Referenced in `crypto.wit` docstring as future work. Not required
  for MVP.

### 3.3 Accept-as-unsupported

- **Raw TCP/UDP sockets.** Bridge exports `wasi:sockets` with every
  op returning `access-denied`. No browser-wit primitive proposed.
- **`wasi:http/handler` (incoming).** Only reachable on server-shaped
  hosts (Workers, Deno). Route through `workers-wit` / `deno-wit`
  rather than force it into browser-wit.
- **POSIX filesystem semantics that OPFS cannot honour** — hard links,
  symlinks pointing outside the OPFS root, sync `fsync` guarantees.
  Bridge returns `unsupported`; browser-wit does not lie about them.

### 3.4 Landing order

**Phase 1 — hello-world wasi:cli guest links and runs.** Add
`exit-with-code(u8)` to `browser:process/exit`; add `sleep`/`sleep-until`
to `browser:time` (so the transitive `wasi:clocks/imports` link even
if unused). Everything else in `wasi:cli/command`'s import list can be
bridge-side stubs.

**Phase 2 — MVP set (wasi-p3-clocks + wasi-p3-random + wasi-p3-cli +
wasi-p3-http).** Land: timezone functions on `browser:time`; insecure
+ insecure-seed on `browser:crypto`; env.all + initial-cwd on
`browser:process`; enriched method + error variants on `browser:fetch`;
lazy request-body stream on `browser:fetch`; s64 widening on
`browser:time.datetime`.

**Phase 3 — filesystem-serious guests.** Expand `browser:filesystem`
to the full p3 descriptor surface (or fork into `browser:opfs`).

**Phase 4 — cross-cutting.** WebSocket namespace; SubtleCrypto
package; `is-tty` helper on `browser:stdio`.

## 4. Reference — signatures cited

- `wasi:cli/exit@0.3.0` — `exit: func(status: result); exit-with-code:
  func(status-code: u8);` (`wasi-rs/wit/wasip3/cli/exit.wit`).
- `wasi:cli/stdout@0.3.0` — `write-via-stream: func(data: stream<u8>)
  -> future<result<_, error-code>>;`
  (`wasi-rs/wit/wasip3/cli/stdio.wit`).
- `wasi:clocks/monotonic-clock@0.3.0.wait-for` — `async func(how-long:
  duration);` (`wasi-rs/wit/wasip3/clocks/monotonic-clock.wit`).
- `wasi:clocks/system-clock@0.3.0.instant` — `record { seconds: s64,
  nanoseconds: u32 }` (`wasi-rs/wit/wasip3/clocks/system-clock.wit`).
- `wasi:filesystem/preopens@0.3.0.get-directories` — `func() ->
  list<tuple<descriptor, string>>` (`wasi-rs/wit/wasip3/filesystem/preopens.wit`).
- `wasi:http/types@0.3.0.request.new` — `static func(headers: headers,
  contents: option<stream<u8>>, trailers: future<result<option<trailers>,
  error-code>>, options: option<request-options>) -> tuple<request,
  future<result<_, error-code>>>` (`wasi-rs/wit/wasip3/http/types.wit`).
- `browser:process/exit.exit` — `func(status: u32);` (`process.wit`).
- `browser:filesystem/preopens` — `count/name(index)` pair
  (`filesystem.wit`).
- `browser:time/wall.datetime` — `record { seconds: u64, nanoseconds:
  u32 }` (`time.wit`).
- `browser:fetch.send` — `func(req: request) -> fetch-result;` (sync;
  `fetch.wit`).
