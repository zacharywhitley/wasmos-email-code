# Real host primitives for filesystem + sockets

Status: design proposal, 2026-07-25. Scope: what the `wasip2:host/primitives`
leaf boundary needs to grow so `wasi-p3-filesystem` and `wasi-p3-sockets`
stop returning `error-code::unsupported`, without breaking §5.4 of
`wasmos/docs/wasip3-plan.md` (host-primitives stays sync-only).

Sibling reading:

- `wit/host-primitives.wit` — the current leaf surface.
- `crates/wasi-p3-filesystem/src/lib.rs` — the p3 fs shim; tells you which
  wasi:filesystem@0.3 methods lack a host primitive today.
- `crates/wasi-p3-sockets/src/lib.rs` — same story for sockets, except the
  starting set is empty.
- `wasmos/docs/wasip3-plan.md` §5.4 — the "sync-only leaf boundary" signoff.
- `wasmos/docs/wit-alignment.md` §2.2 — the wasip2:host@0.1.0 audit and the
  u32-vs-resource handle deferral.

## 1. Audit

### 1.1 What `wasip2:host/primitives` exposes today

Filesystem (7 leaves):

| Leaf | Semantics |
| --- | --- |
| `fs-preopen-count` / `fs-preopen-name` | Enumerate preopen ids `[0, count)`. |
| `fs-open(dir, path, open-flags)` | Open at preopen `dir`; flags bit 0 read / 1 write / 2 create / 3 truncate. |
| `fs-read(fd, max-len)` | Read at the descriptor's current offset. |
| `fs-write(fd, bytes)` | Write at the descriptor's current offset. |
| `fs-close(fd)` | Release descriptor. |
| `fs-stat(fd)` | Kind + size + mtime only. |

Sockets: none. There is no TCP, UDP, or DNS leaf today.

Non-fs/socket leaves (env, args, stdio, clocks, random, proc-exit) are
already backed by real implementations in `adapters/endive` (Java) and
`adapters/browser` (JS); they are out of scope here.

### 1.2 What `wasi-p3-filesystem` calls that isn't backed

`wasi-p3-filesystem-cm` wires the p3 `descriptor` resource. Bounces that
work today (backed by a primitive): `open-at`, `read-via-stream` at
offset 0, `write-via-stream` at offset 0, `append-via-stream`, `stat`,
`get-type`, drop. Everything else in the p3 surface is either a
hardcoded default or `error-code::unsupported`:

| p3 method | Today | Missing primitive |
| --- | --- | --- |
| `read-via-stream(offset)` | rejects `offset != 0` | positional read |
| `write-via-stream(offset)` | rejects `offset != 0` | positional write |
| `sync` / `sync-data` | no-op ok | `fs-sync[-data]` |
| `set-size` | unsupported | truncate |
| `set-times` / `set-times-at` | unsupported | utimensat-shaped leaf |
| `create-directory-at` | unsupported | mkdir |
| `unlink-file-at` | unsupported | unlink |
| `remove-directory-at` | unsupported | rmdir |
| `rename-at` | unsupported | rename |
| `link-at` | unsupported | link (hardlink) |
| `symlink-at` | unsupported | symlink |
| `readlink-at` | unsupported | readlink |
| `stat-at` | unsupported | path-based stat |
| `read-directory` | empty stream | opendir/readdir/closedir |
| `advise` | no-op ok | `posix_fadvise`; ok as no-op |
| `get-flags` | hardcoded READ\|WRITE | remember open flags per fd |
| `is-same-object` | always false | needs dev+inode from a richer stat |
| `metadata-hash[-at]` | zero | needs dev+inode from a richer stat |
| `open-at` where base is a non-preopen descriptor | works because the shim reuses `self.fd` as `dir` | see §3.1 — the `dir`/fd id-space overlap is load-bearing and undocumented |

### 1.3 What `wasi-p3-sockets` calls that isn't backed

Everything OS-touching. The scaffold in `crates/wasi-p3-sockets/src/lib.rs`
lists the sentinel primitives it wants (`host_socket_create`, `bind`,
`connect`, `listen`, `accept`, `send`, `recv`, `poll`, `resolve`, ...).
None exist today. `resolve-addresses` was rejecting literal IPs even
though the wasi:sockets spec mandates the guest handle that path
without calling a resolver — see §5 for the fix that landed.

## 2. Design principles for the extension

1. **Sync only.** §5.4 signoff. Every new leaf returns immediately;
   async coordination lives above the primitives layer in
   `wasi-p3-async` and `wasmos:runtime`.
