---
milestone: M5-p2a-wasi-tcp-component
date: 2026-07-30
topic: session
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M5-p1-link-wit-round-trip
followup_milestones:
  - M5-p2b-wit-split
  - M5-p2b-ws-browser-component
summary: |
  `zenoh:runtime/link` over `WasiTcpLink` — the second concrete link
  component, exporting a byte-identical `link` resource backed by a
  real `wasi:sockets/tcp` transport instead of Phase 1's `MemoryLink`.
  Demonstrates interchangeability of two components under one WIT
  surface (~95% code reuse from the memory template) and surfaces the
  `create-pair` trap that motivates the Phase 2b WIT split.
---
# Milestone 5 Phase 2a — `zenoh:runtime/link` over `WasiTcpLink`

Status: landed. Follows `docs/milestone-5-plan.md` §6 Phase 2 and
mirrors `docs/milestone-5-p1-link-wit-round-trip.md` as the template.
All line numbers refer to the pinned submodule commit
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with patches
0001–0017 applied. No upstream patch is added by this phase; upstream
is not touched.

---

## 1. What Phase 2a proves

The Phase 1 memory-backed component (`zenoh-wasm-link-component`)
proved that the `zenoh:runtime@0.1.0/link` WIT surface round-trips
through the component model on a purely in-process transport. Phase
2a proves the same round-trip on a *real* transport — the wasip2
`wasi:sockets/tcp` surface reached through the guest's
`std::net::TcpStream`.

Concretely: a second component crate,
`crates/zenoh-wasm-link-wasi-tcp-component/`, exports the same
`zenoh:runtime/link` interface but backs each `link` resource with a
[`WasiTcpLink`][wasi-tcp] instead of a `MemoryLink`. Its `connect`
becomes the live factory (this is the inversion from Phase 1: memory
links have no discovery story so they stubbed `connect`; TCP links
have no in-process pair story so they stub `create-pair`). Its `read`
/ `write` / `close` delegate to the same async `Link` trait methods
Phase 1 uses, driven from the synchronous WIT export body via
`futures_executor::block_on`.

The exported WIT surface is byte-identical to Phase 1's, verified by
`wasm-tools component wit`. Both components ship the exact same
`zenoh:runtime@0.1.0/link` shape; they differ only in what backs the
resource. A downstream consumer — Phase 3's `zenoh-session` component
or a hand-rolled `wac` composition — can interchangeably plug either
component into its `import zenoh:runtime/link`. That interchangeability
is what Milestone 5 exists to deliver, and Phase 2a is the first
demonstration of it on two functioning implementations.

[wasi-tcp]: ../crates/zenoh-wasm-link-wasi-tcp/src/wasi_impl.rs

---

## 2. Template reuse from Phase 1

