# wasmos:browser-* primitives — surface enumeration

The *sole* JS seam for the browser WASI lane.  Each `wasi:*`
interface a cognition workload imports gets satisfied by a wasm
component in `@wasmos/wasi-browser-*` that imports from this set
and nothing else.

See the top-level plan at
`cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md`
for how this fits into the arc.

## Survey — current import needs

Enumerated 2026-10-01 against every live composed artifact in
`cognition/web/public/runtime/*.wasm` + `cognition/dist/*.wasm`:

| wasi:* interface              | artifacts that import it | needs a browser primitive? |
|-------------------------------|-------------------------|---------------------------|
| `wasi:cli/environment`        | detect, segment, ocr    | **yes** — env/args source |
| `wasi:cli/exit`               | detect, segment, ocr    | no — component throws trap |
| `wasi:cli/stdin`              | detect, segment, ocr    | optional (default: EOF) |
| `wasi:cli/stdout`             | detect, segment, ocr    | **yes** — write sink |
| `wasi:cli/stderr`             | detect, segment, ocr    | **yes** — write sink |
| `wasi:cli/terminal-*` (5)     | all                     | no — all return option-none |
| `wasi:clocks/wall-clock`      | detect, segment, ocr    | **yes** — wall time source |
| `wasi:clocks/monotonic-clock` | (none in current set)   | **yes** — add anyway for Phase 2 |
| `wasi:filesystem/types`       | detect, segment, ocr    | **yes** — file ops |
| `wasi:filesystem/preopens`    | detect, segment, ocr    | **yes** — preopen set |
| `wasi:io/error`               | detect, segment, ocr    | no — opaque error resource |
| `wasi:io/streams`             | detect, segment, ocr    | no — streams fed from console/opfs/fetch |
| `wasi:io/poll`                | (none in current set)   | add if needed later |
| `wasi:random/random`          | detect, segment, ocr    | **yes** — RNG source |
| `wasi:http/*`                 | (none in current set)   | add in Phase 2.6 |

Classify / embed / embed-e5 / gliner import nothing wasi:* beyond
`wasi:cli/terminal-*` at the outer world — their inner stack is
collapsed to `wasip2:host/primitives` by the current adopt
wrapper.  Phase 3 migration promotes them off that shim too, at
which point they'll import the same wasi:* set as detect/segment.

## Browser-primitive interfaces

Six interfaces, 16 functions total.  Each function has a direct
browser API mapping and ships with a WIT signature in Phase 0.3.

### `wasmos:browser-env` — environment + args

Static source of command-line-shaped data.  No I/O.

| func        | signature                              | browser API    |
|-------------|----------------------------------------|----------------|
| `get-env`   | `func() -> list<tuple<string,string>>` | constructor-opt map |
| `get-args`  | `func() -> list<string>`               | constructor-opt list |

Backs `wasi:cli/environment.get-environment` + `get-arguments`.

### `wasmos:browser-console` — stdout / stderr / stdin

Line-level write to the DevTools console by default.  stdin reads
return EOF unless an xterm.js-style provider is wired at
construction time.

| func                | signature                              | browser API    |
|---------------------|----------------------------------------|----------------|
| `write-stdout`      | `func(bytes: list<u8>)`                | `console.log(decode(bytes))` |
| `write-stderr`      | `func(bytes: list<u8>)`                | `console.error(decode(bytes))` |
| `read-stdin`        | `func(max: u64) -> list<u8>`           | configurable stream; default returns `[]` (EOF) |

Backs `wasi:cli/{stdin,stdout,stderr}.get-*` + `wasi:io/streams.{input,output}-stream` reads/writes against those handles.

### `wasmos:browser-clock` — wall + monotonic time

| func                   | signature         | browser API              |
|------------------------|-------------------|--------------------------|
| `wall-now-ns`          | `func() -> u64`  | `Date.now() * 1_000_000` |
| `monotonic-now-ns`     | `func() -> u64`  | `performance.now() * 1_000_000` |
| `monotonic-resolution-ns` | `func() -> u64` | `1_000_000` (1ms ≈ performance.now resolution) |

Backs `wasi:clocks/{wall,monotonic}-clock.{now,resolution}`.

### `wasmos:browser-opfs` — file system over OPFS

Preopen set is constructor-configured.  Resource `file-handle` is
opaque; callers only pass handles back and forth.

| func             | signature                                                | browser API          |
|------------------|----------------------------------------------------------|----------------------|
| `list-preopens`  | `func() -> list<string>`                                 | constructor-opt list |
| `open`           | `func(preopen-index: u32, path: string, write: bool) -> result<file-handle, error-code>` | `getDirectoryHandle(preopen).getFileHandle(path)` |
| `read`           | `func(handle: file-handle, offset: u64, max: u64) -> result<list<u8>, error-code>` | `FileSystemFileHandle.getFile().slice()` |
| `write`          | `func(handle: file-handle, offset: u64, bytes: list<u8>) -> result<u64, error-code>` | `createWritable().write(...)` |
| `stat`           | `func(handle: file-handle) -> result<stat-record, error-code>` | `getFile().size`, `getFile().lastModified` |
| `close`          | `func(handle: file-handle)`                              | resource-drop |