2. **Scalar C ABI.** New leaves follow the existing `(len, read)` +
   packed-payload pattern in `tools/host-primitives-codegen` so the
   generator stays mechanical and Endive/browser adapters bind by
   name against `wasip2_host.*`.
3. **Non-blocking for I/O that can stall a socket.** For sockets the
   sync boundary is honoured by making leaves non-blocking:
   `net-tcp-recv` returns `wouldblock` rather than waiting. Guest-side
   `wasi-p3-async` multiplexes; adapters expose readiness via a
   `net-poll` leaf. For fs, blocking is fine (matches p2 semantics and
   the Endive/browser reference impls).
4. **No policy in the leaves.** Which preopens exist, which addresses
   can be bound, which hosts can be resolved — all live at
   `wasmos:runtime` capability granting. The leaves execute; policy
   gates them at capability wire time.
5. **Additive.** New leaves + a new `wouldblock` arm on `host-error`.
   No renames, no reorderings — the u32-slot dispatch tables in
   Endive's `WasiP2EndiveShim` and the browser's `primitives.mjs`
   append cleanly.

## 3. Proposed additions to `host-primitives.wit`

### 3.1 Filesystem

Two clarifications before the additions:

- **Preopen ids ARE descriptor ids** in the current wire. `fs-open`'s
  `dir` argument accepts any preopen id in `[0, fs-preopen-count())`,
  and `wasi-p3-filesystem-cm` reuses `self.fd` (returned by an earlier
  `fs-open`) as the `dir` argument for nested `open_at`. This
  conflation is load-bearing and belongs in a comment in
  `host-primitives.wit` — it's currently only implied by the Endive
  shim's `openFds`/`preopens` sharing an id space through
  `nextFd.getAndIncrement()`.
- **Open flags** — reserve bits explicitly so `nofollow`, `directory`,
  and `exclusive` from p3 have somewhere to land. Proposed
  post-extension layout: bit 0 read, 1 write, 2 create, 3 truncate,
  4 nofollow, 5 directory, 6 exclusive, 7 append.

Proposed new leaves (all return `result<..., host-error>`):

```wit
// Positional I/O — mirrors pread/pwrite. Semantics identical to
// fs-read / fs-write but at an explicit offset instead of the
// descriptor's current position.
fs-pread:  func(fd: u32, offset: u64, max-len: u32) -> result<list<u8>, host-error>;
fs-pwrite: func(fd: u32, offset: u64, bytes: list<u8>) -> result<u32, host-error>;

// Persistence — fsync / fdatasync. no-op ok for engines without
// durable storage (browser OPFS, in-memory fs). Callers already
// treat sync failure as advisory.
fs-sync:      func(fd: u32) -> result<_, host-error>;
fs-sync-data: func(fd: u32) -> result<_, host-error>;

// Truncate to length. Extends with zero bytes if size > current.
fs-truncate: func(fd: u32, size: u64) -> result<_, host-error>;

// Update {atime, mtime} in a single call. Each is optional to leave
// unchanged. Wire encoding: a two-slot flags byte + two u64 ns
// values, one for each timestamp.
fs-set-times:    func(fd: u32, mtime-set: bool, mtime-ns: u64, atime-set: bool, atime-ns: u64) -> result<_, host-error>;
fs-set-times-at: func(dir: u32, path: string, mtime-set: bool, mtime-ns: u64, atime-set: bool, atime-ns: u64, follow-symlinks: bool) -> result<_, host-error>;

// Path-based operations. All resolve `path` under `dir`, the same
// way `fs-open` does today.
fs-mkdir-at:    func(dir: u32, path: string) -> result<_, host-error>;
fs-unlink-at:   func(dir: u32, path: string) -> result<_, host-error>;
fs-rmdir-at:    func(dir: u32, path: string) -> result<_, host-error>;
fs-rename-at:   func(from-dir: u32, from-path: string, to-dir: u32, to-path: string) -> result<_, host-error>;
fs-symlink-at:  func(dir: u32, target-path: string, link-path: string) -> result<_, host-error>;
fs-link-at:     func(from-dir: u32, from-path: string, to-dir: u32, to-path: string, follow-symlinks: bool) -> result<_, host-error>;
fs-readlink-at: func(dir: u32, path: string) -> result<string, host-error>;

// Path-based stat. Returns the same 24-byte packed payload as
// fs-stat but resolved at (dir, path); follow-symlinks selects
// lstat vs stat semantics.
fs-stat-at: func(dir: u32, path: string, follow-symlinks: bool) -> result<fs-stat-result, host-error>;

// Extended stat. Adds link-count and inode/device identifiers for
// wasi:filesystem's metadata-hash + is-same-object. Kept as a
// distinct leaf so callers that only want kind/size/mtime stay
// on the cheap 24-byte fs-stat wire.
record fs-stat-ex-result {
    kind: fs-kind,
    size-bytes: u64,
    mtime-ns: u64,
    atime-ns: u64,
    ctime-ns: u64,
    link-count: u64,
    device-id: u64,
    inode: u64,
}
fs-stat-ex:    func(fd: u32) -> result<fs-stat-ex-result, host-error>;
fs-stat-ex-at: func(dir: u32, path: string, follow-symlinks: bool) -> result<fs-stat-ex-result, host-error>;

// Directory iteration. Two-step to keep the wire scalar:
//   1. fs-readdir-open turns a directory fd into an iterator id;
//   2. fs-readdir-next drains one entry at a time (empty name = end);
//   3. fs-readdir-close releases the iterator.
// The iterator id lives in the same u32 slot family as fs/net
// handles.
record fs-dirent {
    name: string,
    kind: fs-kind,
}
fs-readdir-open:  func(fd: u32) -> result<u32, host-error>;
fs-readdir-next:  func(iter: u32) -> result<option<fs-dirent>, host-error>;
fs-readdir-close: func(iter: u32) -> result<_, host-error>;
```