Almost all of Phase 1's memory-component code (`crates/zenoh-wasm-link-
component/src/lib.rs`, ~150 LOC) reused verbatim, modulo the
transport swap:

| Piece | Phase 1 (memory) | Phase 2a (wasi-tcp) |
|---|---|---|
| Crate layout (`Cargo.toml`, `src/lib.rs`, cargo-component metadata) | Template | Copy of template + updated deps |
| `struct Component` marker + `impl Guest` boilerplate | Same | Same |
| `map_err` (LinkError → WIT enum) | Same | Same |
| `impl GuestLink` methods (`mtu`, `local_address`, `remote_address`, `reliability`, `framing`, `write`, `read`, `close`) | Blocks on `MemoryLink` methods | Blocks on `WasiTcpLink` methods |
| `bindings::export!` wire-up | Same | Same |
| Cargo.toml `[workspace]` header (standalone workspace) | Same | Same |
| `[package.metadata.component.target]` pointing at `../../wit` | Same | Same |
| `world = "link-component"` | Same | Same |

The lines that changed materially:

- `use zenoh_wasm_link_memory::MemoryLink;` →
  `use zenoh_wasm_link_wasi_tcp::WasiTcpLink;`
- `MemoryLinkResource { inner: MemoryLink }` →
  `WasiTcpLinkResource { inner: WasiTcpLink }`
- `impl Guest::connect(_)` stub → live dial
  (`WasiTcpLink::connect(&address)` — no `block_on`; see §3)
- `impl Guest::create_pair()` live impl → panic-shaped stub
  (see §4)

That's it. The Phase 1 record §4's resource-lifetime landing — path
(b), the WIT resource owns the underlying `Link` by value — carries
through unchanged. `WasiTcpLink` is single-owner on the wasip2 side
because `wasi:sockets/tcp` resources are single-owner (see the wasi-
tcp crate's `TcpStream::try_clone` note), which matches path (b)
naturally.

**Code reuse estimate: ~95%.** The delta is transport-swap plumbing
plus the two Guest-level functions (`connect` becomes live, `create_
pair` becomes a stub). The rest is line-for-line identical.

---

## 3. Sync-in-async bridge inside the WIT export

Phase 1's crate-doc laid out the "resolves on first poll" property
of `MemoryLink`'s futures (they await in-process `async_channel`
state, never a host import) and drove them with
`futures_executor::block_on` from the synchronous WIT export body.
Phase 2a faces a superficially different but structurally identical
situation.

`WasiTcpLink`'s async fn bodies wrap *blocking* wasip2 syscalls
(`std::net::TcpStream::read` / `TcpStream::write`) inside an
`async fn` envelope. See the wasi-tcp crate's crate-level "Sync-vs-
async trade-off" note and `docs/milestone-4b-wasip2-tcp-interop.md`
§3.2: the futures produced by `Link::read` / `Link::write` resolve
on first poll — no `Pollable` observation, no waker registration.
The `async fn` shape exists so `WasiTcpLink` implements the same
trait as `MemoryLink` and slots into upstream Zenoh's async surfaces
elsewhere; the block-in-the-body reality is invisible to the caller.

For the component-model guest, that "resolves on first poll" property
means `block_on` is safe for the exact reason it was safe in Phase 1:
the executor never yields, no waker plumbing is required, and no
concurrent progress is expected within a single WIT method call. The
guest's blocking wasip2 syscall runs, returns, and the future
completes. Every WIT `link.read` / `link.write` / `link.close`
export is one syscall long from the host's point of view.

The one wrinkle Phase 2a surfaces that Phase 1 didn't: `WasiTcpLink::
connect(&addr)` is *not* an `async fn`; it's a plain sync fn
returning `Result<Self, LinkError>`. See the wasi-tcp crate's
per-method comment for the rationale (a constructor can't return
`Self` from an `async` body without a runtime). So the Phase 2a
`impl Guest::connect` skips `block_on` entirely — the wasip2 TCP
handshake is a pure synchronous call from the guest's perspective,
and the WIT export body wraps it as-is. Only the resource-method
`read` / `write` / `close` need the `block_on` bridge.

The sync-in-async pattern hasn't leaked into the WIT surface: the
export is synchronous at the WIT level (matching Phase 1's choice),
and every method returns a plain `result<...>` rather than a
`future<...>`. If a future phase wants genuine async-in-async, that's
a WIT-surface upgrade (WIT 0.2 `async` — see plan-doc §7 open
question 3), not a component-side change.

---

## 4. `create-pair` decision for a name-lookup-only transport

Phase 1's WIT keeps `create-pair: func() -> tuple<link, link>` in
the shared `interface link`, memory-specific though it is. The
Phase 1 record §7 open question 2 flagged the tension: should this
survive into Phase 2, and if so, how should transports like TCP that
have no in-process pair story surface their inability to implement it?

Phase 2a resolves that tension the least surprising way: the
wasi-tcp component **traps** with an explanatory panic message when
`create-pair` is called. The WIT signature `tuple<link, link>` has no
error-return channel (unlike `connect`, which returns
`result<link, link-error>`), so there is no way to signal "not
supported" through the WIT surface itself. Three options were on the
table:

1. **Trap with a diagnostic (chosen).** Honest about the missing
   capability; the wasm trap surfaces to the host as an `Err(_)`
   from `call_create_pair`, and the panic message names the actual
   missing piece. Downside: the trapped instance is unusable for
   subsequent calls, so a well-behaved caller has to check-once,
   remember-the-answer.
2. **Silently return two broken links** (e.g. dialed against a
   non-existent address). Would let the caller call read/write and
   get errors from those instead, but hides the "not supported"
   signal behind a downstream error message. Rejected: worse
   diagnostics.
3. **Implement it for real via a loopback listener.** Bind a
   `WasiTcpListener` on `127.0.0.1:0`, `WasiTcpLink::connect` to that
   address, `WasiTcpListener::accept` for the other endpoint. This
   would work (the wasi-tcp crate's own `make_pair` test helper does
   exactly this — see `crates/zenoh-wasm-link-wasi-tcp/src/wasi_
   impl.rs`'s test module) but commits the component to
   listen-inside-connect grammar that a future dedicated `listen` WIT
   function (plan-doc §7 open question 2) would need to unwind.
   Rejected: bakes a design decision the WIT surface hasn't made yet.

The Phase 1 record §7 open question 2 recommends splitting the WIT
into a shared `zenoh:runtime/link` (transport-neutral) and a
`zenoh:runtime/link-memory` (adds `create-pair`) once a second
implementation exists. Phase 2a is that second implementation, and
this record confirms the recommendation stands: Phase 3 should split
the interface. Until it does, "trap with a diagnostic" is the
correct shape for the wasi-tcp component's `create-pair`.

The reciprocal decision (`connect` for a memory-only transport)
already landed in Phase 1: the memory component returns
`link-error::other` because its `connect` signature *does* have an
error channel. Same principle, different mechanism dictated by the
WIT.

---

## 5. Host round-trip approach

The Phase 1 host driver
(`crates/zenoh-wasm-m5p1-host/src/main.rs`) uses `create-pair` to
mint two paired resources in-process; it needs no external peer.
Phase 2a can't do that (see §4) so a new host binary
(`crates/zenoh-wasm-m5p2a-wasi-tcp-host/`) provides a peer of its
own.

**Peer shape: in-process TCP echo server.** The host binary spawns a
background thread with a native `std::net::TcpListener` bound to
`127.0.0.1:0` (ephemeral loopback port). The thread accepts one
connection, reads whatever bytes arrive in a single syscall, echoes
them back, then drains until the client closes. That gives the guest
exactly what it needs to exercise `connect` → `write` → `read` →
`close` end-to-end with no external dependencies.

The parent brief suggested a real `zenohd` at `127.0.0.1:7447` as the
peer, either as a hard requirement (with SKIP if absent) or as an
ambitious M4b-shaped variant. Both approaches were considered and
rejected for the Phase 2a checkpoint:

- Requiring an external `zenohd` makes the test non-hermetic: CI has
  to spin it up, the developer has to remember to start it, and
  probing "is there a listener?" doesn't tell you whether the peer
  will actually complete a handshake.
- Reproducing M4b's full Zenoh session via the component is
  substantially more work — it needs the WIT-adapter mirror of
  M4b's `PortableLink` inside the guest and belongs to Phase 3, not
  Phase 2a.
- An in-process echo peer is deterministic, byte-round-trippable,
  and exercises the exact same `wasi:sockets/tcp` code path a real
  zenohd would. It also lets the "close semantics" branch be
  verified — the peer's response to a guest-side close is
  well-defined, unlike a real Zenoh peer's.

The host binary's runner code path:

1. Bind `TcpListener::bind("127.0.0.1:0")`, capture the assigned port.
2. Spawn the echo thread; the thread `accept()`s one connection,
   reads, writes back, drains.
3. Instantiate the wasi-tcp link component with a `WasiCtx` that
   grants `inherit_network() + allow_tcp(true) + allow_ip_
   name_lookup(true)` — same grant set the wasi-tcp crate's
   `.cargo/config.toml` runner uses (`-S inherit-network -S tcp`
   for wasmtime CLI).
4. Call `link.connect("127.0.0.1:<port>")` via the generated
   bindings.
5. Probe metadata (address strings, MTU, reliability, framing) —
   asserts symmetric to Phase 1's metadata probes.
6. `link.write(b"hello-wasi-tcp")`; loop `link.read(N)` until the
   full payload is echoed back.
7. `link.close()`; loop `link.read(16)` up to 5× with a 50 ms
   backoff until `link-error::closed` is observed.
8. Drop the resource.
9. Call `create-pair()` and confirm it traps with a message
   containing `"wasi-tcp"` and `"create-pair"`.
10. Print `wasi-tcp link roundtrip OK` and exit 0.

Actual output (verbatim):

```
[host] echo peer listening at 127.0.0.1:61537
[host] connect() -> link resource dialed
[host] address probe OK (local=127.0.0.1:61538, remote=127.0.0.1:61537)
[host] metadata OK (mtu=u16::MAX, reliable, streamed)
[host] wrote 14 bytes
[host] round-trip OK ("hello-wasi-tcp")
[host] close() OK
[host] close semantics OK — peer read returned link-error::closed
[host] create-pair() correctly refused (trap): error while executing at wasm backtrace:
    …snip trap stack…
