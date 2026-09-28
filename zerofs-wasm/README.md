# zerofs-wasm

Run [**ZeroFS**](https://github.com/Barre/ZeroFS) — a log-structured filesystem
that makes S3 your primary storage — as a **WebAssembly component**
(`wasm32-wasip2`) under **wasmtime 47.0.2**, exporting the standard **`wasi:filesystem`**
interface. Any wasip2 program that does ordinary file I/O — including a real Rust
**`std::fs`** program — can be composed onto it, and its bytes land in **real S3**,
durably, across process restarts.

```
┌───────────────────────────┐
│  any wasip2 consumer       │   e.g. a Rust std::fs program (see stdfs-consumer/)
│  imports wasi:filesystem   │
└─────────────┬─────────────┘
              │  wasi:filesystem / wasi:io   (component composition, `wac`)
┌─────────────▼─────────────┐
│  ZeroFS component (guest/) │   ZeroFS fs-core → Db → slatedb → segments → crypto
│  exports wasi:filesystem   │   (compiled to wasm32-wasip2)
│  imports  object-store     │
└─────────────┬─────────────┘
              │  object-store WIT import  (async)
┌─────────────▼─────────────┐
│  embedded wasmtime host    │   async host fn over the native `object_store` crate
│  (host/)                   │   → in-memory   OR   → AmazonS3 / any S3-compatible
└─────────────┬─────────────┘
              ▼
          real S3 / MinIO
```

## What works

| Capability | State |
|---|---|
| ZeroFS fs-core compiled to `wasm32-wasip2` | ✅ (incl. a wasm-patched slatedb) |
| Runs as a component under wasmtime 47.0.2 | ✅ |
| Exports **`wasi:filesystem`** (+ `wasi:io` streams) | ✅ open/read/write/stat/readdir/sync/… |
| A real Rust **`std::fs`** program backed by ZeroFS | ✅ via `wac` (see `stdfs-consumer/`) |
| Backed by **real S3** (async object-store import) | ✅ verified against MinIO |
| **Durable** across process restarts | ✅ POSIX `fsync` semantics |
| All-WASM composition with `s3-wasm` | composes, but runtime-blocked (see below) |

## Repo layout

- **`zerofs-host/`** — shared native-host library. One `bindgen!` for the
  `zerofs-component` world, one async `ObjectStoreHost` impl (the object-store
  WIT import backed by the `object_store` crate), one `HostState<O>` + wasi
  linker builder. `ObjectStoreConfig::from_env()` picks in-memory vs S3.
  Feature `native-zerofs` adds the `ZfsHandle` worker-thread shim (`zfs_worker`)
  for consumers that host NATIVE ZeroFS.
- **`zerofs-cli/`** — the `zerofs` binary with `demo` / `bench` / `stdfs`
  subcommands. Replaces the pre-refactor `host` / `bench` / `stdfs_runner`
  binaries; each subcommand is a ~150-line driver over `zerofs-host`.
- **`guest/`** — the ZeroFS component. Built with `cargo component`. Wraps the
  ZeroFS fs-core library and exports `wasi:filesystem` + `wasi:io` + a thin
  `wasi:cli`/`clocks`/`random` virtualization (so a `std::fs` consumer gets a
  consistent resource graph). Imports the generic `object-store` interface.
- **`stdfs-consumer/`** — a tiny Rust `std::fs` command component + `build.sh`
  that composes it onto the ZeroFS component with `wac` and runs it via
  `zerofs stdfs`.
- **`s3-adapter/`** — a component mapping the generic `object-store` interface
  onto [`s3-wasm`](https://github.com/…)'s `s3-base`, for a fully-composed
  all-WASM S3 path. Composes cleanly; see its README for why it doesn't run yet.

### Dependencies on the ZeroFS/slatedb forks

The `guest` and `zerofs-host` crates path-depend on two forks (their `wasm`
branches), expected as siblings of this repo:

- `../ZeroFS` — fork of `Barre/ZeroFS` with wasm-target support.
- `../slatedb` — fork of `Barre/slatedb` patched for wasm (tokio features gated,
  `foyer`→`moka`, disk cache compiled out). Wired via `[patch]` in the workspace
  `Cargo.toml`.

All path deps are relative and assume side-by-side checkouts under a common
parent directory (`~/git/` on the primary dev box, but any parent works).

## Prerequisites

- Rust with the `wasm32-wasip2` target (`rustup target add wasm32-wasip2`)
- [`cargo-component`](https://github.com/bytecodealliance/cargo-component) 0.21
- `wasmtime` 47.0.2 and `wasm-tools`
- [`wac`](https://github.com/bytecodealliance/wac) (for the `std::fs` / s3-adapter compositions)
- Docker + `aws` CLI (only for the real-S3 test against MinIO)

## Build & run

Build the component (cargo-component compiles to a wasip1 core module and adapts
it into a wasip2 component):

```sh
cargo component build -p guest --target wasm32-wasip2
# -> target/wasm32-wasip1/debug/guest.wasm
```

### In-memory demo

```sh
cargo run --bin zerofs -- demo
```
Mounts ZeroFS over an in-memory object store and exercises the path API, the
exported `wasi:filesystem`, and durability via `fsync`. Other subcommands:
`zerofs bench` (object-store serialization benchmark) and
`zerofs stdfs <composed.wasm> [--verify-with <plain-guest.wasm>]`.

### Real S3 (MinIO)

Under colima (macOS): `docker` lives in `/opt/homebrew/opt/docker/bin/` and the
socket is `unix:///Users/$USER/.colima/default/docker.sock`. Either add both to
your shell rc, or prefix the run:

```sh
export PATH=/opt/homebrew/opt/docker/bin:$PATH
export DOCKER_HOST=unix:///Users/$USER/.colima/default/docker.sock

docker run -d --name minio -p 9002:9000 \
  -e MINIO_ROOT_USER=minioadmin -e MINIO_ROOT_PASSWORD=minioadmin \
  minio/minio server /data
AWS_ACCESS_KEY_ID=minioadmin AWS_SECRET_ACCESS_KEY=minioadmin \
  aws --endpoint-url http://localhost:9002 s3api create-bucket --bucket zerofs

ZEROFS_S3_BUCKET=zerofs ZEROFS_S3_ENDPOINT=http://localhost:9002 \
ZEROFS_S3_REGION=us-east-1 AWS_ACCESS_KEY_ID=minioadmin \
AWS_SECRET_ACCESS_KEY=minioadmin \
  cargo run --bin zerofs -- demo
```
Run it repeatedly — the persisted run-counter climbs across fresh processes,
proving durability to S3. The bucket ends up holding slatedb's manifests/WAL/
compaction objects and ZeroFS's encrypted segments.

Swap `demo` for `bench` to see batch-surface metrics against real S3
(WAL frontier probe on DB open collapses `ROUND_SIZE=8` HEADs into 1 WIT hop;
the RMW-BATCH probe reports one batch WIT call carrying 2 sub-ops).

### Simulated S3 latency without a container

For quick batch-surface work without spinning up MinIO, set
`ZEROFS_SIM_LATENCY_MS=<N>` to wrap the chosen backend in
`object_store::throttle::ThrottledStore` (real `tokio::time::sleep` before
each op). Under this shim `join_all` sub-futures interleave exactly as they
do on S3, so `max-in-flight` reflects the true batch size.

### A `std::fs` program backed by ZeroFS

```sh
bash stdfs-consumer/build.sh
```
Builds a std `std::fs` consumer, composes it onto ZeroFS with `wac`, runs it, and
verifies the written file is readable back from an independent ZeroFS instance.

## Key design decisions & findings

- **Async object-store import via wasmtime fibers.** ZeroFS is built on tokio and
  drives slatedb with `block_on`. Rather than rewrite it for the component-model
  async / wit-bindgen executor (and there is no `wasm32-wasip3` Rust target yet),
  the host implements the object-store import as an **`async` host function**.
  Under `async_support`, wasmtime suspends the guest's fiber at the (sync-from-the-
  guest) import call while the host awaits real network I/O — no guest change, no
  busy-loop. This is what makes real, async S3 work.
- **Durability is explicit `fsync` (correct POSIX).** `write` buffers in slatedb's
  memtable; the `wasi:filesystem` descriptor's `sync`/`sync-data` map to ZeroFS's
  `client_fsync`, which seals the open segment (PUT) and commits the manifest.
  Auto-fsync-per-write (`sync_writes=true`) is available but ~5–15× the cost, so
  deferring durability to explicit `fsync` is the default.
- **Object-store ops are serialized** (one fiber, one in-flight op) even though
  slatedb wants concurrency — the fundamental cost of a synchronous-from-the-guest
  import over a single-threaded guest. `bench` quantifies it; a redundant-HEAD
  elision halves ranged-read round-trips. True concurrency would need component-
  model async on the *guest* side (the wasip3 guest toolchain) or a batch WIT op.

## License

ZeroFS is AGPL-3.0; this integration follows suit.