Delta at the guest side: `wasi-p2-filesystem` grows matching safe
wrappers, `wasi-p3-filesystem` grows extern-C shims that bounce into
them, and `wasi-p3-filesystem-cm` replaces each `Unsupported` branch
with a real host call. No changes to the wasi:filesystem WIT — the
whole grow-out is downstream of the primitive additions.

### 3.2 Sockets

New concept: `wouldblock` on `host-error`. Add one arm:

```wit
variant host-error {
    // ... existing arms ...
    /// The non-blocking operation is not ready yet. Callers should
    /// poll (`net-poll`) and retry. Never surfaces from ops that are
    /// specified as blocking (fs-*, stdio-*, dns-*).
    would-block,
}
```

TCP:

```wit
// Family: 0 = ipv4, 1 = ipv6. Matches the enum ordering.
net-tcp-create:   func(family: u32) -> result<u32, host-error>;
net-tcp-bind:     func(sock: u32, family: u32, port: u32, addr: list<u8>) -> result<_, host-error>;
net-tcp-listen:   func(sock: u32, backlog: u32) -> result<_, host-error>;

// Non-blocking. `net-tcp-connect` returns Ok on immediate success
// or `would-block`; caller then polls readable/writable via net-poll
// and calls `net-tcp-connect-finish` to reap the outcome.
net-tcp-connect:        func(sock: u32, family: u32, port: u32, addr: list<u8>) -> result<_, host-error>;
net-tcp-connect-finish: func(sock: u32) -> result<_, host-error>;

// Non-blocking accept. `option::none` when there is nothing pending.
net-tcp-accept: func(sock: u32) -> result<option<u32>, host-error>;

// Non-blocking send / recv. `net-tcp-recv` empty list = EOF (peer
// closed cleanly); would-block distinguishes "no data yet".
net-tcp-send: func(sock: u32, bytes: list<u8>) -> result<u32, host-error>;
net-tcp-recv: func(sock: u32, max-len: u32) -> result<list<u8>, host-error>;

net-tcp-shutdown: func(sock: u32, how: u32) -> result<_, host-error>; // 0=rd 1=wr 2=both
net-tcp-close:    func(sock: u32) -> result<_, host-error>;

// Address introspection. Uses the same packed encoding as bind.
record net-endpoint {
    family: u32,
    port: u32,
    addr: list<u8>,
    scope-id: u32,
    flow-info: u32,
}
net-tcp-local-addr:  func(sock: u32) -> result<net-endpoint, host-error>;
net-tcp-remote-addr: func(sock: u32) -> result<net-endpoint, host-error>;

// Unified sockopt knob. `opt` is a small enum:
//   0 keepalive-enabled  (bool as u64: 0/1)
//   1 keepalive-idle-ns
//   2 keepalive-interval-ns
//   3 keepalive-count
//   4 hop-limit
//   5 recv-buffer-size
//   6 send-buffer-size
//   7 listen-backlog-size
net-tcp-getsockopt: func(sock: u32, opt: u32) -> result<u64, host-error>;
net-tcp-setsockopt: func(sock: u32, opt: u32, value: u64) -> result<_, host-error>;
```