wasi-tcp link roundtrip OK
```

---

## 6. Verification

Reproducible from the worktree root:

```sh
# 1. Build the wasi-tcp link component (wasip2 required for real
#    sockets — wasip1 std stubs TcpStream::connect to Unsupported).
cargo component build --release \
  --manifest-path crates/zenoh-wasm-link-wasi-tcp-component/Cargo.toml \
  --target wasm32-wasip2

# 2. Confirm the WIT surface matches Phase 1's.
wasm-tools component wit \
  crates/zenoh-wasm-link-wasi-tcp-component/target/wasm32-wasip2/release/\
zenoh_wasm_link_wasi_tcp_component.wasm

# 3. Build and run the Phase 2a round-trip host.
cargo run --release \
  --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
```

Verified:

- `cargo component build` produces the wasip2 component (`.wasm`).
- `wasm-tools component wit` shows the exact same `zenoh:runtime/
  link` package as Phase 1's memory component (imports differ —
  wasi:sockets included on wasip2 — but the exported package is
  byte-identical).
- The Phase 2a host prints `wasi-tcp link roundtrip OK` and exits 0.
- The Phase 1 host still prints `link roundtrip OK` and exits 0.

---

## 7. Retro — surprises

**Toolchain surprise: default `cargo component` target is
`wasm32-wasip1`, and `std::net::TcpStream::connect` on that target
returns `unsupported()`.** Confirmed via
`~/.rustup/…/library/std/src/sys/net/connection/wasip1.rs:62`. The
`wasip1` target uses a component adapter to promote the module to
WASI 0.2, but Rust's std layer above doesn't lower `TcpStream::
connect` to any wasip1 syscall (there was never a proper `sock_
connect` there — `sock_shutdown` exists for existing sockets, but
outbound connect was never a wasip1 primitive). Explicit
`--target wasm32-wasip2` is required for the connect to reach the
real `wasi:sockets/tcp` imports; the artifact's WIT then shows the
full sockets set (`wasi:sockets/tcp`, `-tcp-create-socket`,
`-instance-network`, `-ip-name-lookup`, `-network`, plus UDP
mirrors that Rust std pulls in even when unused). Phase 1 didn't
surface this because `MemoryLink` doesn't touch the network at all.

**Composition surprise: `create-pair`'s missing error channel.** The
Phase 1 WIT was cheerful about ordering `create-pair` next to
`connect` — both are interface-level functions returning a link
resource — but only `connect` has a `result<link, link-error>` shape;
`create-pair` returns `tuple<link, link>` unconditionally. That
asymmetry is fine when every implementation supports one or the
other, but it starts to bite as soon as a transport (like wasi-tcp)
implements one and not the other. The Phase 1 record §7 open
question 2 anticipated this; Phase 2a confirmed it. Trap-with-
diagnostic is the least bad shape for now; the durable fix is the
WIT split the Phase 1 record recommended.

**Guest→host echo shape:** the round-trip test's `read` loop is
guarded because TCP is streamed — the peer's echo response could
arrive across multiple reads even on loopback. On the actual runs
observed, a single 14-byte read returned the entire payload. But the
loop is there for correctness against segment-fragmentation, matching
the same defensive pattern in `WasiTcpLink`'s tests.

**Code reuse from Phase 1: ~95%.** The transport-swap was
mechanical (change two `use` lines, rename one struct, swap the
Guest-level function bodies for `connect` vs `create-pair`). The
sync-in-async bridge, the resource-lifetime shape, the `map_err`
translation, the `bindings::export!` wire-up — all copy-paste. That
uniformity is what the plan-doc §6 Phase 2 predicted ("Same crate
template as `zenoh-wasm-link-component`") and Phase 2a confirms.
Adding a third transport component (e.g. the browser-ws component
in plan-doc §6 Phase 2) would follow the same template.
