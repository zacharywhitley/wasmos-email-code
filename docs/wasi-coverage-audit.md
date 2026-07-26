# browser-wit coverage audit — WASI Preview 3 (and Preview 2)

**Status:** Draft — snapshot of browser-wit against the wasi:* surface
a `browser-wasi` bridge component (planned in the
[`next-browser-wasi-repo`](https://github.com/tegmentum/browser-wasi)
sibling) must satisfy.

**Update 2026-07-25:** Phase 1 and Phase 2 additions from §3.4 have
landed on `browser:time` (0.1 → 0.2), `browser:crypto` (still 0.1),
`browser:process` (still 0.1), and `browser:fetch` (0.1 → 0.2). The
coverage matrix and gaps list below are annotated inline with
`[shipped 2026-07-25]` where the underlying primitive now exists;
residual filesystem / sockets / http-server work is unchanged.

**Update 2026-07-26:** Phase 3 filesystem completes for the
OPFS-representable surface. `browser:filesystem` 0.2.1 → 0.2.2
grew `fs-stat-at`, `fs-set-size`, `fs-open-directory-at`, and the
`oflags::append` bit. The wasi:filesystem bridge in
`browser-wasi` graduates `descriptor.{stat-at, set-size,
append-via-stream}` and the directory arm of `descriptor.open-at`
from `error-code::unsupported` to real behaviour. The remaining
`unsupported` returns are the permanent OPFS-imposed gaps
(symlink / hardlink family) formalised in §3.3.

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
| `wasi:clocks/monotonic-clock@0.3.0` | `browser:time/monotonic`                     | Covered          | `now` + `resolution` + `sleep` + `sleep-until` [shipped 2026-07-25] |
| `wasi:clocks/system-clock@0.3.0`    | `browser:time/wall`                          | Covered          | `datetime.seconds` widened to `s64` [shipped 2026-07-25] |
| `wasi:clocks/timezone@0.3.0`        | `browser:time/timezone`                      | Covered          | `iana-id` + `utc-offset-seconds` [shipped 2026-07-25] |
| `wasi:clocks/monotonic-clock@0.2.0` | `browser:time/monotonic`                     | Partial          | `subscribe_*` (poll-based) needs a stub via CM poll shims |
| `wasi:clocks/wall-clock@0.2.0`      | `browser:time/wall`                          | Covered          | s64 widening also fixes p2 [shipped 2026-07-25] |
| `wasi:random/random@0.3.0`          | `browser:crypto/random`                      | Covered          | Docstring relaxed to permit short-reads [shipped 2026-07-25] |
| `wasi:random/insecure@0.3.0`        | `browser:crypto/random`                      | Covered          | Dedicated `get-insecure-random-*` funcs (alias secure) [shipped 2026-07-25] |
| `wasi:random/insecure-seed@0.3.0`   | `browser:crypto/random.get-insecure-seed`    | Covered          | `tuple<u64,u64>` seed primitive [shipped 2026-07-25] |
| `wasi:cli/environment@0.3.0`        | `browser:process/env` + `browser:process/args` | Covered        | `env.all` + `env.initial-cwd` [shipped 2026-07-25] |
| `wasi:cli/exit@0.3.0`               | `browser:process/exit`                       | Covered          | `exit-with-code(u8)` added alongside legacy `exit(u32)` [shipped 2026-07-25]; bridge maps `exit(result)` to the u8 variant |
| `wasi:cli/stdin@0.3.0`              | `browser:stdio/stdin`                        | Wrong shape      | p3 returns `stream<u8> + future`; browser is sync `list<u8>` |
| `wasi:cli/stdout@0.3.0`             | `browser:stdio/stdout`                       | Wrong shape      | p3 consumes `stream<u8>`; browser is sync `list<u8>` |
| `wasi:cli/stderr@0.3.0`             | `browser:stdio/stderr`                       | Wrong shape      | Same as stdout |
| `wasi:cli/terminal-{input,output,stdin,stdout,stderr}@0.3.0` | — | Missing         | Bridge can stub `get-terminal-* -> none`; no browser-wit primitive needed |
| `wasi:cli/run@0.3.0`                | n/a                                          | Exported by guest| Bridge does not implement |
| `wasi:filesystem/types@0.3.0`       | `browser:filesystem/types` + `.../files`     | Broadly covered  | OPFS-representable surface complete after 0.2.2 (stat-at, set-size, open-at for dirs, append oflag) [shipped 2026-07-26]; only symlink/hardlink family (link-at / symlink-at / readlink-at) permanently unsupported — OPFS has no way to represent them |
| `wasi:filesystem/preopens@0.3.0`    | `browser:filesystem/preopens`                | Wrong shape      | browser gives `count`+`name(i)`; p3 gives `list<tuple<descriptor,string>>` |
| `wasi:sockets/types@0.3.0`          | —                                            | Missing (WAD)    | Browsers cannot expose raw TCP/UDP — bridge stubs to `access-denied` |
| `wasi:sockets/ip-name-lookup@0.3.0` | —                                            | Missing          | DNS could be polyfilled via `fetch`, but out of scope for MVP |
| `wasi:http/types@0.3.0`             | `browser:fetch` (records only)               | Under            | Method now variant with `connect`/`trace`/`other(string)` [shipped 2026-07-25]; `request-body-stream` resource added [shipped 2026-07-25]; `fetch-error` enriched with `dns`/`tls`/`timeout`/`aborted`/`body-too-large`/`unsupported` [shipped 2026-07-25]. Still missing: trailers, request-options, `fields` resource |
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

1. ~~**Async timers.** `wasi:clocks/monotonic-clock@0.3.0.wait-for` /
   `wait-until` have no browser-side primitive.~~ **[shipped 2026-07-25
   in `browser:time@0.2.0`]** — `monotonic.sleep` and `sleep-until`
   land the async primitive. Bridge maps directly.
2. ~~**Timezone.** `wasi:clocks/timezone` needs `iana-id -> option<string>`
   and `utc-offset(instant) -> option<s64>`.~~ **[shipped 2026-07-25 in
   `browser:time@0.2.0`]** — `timezone.iana-id` returns `string` (UTC
   fallback per ECMA-402) and `utc-offset-seconds` returns `s32`. Note
   the shape drift from the recommendation: `option<>` collapsed to
   plain values because the underlying web-platform APIs never fail on
   modern browsers; audit-doc §3.1 rec updated accordingly.
3. ~~**Insecure-seed.** `wasi:random/insecure-seed.get-insecure-seed ->
   tuple<u64,u64>`~~. **[shipped 2026-07-25 in `browser:crypto@0.1.0`]**
   — `random.get-insecure-seed` matches the wasi shape exactly.
4. **Terminal detection.** `terminal-{input,output,stdin,stdout,stderr}`
   at p3 are optional (`get-terminal-* -> option<*>`). Bridge can return
   `none` without a browser-wit primitive, but a helper such as
   `browser:stdio/is-tty: func(stream: stream-kind) -> bool` would
   avoid stubbing lies for embedders (Deno, Bun) that *do* have TTYs.
5. ~~**Filesystem breadth.** The p3 `descriptor` resource carries the
   POSIX-adjacent surface (`open-at`, `read-directory`, `stat`,
   `stat-at`, `link-at`, `rename-at`, `symlink-at`, `unlink-file-at`,
   `remove-directory-at`, `readlink-at`, `create-directory-at`,
   `set-times`, `set-times-at`, `advise`, `sync`, `sync-data`,
   `set-size`, `get-flags`, `get-type`, `metadata-hash`,
   `metadata-hash-at`, `is-same-object`, `read-via-stream`,
   `write-via-stream`, `append-via-stream`). browser-wit has
   `open/read/write/close/stat` on an opaque `u32` fd. Everything else
   is missing.~~ **[largely shipped 2026-07-25 in
   `browser:filesystem@0.2.0`/`@0.2.1` and closed 2026-07-26 in
   `@0.2.2`]** — every OPFS-representable descriptor method now has a
   real backing primitive (see §3.2 for the primitive list). The only
   remaining `error-code::unsupported` returns from the bridge are
   the permanent OPFS-imposed gaps formalised in §3.3
   (symlink-at / readlink-at / link-at).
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

- ~~**`browser:process/exit(status: u32)` vs `wasi:cli/exit`.**~~
  **[shipped 2026-07-25 in `browser:process@0.1.0`]** — added
  `exit.exit-with-code(status-code: u8)` alongside the existing
  `exit.exit(u32)`. Bridge maps `wasi:cli/exit.exit(ok)` →
  `exit-with-code(0)`, `exit(err)` → `exit-with-code(1)`, and
  `wasi:cli/exit.exit-with-code(n)` → `exit-with-code(n)` directly.
  The u32 arm is retained for compat and marked SHOULD-NOT for new
  callers in the interface docstring.
- **`browser:filesystem/preopens.count/name(index)` vs
  `wasi:filesystem/preopens.get-directories`.** p3 hands out
  `descriptor` resources bundled with their paths; browser-wit hands
  out an integer id space and a `name(index)` accessor. Bridge has to
  synthesize a `descriptor` resource per preopen and remember the
  mapping — wasteful, but works.
- ~~**`browser:time/wall.datetime.seconds: u64` vs
  `system-clock.instant.seconds: s64`.**~~ **[shipped 2026-07-25 in
  `browser:time@0.2.0`]** — `datetime.seconds` widened to `s64`.
  Breaking change; consumers pinned to `@0.1.0` see the old shape.
- ~~**`browser:crypto/random.get-random-bytes(len)` vs
  `wasi:random.get-random-bytes(max-len)`.**~~ **[shipped 2026-07-25
  in `browser:crypto@0.1.0`]** — docstring relaxed to permit short
  reads. Additive (docstring-only) so no version bump.
- ~~**`browser:fetch.method: enum` vs `wasi:http/types.method:
  variant`.**~~ **[shipped 2026-07-25 in `browser:fetch@0.2.0`]** —
  widened to `variant { get, head, post, put, delete, patch, options,
  connect, trace, other(string) }`. Breaking change; consumers pinned
  to `@0.1.0` see the enum shape.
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
  streams (Chrome 105+). **Partially addressed 2026-07-25** in
  `browser:fetch@0.2.0`: `request.body-stream: option<request-body-stream>`
  added alongside eager `body`. Hosts without Fetch-duplex support
  MUST fail `send` with `fetch-error::unsupported("duplex-body")`
  rather than silently buffer. Trailers still unbridged.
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
- ~~`browser:fetch.fetch-error` has three arms~~ **[partially shipped
  2026-07-25 in `browser:fetch@0.2.0`]** — enriched with `dns(string)`,
  `tls(string)`, `timeout`, `aborted`, `body-too-large(option<u64>)`,
  and `unsupported(string)`. Enough to fill wasi:http `error-code`
  without collapsing to `internal-error`; the 20+ finer-granular arms
  (HTTP/1.1 parse, connection-limit, TLS-alert level) still fold to
  `network(string)` at the bridge.
- ~~`browser:process/env` uses `count/get-at(index)/lookup(name)`~~
  **[shipped 2026-07-25 in `browser:process@0.1.0`]** — added
  `env.all: func() -> list<tuple<string, string>>` and
  `env.initial-cwd: func() -> option<string>`. The count/get-at/lookup
  trio is retained for compat.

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
  `docs/wit-conventions.md`. **Directory iteration shipped
  2026-07-25 in `browser:filesystem@0.2.0`:** `fs-readdir-open` /
  `fs-readdir-next` / `fs-readdir-close` + `record fs-dirent`
  (three-call iterator mirroring the `wasip2:host/primitives` shape).
  **The remainder of the growth list shipped 2026-07-25 in
  `browser:filesystem@0.2.1`:**
  - `fs-mkdir-at`, `fs-unlink-at`, `fs-rmdir-at`, `fs-rename-at` —
    directory mutation split three ways (mkdir + unlink + rmdir)
    instead of one flag-based `remove-entry(recursive?)` to preserve
    POSIX semantics without forcing hosts to stat before deciding.
    Rename is cross-preopen at the wire; OPFS-backed hosts land on
    `FileSystemHandle.move()` where available and copy+delete
    fallback elsewhere (documented as non-atomic).
  - `fs-pread`, `fs-pwrite` — positional read/write with an explicit
    offset argument; the fd's current offset is not advanced.
    Maps to `FileSystemSyncAccessHandle.{read,write}(buffer, {at})`.
  - `fs-set-times`, `fs-set-times-at` — bool-gated
    (mtime-set, mtime-ns, atime-set, atime-ns) instead of a
    `no-change / now / timestamp` variant to keep the wire cheap;
    the "now" semantics live at the wasi:filesystem bridge above
    (resolves `browser:time/wall.now` and passes the ns value).
    OPFS has no atime/mtime mutation surface — hosts return
    `permission-denied` on the web; server-shaped hosts bounce to
    `utimes(2)`.
  - `metadata-hash` / `metadata-hash-at` are synthesised in the
    browser-wasi bridge from `stat` output (kind + size + mtime-ns +
    preopen-anchored path) rather than a dedicated primitive — OPFS
    exposes no stable dev/inode, and the WASI spec explicitly leaves
    the hash function's stability implementation-defined.

  **The last four OPFS-representable holes shipped 2026-07-26 in
  `browser:filesystem@0.2.2`:**
  - `fs-stat-at` — path-based stat under a preopen or nested-dir
    (backs `wasi:filesystem/types.descriptor.stat-at`, and lets
    `metadata-hash-at` skip its open+stat+close dance).
  - `fs-set-size` — truncate/extend a regular file (backs
    `descriptor.set-size`; OPFS `SyncAccessHandle.truncate(size)`).
  - `fs-open-directory-at` — opens a nested directory as a new
    descriptor (backs the directory branch of
    `descriptor.open-at` when `open-flags::directory` is set;
    enables nested `read-directory` and per-nested-dir `stat-at`).
    Directory fds share the u32 slot family with file fds; hosts
    MUST allocate them above `preopens.count()` so preopen indices
    do not collide.
  - `oflags::append` — bit 4, additive on top of the 0.2.1 flag
    set. Setting it makes `files.open` initialise the fd's
    implicit-offset cursor to end-of-file; the browser-wasi bridge
    routes `descriptor.append-via-stream` through it (opens a
    fresh append-mode fd, wraps as an implicit-offset OutputStream).

  With 0.2.2 landed, the audit's original `open-at`-for-directories
  gap is closed. The remaining `error-code::unsupported` returns on
  the `wasi:filesystem` side are the permanent OPFS gaps formalised
  in §3.3 (symlink / hardlink family).
- **`browser:subtle-crypto@0.1.0`** — hashing, signing, HKDF.
  Referenced in `crypto.wit` docstring as future work. Not required
  for MVP.

### 3.3 Accept-as-unsupported

- **Raw TCP/UDP sockets.** Bridge exports `wasi:sockets` with every
  op returning `access-denied`. No browser-wit primitive proposed.
- **`wasi:http/handler` (incoming).** Only reachable on server-shaped
  hosts (Workers, Deno). Route through `workers-wit` / `deno-wit`
  rather than force it into browser-wit.
- **POSIX filesystem semantics that OPFS cannot honour.** Bridge
  returns `error-code::unsupported`; browser-wit does not lie about
  them. Formalised as **permanent** — none is fixable without a
  matching OPFS primitive, which the WICG File System Access spec
  does not plan and no shipping browser exposes:
  - `wasi:filesystem/types.descriptor.symlink-at` — OPFS has no
    symlink primitive; `FileSystemHandle` cannot represent a symlink
    as anything other than a copy of the target.
  - `wasi:filesystem/types.descriptor.readlink-at` — no symlinks
    exist to be read.
  - `wasi:filesystem/types.descriptor.link-at` — OPFS has no
    hardlink primitive; every `FileSystemFileHandle` has exactly one
    inode-equivalent.
  - Strict `fsync` durability guarantees — the bridge's `sync` /
    `sync-data` return `ok` (spec-legal best-effort) rather than
    trapping, but OPFS provides no ordering-vs-metadata guarantee
    a real `fsync(2)` caller might rely on.

### 3.4 Landing order

**Phase 1 — hello-world wasi:cli guest links and runs.** ~~Add
`exit-with-code(u8)`~~ **[done 2026-07-25]** and ~~`sleep`/`sleep-until`~~
**[done 2026-07-25]**. Everything else in `wasi:cli/command`'s import
list can be bridge-side stubs.

**Phase 2 — MVP set (wasi-p3-clocks + wasi-p3-random + wasi-p3-cli +
wasi-p3-http).** ~~Land: timezone functions on `browser:time`; insecure
+ insecure-seed on `browser:crypto`; env.all + initial-cwd on
`browser:process`; enriched method + error variants on `browser:fetch`;
lazy request-body stream on `browser:fetch`; s64 widening on
`browser:time.datetime`.~~ **[all done 2026-07-25]** — see the
per-interface notes in §2 for shape drift from the original
recommendations.

**Phase 3 — filesystem-serious guests.** Expand `browser:filesystem`
to the full p3 descriptor surface (or fork into `browser:opfs`).
*(landed 2026-07-25 through 2026-07-26 in `browser:filesystem@0.2.0`
+ `@0.2.1` + `@0.2.2` — see §3.2. Residual is limited to the
permanent-unsupported symlink/hardlink family formalised in §3.3;
every OPFS-representable descriptor method is real behaviour in the
browser-wasi bridge.)*

**Phase 4 — cross-cutting.** WebSocket namespace; SubtleCrypto
package; `is-tty` helper on `browser:stdio`. *(not started)*

**Residual open questions (surfaced during Phase 1/2 landing):**

- **`sleep(0)` and `sleep-until(past-deadline)` semantics.** Chose
  "resolve immediately without an error" in `browser:time@0.2.0`
  docstrings, matching `wasi:clocks/monotonic-clock.wait-for(0)`. If a
  future host wants to reject "obviously bogus" negative-equivalent
  inputs it will need a new arm on `time-error`.
- **`iana-id -> string` vs `option<string>`.** The recommendation
  originally called for `option<string>`; shipped as plain `string`
  because `Intl.DateTimeFormat().resolvedOptions().timeZone` is
  guaranteed non-empty by ECMA-402 (falls back to `"UTC"`). Consumers
  targeting older engines without full ECMA-402 will need to bump
  their JS runtime rather than expect a `none` return.
- **`utc-offset-seconds() -> s32` without an instant argument.**
  Recommendation suggested `func(seconds-since-epoch: s64) ->
  option<s32>`. Shipped without the argument — reflects the offset
  "now", so DST transitions cross calls. If a caller needs the offset
  at an arbitrary historical instant we will add a second function
  rather than reshape this one.
- **`request.body` and `request.body-stream` are both present on the
  same record; the host uses `body-stream` when set.** Considered
  splitting into a `variant body { eager, lazy }` but the record shape
  round-trips cleaner with existing 0.1.0 callers that pass `body:
  none, body-stream: none` for GETs.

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
- `browser:process/exit.exit` — `func(status: u32);` and, as of
  2026-07-25, `exit-with-code: func(status-code: u8);` (`process.wit`).
- `browser:filesystem/preopens` — `count/name(index)` pair
  (`filesystem.wit`).
- `browser:time/wall.datetime` — `record { seconds: s64, nanoseconds:
  u32 }` since `browser:time@0.2.0` (`time.wit`).
- `browser:time/monotonic.sleep` — `async func(duration-ns: u64) ->
  result<_, time-error>;` since 0.2.0 (`time.wit`).
- `browser:fetch.send` — `func(req: request) -> fetch-result;` (sync;
  `fetch.wit`).
