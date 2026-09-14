# browser-wasi

Layer-2 wasm bridge — imports **`browser:*`** (from
[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit))
and re-exports **`wasi:*`@0.2.3**. WASI semantics live inside the
wasm; the JS side collapses to booting the bridge and satisfying the
eight `browser:*` interfaces via
[`wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen)-emitted
glue against browser globals.

See [ADR-0005 in the wasmos repo](https://github.com/tegmentum/wasmos/blob/main/docs/adr/0005-browser-wasi-bridge.md)
for the full design rationale — where this component sits in the
three-layer sandwich, how it composes with `adapter-wasm-cm` and the
`wasi-p3-*-cm` preview-3 wrappers, and why Rust (not JS).

## Status

**Phase 1 (MVP) — landed:**

| WASI surface | Status | Backed by |
|---|---|---|
| `wasi:random/random` | Fully implemented | `browser:crypto/random` |
| `wasi:clocks/wall-clock` | Fully implemented | `browser:time/wall` |
| `wasi:clocks/monotonic-clock` `now` / `resolution` | Fully implemented | `browser:time/monotonic` |
| `wasi:cli/environment` | Fully implemented | `browser:process/{args, env}` |
| `wasi:cli/exit` | Fully implemented (both `exit` and `exit-with-code`) | `browser:process/exit` |
| `wasi:cli/stdin` + `wasi:cli/stdout` + `wasi:cli/stderr` | Fully implemented | `browser:stdio/{stdin, stdout, stderr}` |
| `wasi:io/streams` + `wasi:io/poll` + `wasi:io/error` | Fully implemented (sync-shaped, always-ready pollables) | Locally owned resources |

**Phase 2 (HTTP + real timer pollables) — landed:**

| WASI surface | Status | Backed by |
|---|---|---|
| `wasi:http/types` client-side (`fields`, `outgoing-request`, `outgoing-body`, `request-options`, `future-incoming-response`, `incoming-response`, `incoming-body`, `future-trailers`) | Fully implemented (buffered `list<u8>` bodies, 16 MiB cap) | `browser:fetch/fetch@0.2.0` |
| `wasi:http/types` server-side (`incoming-request`, `outgoing-response`, `response-outparam`) | Trap-stubbed | Browsers can't serve HTTP; resource types are never constructed on the wire since `incoming-handler` is not exported |
| `wasi:http/outgoing-handler` | Fully implemented | `browser:fetch.send` |
| `wasi:http/incoming-handler` | **Not exported** (deliberate non-goal) | Browsers have no listening-socket surface |
| `wasi:clocks/monotonic-clock` `subscribe-instant` / `subscribe-duration` | Fully implemented (graduated from Phase-1 traps) | Deadline pollables backed by `browser:time.sleep-until` via `wit_bindgen::block_on` |

Notes on the Phase-2 surface:

- Bodies are buffered end-to-end for the MVP; the OutgoingBody /
  IncomingBody streams read from and write to internal `Vec<u8>`
  buffers. Streaming — including Chrome-duplex request bodies via
  `browser:fetch.request-body-stream` — is a Phase 2.1 follow-up gated
  on wit-bindgen 0.60's `stream<u8>` import plumbing landing for
  `browser:fetch` (the mirror of the pattern `adapter-wasm-cm` uses on
  the native lane for `wasmos:host/http-streaming`).
- `request-options` timeouts are accepted at the surface but currently
  ignored: `browser:fetch` has no transport-timeout knobs today.
  Threading them requires either an AbortController-shaped browser-wit
  growth or a caller-side race against a
  `wasi:clocks/monotonic-clock.subscribe-duration` pollable — both
  scoped outside Phase 2.
- Error mapping (`browser:fetch/fetch-error` →
  `wasi:http/error-code`): the ten-arm `fetch-error` variant projects
  onto distinct error-code buckets (`dns(host)` →
  `DNS-error(payload)`, `tls` → `TLS-protocol-error`, `timeout` →
  `connection-timeout`, `body-too-large(cap)` →
  `HTTP-request-body-size(cap)`, `invalid-url` →
  `HTTP-request-URI-invalid`, `aborted` /
  `unsupported(what)` / `network(msg)` → `internal-error(Some(msg))`
  so no diagnostic string is lost across the boundary).
- Pollable tracker: the single `wasi:io/poll.pollable` resource is
  now an enum (`Ready` / `Deadline(u64)` /
  `HttpFuture(Rc<RefCell<PendingResponse>>)`). `ready()` inspects the
  variant (sync `browser_monotonic::now()` for `Deadline`; shared cell
  for `HttpFuture`); `block()` on a `Deadline` drives
  `browser:time.sleep-until` via `wit_bindgen::block_on`, which suspends
  the current CM task via the canonical `waitable-set.wait` builtin.

**Phase 3 (filesystem) — landed:**

Backed by `browser:filesystem/{types, preopens, files}`. The browser
primitive is deliberately narrow (opaque `u32` descriptors, byte-level
read/write at implicit current offset, host-side path resolution under
preopens); anything WASI adds on top of that surface returns
`error-code::unsupported` — not `unimplemented!()`, so guests can
catch and recover. Growing the primitive is tracked in the browser-wit
audit doc `docs/wasi-coverage-audit.md` §3.4 "Phase 3".

| `wasi:filesystem/types.descriptor` method | Status |
|---|---|
| `open-at` | Real — bounces to `browser:filesystem/files.open`; nested paths resolve under the ancestor preopen; the caller's path is recorded on the descriptor for `metadata-hash` |
| `read(len, offset=0)` | Real — bounces to `files.read` (implicit offset) |
| `read(len, offset!=0)` | Real — bounces to `files.fs-pread` (browser-wit @0.2.1); does not advance the fd's own offset |
| `write(buf, offset=0)` | Real — bounces to `files.write` (implicit offset) |
| `write(buf, offset!=0)` | Real — bounces to `files.fs-pwrite` (@0.2.1) |
| `read-via-stream(0)` / `write-via-stream(0)` | Real — construct a `wasi:io/streams.{input,output}-stream` resource sharing the fd via `Rc<FdCell>`; last drop closes |
| `read-via-stream(!=0)` / `write-via-stream(!=0)` | Real — positional stream carrying its own `Cell<u64>` cursor driven by `fs-pread` / `fs-pwrite`; does not race the fd's implicit-offset cursor |
| `append-via-stream` | `unsupported` — no append-mode oflag |
| `stat` | Real — `size`, `type`, `data-modification-timestamp` populated; `data-access-timestamp` + `status-change-timestamp` are `None` (browser primitive only reports mtime); `link-count` is always 1 |
| `stat-at` | `unsupported` — no stat-by-path primitive; use `open-at` + `stat` |
| `get-type` | Real — via `files.stat.kind` |
| `get-flags` | Real — replays the caller's flags recorded on open |
| `is-same-object` | Real — Rc pointer equality on fd cell + preopen root |
| `sync` / `sync-data` | No-op success (spec-legal — WASI describes both as best-effort hints) |
| `advise` | No-op success (spec-legal) |
| `create-directory-at` | Real — bounces to `files.fs-mkdir-at` (@0.2.1) |
| `unlink-file-at` | Real — bounces to `files.fs-unlink-at` (@0.2.1) |
| `remove-directory-at` | Real — bounces to `files.fs-rmdir-at` (@0.2.1) |
| `rename-at` | Real — bounces to `files.fs-rename-at` (@0.2.1); cross-preopen supported at the wire, OPFS-backed hosts may fall back to non-atomic copy+delete on older browsers lacking `FileSystemHandle.move()` |
| `read-directory` (+ `directory-entry-stream`) | Real (preopens only) — bounces to `browser:filesystem/files.fs-readdir-{open,next,close}` (added in browser-wit @0.2.0); the returned resource holds the iterator handle and closes it on drop. Nested-directory iteration is gated on browser-wit growing a directory-open primitive |
| `symlink-at`, `readlink-at`, `link-at` | `unsupported` — OPFS is symlink- and hardlink-free |
| `set-times` / `set-times-at` | Real — lower the `new-timestamp` variant (`no-change` / `now` / `timestamp(dt)`) to the `(bool, u64)` pair `files.fs-set-times{,-at}` accepts; `now` resolves via `browser:time/wall.now` bridge-side. **OPFS-backed hosts return `permission-denied`** — the File System Access API has no atime/mtime mutation surface. Server-shaped hosts (Deno, Node) bounce to `utimes(2)` |
| `set-size` | `unsupported` — no size-mutation primitive |
| `metadata-hash` | Real — synthesised from `stat` output (preopen-root + recorded path + kind + size + mtime, folded through a deterministic 128-bit FNV-1a-shaped mixer). No stable dev/inode in OPFS; two opens of the same path under the same preopen hash equal within a run |
| `metadata-hash-at` | Real — open+stat+close+hash. Files work; directory targets bubble up whatever `open()` returns (no directory-open oflag) |
| `types.filesystem-error-code(io-error)` | Returns `None` — browser IO errors carry no filesystem correlation |
| `preopens.get-directories` | Real — enumerates `browser:filesystem/preopens.count` + `.name` |

**Later phases** — Phase 2.1 (streaming HTTP bodies) and Phase 4 (the
remainder of the `browser-wit` migration surface). Sockets are a
deliberate non-goal (browsers can't open raw TCP; see ADR-0005
§Non-goals).

## Layout

```
browser-wasi/
├── Cargo.toml               # workspace (single crate today)
├── LICENSE                  # Apache-2.0
├── README.md
├── justfile                 # build / validate / dist recipes
├── rust-toolchain.toml      # stable + wasm32-unknown-unknown target
└── crates/
    └── browser-wasi/
        ├── Cargo.toml
        ├── src/
        │   └── lib.rs       # all impls (single-file for Phase 1)
        └── wit/
            ├── world.wit
            └── deps/
                ├── browser-crypto/
                ├── browser-time/
                ├── browser-fetch/
                ├── browser-filesystem/
                ├── browser-process/
                ├── browser-stdio/
                ├── tegmentum-common/
                ├── wasi-random/
                ├── wasi-clocks/
                ├── wasi-cli/
                ├── wasi-filesystem/
                ├── wasi-http/
                └── wasi-io/
```

WIT deps are **vendored** — `browser-wit` is treated as read-only
input. To refresh, copy the updated files from a sibling `browser-wit`
checkout into `crates/browser-wasi/wit/deps/browser-*/`. A future
`just sync-wit` recipe (per ADR-0005 §WIT vendoring) will automate
this via `git subtree`.

## Build

```
git clone https://github.com/tegmentum/browser-wasi
cd browser-wasi
just build
```

Requires:

- `rustup` with the `wasm32-unknown-unknown` target (
  `rust-toolchain.toml` pins it automatically).
- [`wasm-tools`](https://github.com/bytecodealliance/wasm-tools)
  ≥ 1.252 on `PATH` — used to promote the core cdylib into a Component
  Model artefact.
- [`just`](https://github.com/casey/just) is optional; each recipe is
  a thin shell wrapper you can also run by hand.

Output: `target/wasm32-unknown-unknown/release/browser_wasi.component.wasm`.

`just validate` runs `wasm-tools validate` on the artefact and prints
the first 80 lines of the WIT it advertises so export drift is
visible in the recipe log. `just dist` copies the artefact into
`dist/browser-wasi.component.wasm` for downstream consumers.

## Composition

Same `wac plug` build-time pattern the wasmos adapter-wasm-cm uses.

**Route A (Preview 2 only):**

```
wac plug browser-wasi.component.wasm --plug user-guest.wasm -o composed.wasm
```

Remaining imports on `composed.wasm`: only `browser:*`. A JS loader
(`wasmbrowsers`, `wasmworkers`) satisfies them via
`wit-js-bindgen`-emitted glue against browser globals.

**Route B (Preview 3):**

Stack the preview-3 wrappers from
[`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) on top:

```
wac plug wasi-p3-cli-cm.wasm --plug user-guest.wasm | \
  wac plug wasi-p3-clocks-cm.wasm | \
  wac plug wasi-p3-random-cm.wasm | \
  wac plug browser-wasi.component.wasm -o composed.wasm
```

Each `-cm` crate translates its p3 surface to p2 imports; the bridge
satisfies the p2 imports. Full three-level composition is currently
gated on jco's component→core extractor landing (see ADR-0005
§Consequences).

## Dependencies (development)

Sibling repos this depends on for source, not build:

- [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
  — the WIT contracts vendored under `crates/browser-wasi/wit/deps/browser-*/`.
- [`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) — the
  WASI 0.2 WIT files vendored under `crates/browser-wasi/wit/deps/wasi-*/`.

Refreshing either requires re-copying the WIT files in the affected
`deps/` subdir; see §Layout above.

## License

Apache-2.0. See [`LICENSE`](LICENSE).