Error code is a small enum: `not-found`, `permission-denied`, `invalid-arg`, `io-error`.  Stat record: `{kind: file \| dir, size: u64, mtime-ns: u64}`.

Backs the whole `wasi:filesystem/{types,preopens}` surface — the
wasi-browser-fs component maps between wasi's descriptor abstraction
and these flat ops.

### `wasmos:browser-crypto` — RNG

| func           | signature                      | browser API          |
|----------------|--------------------------------|----------------------|
| `random-bytes` | `func(len: u64) -> list<u8>`   | `crypto.getRandomValues` |

Backs `wasi:random/random.get-random-bytes` and `get-random-u64`.

### `wasmos:browser-fetch` — HTTP (Phase 2.6 only; stub here)

Will be filled in when http joins the arc (see plan 2.6 /
`wasiHttpEnabled` path).  Skeleton for now:

| func             | signature                                                                                                                       | browser API     |
|------------------|---------------------------------------------------------------------------------------------------------------------------------|-----------------|
| `send-request`   | `func(method: string, url: string, headers: list<tuple<string,string>>, body: list<u8>) -> result<response-handle, error-code>` | `fetch(...)`    |
| `read-response-chunk` | `func(handle: response-handle, max: u64) -> result<list<u8>, error-code>`                                              | `response.body.getReader().read()` |
| `cancel`         | `func(handle: response-handle)`                                                                                                 | `AbortController.abort()` |

## Function count

16 live + 3 http-deferred = 19.  Under the 30-func cap set in the plan.

## Mapping back — "which browser primitive satisfies which wasi call"

Reverse index for the Rust wasi-browser-* components in Phase 2.

- `wasi:cli/environment.get-environment` → `wasmos:browser-env.get-env`
- `wasi:cli/environment.get-arguments` → `wasmos:browser-env.get-args`
- `wasi:cli/stdin.get-stdin` → component-internal stream backed by `wasmos:browser-console.read-stdin`
- `wasi:cli/stdout.get-stdout` → component-internal stream backed by `wasmos:browser-console.write-stdout`
- `wasi:cli/stderr.get-stderr` → component-internal stream backed by `wasmos:browser-console.write-stderr`
- `wasi:cli/exit.exit` → no primitive; component throws
- `wasi:cli/terminal-*` → no primitive; all return option-none
- `wasi:clocks/wall-clock.now` → `wasmos:browser-clock.wall-now-ns` + split into (seconds, nanoseconds)
- `wasi:clocks/monotonic-clock.now` → `wasmos:browser-clock.monotonic-now-ns`
- `wasi:clocks/monotonic-clock.resolution` → `wasmos:browser-clock.monotonic-resolution-ns`
- `wasi:filesystem/preopens.get-directories` → `wasmos:browser-opfs.list-preopens`
- `wasi:filesystem/types.open-at` → `wasmos:browser-opfs.open`
- `wasi:filesystem/types.read-via-stream` → component-internal stream backed by `wasmos:browser-opfs.read`
- `wasi:filesystem/types.stat` → `wasmos:browser-opfs.stat`
- `wasi:io/streams.{input,output}-stream` → component-internal state fed from console/opfs/fetch
- `wasi:io/error` → component-internal resource
- `wasi:random/random.get-random-bytes` → `wasmos:browser-crypto.random-bytes`
- `wasi:random/random.get-random-u64` → derived from random-bytes

Note the pattern: Rust wasi:*-implementor components own their own
state (stream registry, error table, preopen descriptors).  The
JS seam provides only the irreducible platform primitives
(console, OPFS, fetch, crypto, env, clock).

## Open design points for 0.2

The resolution doc at `./design-decisions.md` picks a direction
for each.  Short list:

1. **OPFS preopens vs. absolute paths.**  WIT uses a `preopen-index`
   on `open`; absolute paths flow through at the wasi:filesystem
   layer only.  Resolved below.
2. **Fetch streaming shape.**  Response bodies via chunked
   `read-response-chunk` rather than collect-and-return (lets large
   downloads start processing before complete).
3. **Console write granularity.**  Byte-level writes with the JS
   impl buffering per-newline for console.log display.  Avoids
   losing partial-line output on crash while matching DevTools UX.
4. **Version strategy.**  Single `@0.1.0` on each `wasmos:browser-*`
   interface; evolve additively.  Breaking changes bump a new
   interface (`wasmos:browser-opfs2`) rather than a version
   suffix.
5. **env/args scope.**  Static at construction; no mutation after
   boot.  Matches wasi semantics (env is frozen at component
   startup).

## File layout — Phase 0.3

```
wasmos/wit/browser-primitives/
├── README.md             (this file)
├── design-decisions.md   (0.2 resolutions)
├── console.wit
├── env.wit
├── opfs.wit
├── fetch.wit
├── clock.wit
└── crypto.wit
```

Each `.wit` file declares `package wasmos:browser@0.1.0;` and one
interface.  Phase 2 Rust components import these via
`use wasmos:browser/*@0.1.0`.
