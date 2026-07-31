# Native wasip2:host/primitives on wasmtime

Status: implemented. Landed across `src/wasip2_host.rs`,
`tests/wasip2_host_{fs,net}.rs`, and `tests/wasip3_native_link.rs`.

## What this is

A native Rust host impl of the `wasip2:host/primitives` interface —
the sync-shaped ~59-leaf boundary the `wasi-p2-*` portable crates
(in the sibling `wasi-rs` repo) call into. Backs `wasi-p3-*-cm`
componentized adapters when they run on wasmtime, so the guest
components never see the Endive JVM adapter path on this backend.

Vendored WIT lives at `wit/deps/wasip2-host/primitives.wit`. The
world `wasip2-host-native` in `wit/world.wit` scopes the bindgen!
call.

## Coverage summary

Every leaf is real:

- **clocks / random / stdio / env / args / DNS / timers**: std +
  `getrandom` + `tokio::time::sleep`.
- **fs (all 20 leaves)**: `std::fs` under caller-configured
  preopens on `HostState::with_preopens(...)`. Paths are
  syntactically sandboxed under the preopen root (`..`, absolute
  paths, and Windows path prefixes are rejected). Unix `linkat`'s
  `AT_SYMLINK_FOLLOW` distinction is honored via a small
  `libc::linkat` wrapper; Windows falls back to `std::fs::hard_link`
  with the flag silently ignored. Windows `fs-symlink-at` picks
  `symlink_dir` vs `symlink_file` by stat-ing the target.
- **tcp / udp**: `socket2::Socket` configured non-blocking. TCP
  splits create / bind / listen / connect / accept / send / recv /
  shutdown / close cleanly; UDP splits create / bind / connect /
  disconnect (kernel-level `connect(AF_UNSPEC)`) /
  send-{to,connected} / recv-{from,connected} / close.
- **net-poll**: single-fd readiness snapshot via `libc::poll` on
  Unix (`POLLIN|POLLOUT|POLLERR|POLLHUP` with `timeout=0`). Non-Unix
  falls back to the naive readable|writable constant.

## Design principles worth remembering

1. **Sync at the primitives layer.** No tokio integration inside
   `wasip2:host/primitives` — the WIT is sync-shaped, and the
   guest's would-block-then-yield-via-`wasmos:runtime/timers` loop
   is the coordination point. This kept the whole file free of
   `Handle::block_on` re-entrancy concerns.

2. **Shared fd namespace.** Files and sockets both live in
   `Wasip2FsCtx::fds` (`BTreeMap<u32, FdEntry>` with `FD_TABLE_BASE
   = 1024` to stay disjoint from preopen ids). Matches the WIT
   contract ("`fs-close` also closes sockets") and keeps dispatch
   flat.

3. **Role tags, not separate types.** `TcpRole::{Fresh, Bound,
   Listening, Connected}` on `TcpSocketEntry` gates role-
   inappropriate ops at the boundary with a clean
   `HostError::InvalidArgument` rather than a confusing OS-level
   `ENOTCONN` bubbling up. Applied to send / recv / shutdown /
   local-addr / remote-addr; sockopts stay role-free (pre-bind
   setsockopt is a normal POSIX pattern).

4. **Honest per-platform caveats.** Where a portable stdlib API
   doesn't exist (Unix-only `linkat` with `AT_SYMLINK_FOLLOW`,
   Windows-specific `symlink_dir`/`symlink_file` split), the impl
   splits cleanly via `#[cfg(...)]` and documents the fallback.
   No fake success — an unsupported combination surfaces as a real
   error the guest can react to.

## Non-goals

- A general async / multi-fd wait primitive at this layer. See the
  `net-wait` design in `wasi-rs/docs/wasm-native-poll-design.md` —
  that primitive is complementary (`net-poll` = snapshot,
  `net-wait` = subscribe) and additive, not a replacement.
- Fine-grained per-preopen policy (allow-writes-only, deny-symlinks,
  etc.). The `Wasip2FsCtx::preopens` list is a flat allow-list;
  richer policy is an embedder-side concern.
- Windows `WSAPoll` — not currently wired. The naive fallback is
  correct but busy-loops; a proper Windows impl is small but not
  verifiable from this repo's typical CI.

## Test surface

- `tests/wasip2_host_fs.rs` — 16 direct-Host-trait tests covering
  file ops, symlink / hardlink follow semantics, set-times round-trip,
  path sandboxing.
- `tests/wasip2_host_net.rs` — 13 direct-Host-trait tests covering
  TCP round-trip, UDP connected + unconnected, sockopts, role
  enforcement, `net-poll` readable-when-data-pending state
  transitions, kernel-level UDP disconnect verification.
- `tests/wasip3_native_link.rs` — 4 instantiation tests for the
  wasi-p3-{random,clocks,filesystem,sockets}-cm componentized
  adapters, plus end-to-end calls on random (`get-random-u64`),
  clocks (`monotonic-clock.now`), and filesystem
  (`preopens.get-directories`).

## Linker registration

Opt-in caps under `caps::wasip2_host` + `caps::wasmos_runtime_timers`.
Also folded into the full-trust `add_all_to_linker` bundle so callers
taking the convenience path get both surfaces automatically.