UDP:

```wit
net-udp-create:     func(family: u32) -> result<u32, host-error>;
net-udp-bind:       func(sock: u32, family: u32, port: u32, addr: list<u8>) -> result<_, host-error>;
net-udp-connect:    func(sock: u32, family: u32, port: u32, addr: list<u8>) -> result<_, host-error>;
net-udp-disconnect: func(sock: u32) -> result<_, host-error>;
net-udp-close:      func(sock: u32) -> result<_, host-error>;

net-udp-send: func(sock: u32, bytes: list<u8>, remote: option<net-endpoint>) -> result<u32, host-error>;
net-udp-recv: func(sock: u32, max-len: u32) -> result<option<tuple<list<u8>, net-endpoint>>, host-error>;

net-udp-local-addr:  func(sock: u32) -> result<net-endpoint, host-error>;
net-udp-remote-addr: func(sock: u32) -> result<net-endpoint, host-error>;

// Sockopt enum shared with TCP where meaningful; udp-specific extras
// start at u32 opt-id 128 (`unicast-hop-limit`, ...).
net-udp-getsockopt: func(sock: u32, opt: u32) -> result<u64, host-error>;
net-udp-setsockopt: func(sock: u32, opt: u32, value: u64) -> result<_, host-error>;
```

Poll — the bridge between non-blocking leaves and a sync boundary:

```wit
// Bitmask: bit 0 readable, bit 1 writable, bit 2 error/closed.
flags net-readiness { readable, writable, error }

// Snapshot the current readiness of a socket. Never blocks. Guest
// executor loops (in wasi-p3-async) call this per socket per tick.
net-poll: func(sock: u32) -> result<net-readiness, host-error>;
```

DNS — kept blocking-and-single-call:

```wit
// Resolves synchronously. The host may internally fan out to a real
// async resolver; the leaf presents a blocking face. Returns at
// least one address on success (matches wasi:sockets spec). Literal
// IPs are handled in-guest and never reach the primitive.
net-dns-resolve: func(name: string) -> result<list<net-endpoint>, host-error>;
```

Blocking DNS is a deliberate trade-off. A non-blocking variant
(`net-dns-start` + `net-dns-poll`) would cost two leaves plus a job
handle for the small minority of guests that want to overlap DNS
with other I/O. Punt to a follow-up; the sync form matches how
Endive's `InetAddress.getAllByName` and the browser's DNS-over-HTTPS
fetch both look from the guest.

### 3.3 Punts to higher layers

- **Policy** — preopen selection, sandbox roots, connect/bind
  allow-lists, DNS host allow-lists, sockopt caps. Belongs in
  `wasmos:runtime` capability grants. The primitive layer executes;
  policy sits above.
- **TLS** — bare TCP only at the primitive layer. TLS is a
  `wasmos:runtime:tls` capability plus in-wasm rustls (or a
  host-side capability if the runtime chooses).
- **Datagram multicast** — `IP_ADD_MEMBERSHIP` etc. Follow-up.
- **File locking** — flock / lockf. Follow-up; wasi:filesystem@0.3
  doesn't require it.
- **AF_UNIX / AF_VSOCK** — punt; wasi:sockets is IPv4/IPv6 only.
- **Non-blocking DNS** — see above.

## 4. Rollout order

1. Extend `wit/host-primitives.wit` and rerun `tools/host-primitives-codegen`
   (regenerates `generated_host_primitives.rs`, the Java `HostPrimitivesInterface`,
   and the browser router table).
2. Land Endive + browser implementations for fs additions first — they
   are straight bounces into `java.nio` and the same OPFS/`FileSystem`
   backing already used by `fs-open`.
3. Grow `wasi-p2-filesystem` safe wrappers + `wasi-p3-filesystem` extern
   shims + `wasi-p3-filesystem-cm` real bodies. Each op is
   independently gated by the primitive it depends on.
4. Sockets — Endive first (java.nio channels give non-blocking TCP/UDP
   directly). Browser adapter parks sockets as `unsupported` (no
   in-browser TCP; higher-layer options are WebSocket / WebTransport
   through a separate capability).
5. Only then start `wasi-p3-sockets` shim work.

Each step is one PR. No step needs the next.

## 5. What landed alongside this doc

- `wasi-p3-sockets-cm::resolve_addresses` now honours the wasi:sockets
  spec's "literal IP address is parsed and returned as-is" clause —
  before this change it returned `PermanentResolverFailure` for
  `127.0.0.1` and `::1` too. `crates/wasi-p3-sockets-cm/src/lib.rs`
  gained an in-guest `parse_ip_literal` helper. No host primitive
  needed; standard `core::net::{Ipv4Addr, Ipv6Addr}` parsing.

No other code shipped: adapters already implement every primitive
that exists today. Progress requires WIT extension, and that lands
per §4.

## 6. Codegen extensions landed since

Filesystem step-2/3 rollout drove three general-purpose codegen
extensions that unblock most of §3.2 sockets primitives too:

- **`Type::Bool` params** — lower to `u32` (0/1) on the C ABI,
  `boolean` on Java.  Used by `fs-link-at.follow-symlinks`,
  `fs-set-times-at.follow-symlinks`, `fs-stat-at.follow-symlinks`.
- **`result<string, host-error>` returns** — split into
  `_len(i32) + _read(u32)` with the negative-i32 host-error sentinel
  on the length side.  Used by `fs-readlink-at`.

For sockets specifically, two additional shapes are now supported:

- **`would-block` arm on `host-error`** — code `-6`; only surfaces
  from non-blocking primitives.  `HostErrorCode.WOULD_BLOCK` on Java,
  `HostError::WouldBlock` on Rust.
- **`result<option<u32>, host-error>` returns** — encoded as a single
  `i64`: negative → host-error code, non-negative uses bit 32 as the
  present flag (`1 = Some`, `0 = None`) with the u32 value in bits
  0..32.  Enables `net-tcp-accept`.

A third shape landed alongside the initial sockets rollout:

- **`result<u64, host-error>` returns** — writes 8 bytes little-endian
  to an `out_ptr`, returns i32 status. Needed for TCP/UDP sockopt
  getters where the raw value already occupies the full u64 range
  and there's no room to smuggle an error tag alongside it.

And, added with the net-endpoint slot:

- **`result<net-endpoint, host-error>` returns** — bespoke compile
  (like `fs-stat`) writing a fixed 36-byte payload: `u32 family |
  u32 port | u32 addr_len | 16-byte addr | u32 scope_id | u32
  flow_info`. The 16-byte slot is sized for IPv6; IPv4 uses the
  first 4 bytes and reports `addr_len = 4`. Enables `net-tcp-local-
  addr`, `net-tcp-remote-addr`, `net-udp-local-addr`, `net-udp-
  remote-addr`.

And the last three shapes closed the §3.2 host surface:

- **Record-in-param** — `net-endpoint` as a `func(..., remote: net-endpoint, ...)`
  parameter, lowered by the `net-udp-send-to` bespoke slot into
  a plain flattening: `remote_family, remote_port, remote_addr_ptr,
  remote_addr_len, remote_scope_id, remote_flow_info`.  Any future
  primitive that would take a record-typed param can adopt the
  same flattening approach.
- **Compound `(bytes, endpoint)` return** — `net-udp-recv-from`
  writes to two out-pointers (buf + endpoint) instead of trying
  to smuggle a `tuple<list<u8>, net-endpoint>` through a single
  scalar return.  Cleanly avoids ever needing tuple-return
  support at the primitive layer.
- **`list<net-endpoint>` return** — `net-dns-resolve` splits into
  `_len(name) -> i32 count` and `_get(name, index, out_ptr) -> i32`,
  callers iterate 0..count.  Same two-fn pattern as the existing
  string-return case.

Every §3.2 primitive is now wired end-to-end (WIT → codegen →
`wasi-p2-sockets` Rust wrappers → Endive Java via java.nio → the
componentized `wasi-p3-sockets-cm` adapter).

The `wasi-p3-sockets-cm` guest wire (landed 2026-07-30) uses the
wit-bindgen canonical ABI directly rather than the scalar-only
`wasip2_host.*` module the `wasi-p2-sockets` crate targets; both
call the same WIT interface but two different lowerings coexist
(scalar-only for core-Wasm hosts like Endive; wit-bindgen canonical
for Component Model hosts like wasmtime).  Async surfaces
(tcp.connect, tcp.send stream drainer, tcp.receive stream producer,
tcp.listen accept-stream, udp.send/receive) yield via
`wasmos:runtime/timers.wait-for-nanos` on `would-block`; a real
wasm-native poll surface can replace the sleep-and-retry pattern
later.
