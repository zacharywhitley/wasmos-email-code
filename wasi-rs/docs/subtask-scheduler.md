# Guest-side subtask scheduler — design

**Status:** Design proposal. No code. Blocks `wasi-p3-http` and full
async in `wasi-p3-{cli,filesystem,sockets,clocks}`.

## Executive summary

wasi-p3-* crates need a scheduler that runs on the guest side — the
place where async wasi:* operations actually happen. The consumer-side
JS scheduler picked in §5.3 of the wasip3-plan (JSPI/polyfill hybrid)
handles the outer promise that `wasmjs.Instance.invoke()` returns;
it does not run the guest's own subtasks.

Runtime-guest today is sync-CM only — grep for `task_wait`/`task_yield`/
`waitable` in `wasm-cm/crates/wasmcm-runtime-guest/src/` returns
zero hits; the `impl Guest for Component` block at
`wit_bindings.rs:147` is a synchronous surface. It cannot host the
subtask scheduler.

**Recommendation:** ship a new **`wasi-p3-async`** crate inside
`wasi-rs` that owns the scheduler, exposes the Component-Model async
primitives (`task.wait`, `task.yield`, `waitable-set`, subtask handle
management) as a Rust API, and is consumed by every `wasi-p3-*`
crate. Sleep resolution routes through a new **`wasmos:runtime`
capability** (Option C in §5) — a `wait-for-nanos(u64)` op each
adapter satisfies with its native sleep. §5.4 signoff stands
unchanged: `host-primitives.wit` gets no new ops.

## Where does the scheduler live?

| Option | Verdict |
|---|---|
| Per wasi-p3-\* crate | **Rejected.** Duplicates ~1500 LOC of executor logic six ways; every crate has to re-derive backpressure + waitable semantics. |
| **New `wasi-p3-async` shared crate** | **Recommended.** One executor, one bug surface, all wasi-p3-\* consume it. Mirrors how the tokio ecosystem splits `tokio::runtime` from consumers. |
| Inside `wasmcm-runtime-guest` | Attractive (guest-side already lives there) but runtime-guest is sync-CM today (no `task.wait`/`task.yield`). Retrofitting async into runtime-guest is a wasm-cm project in its own right; blocks wasi-p3 completion. Revisit at wasm-cm M12+. |
| Rust ecosystem crate (`wasm-bindgen-futures`, wasm-adapted `tokio-current-thread`) | Fastest to a demo but pulls large trees. Neither speaks Component-Model async primitives directly — a translation layer would still be needed. Not worth the dep cost. |

The `wasi-p3-async` crate is **≤ 800 LOC** of guest-side wasm and
takes zero external Rust deps. It gets pulled into runtime-guest
later via ADR-006's re-export scheme once the shared scheduler is
proven.

## Primitives inventory

| Primitive | Purpose | Where implemented |
|---|---|---|
| `task_spawn(fut)` | Create a subtask running a future | Pure guest — wit-bindgen 0.36 emits `subtask.new` / `task.return` extern imports; wasi-p3-async wraps them in a Rust trait |
| `task_wait(&waitable_set)` | Block current task until any waitable resolves | Guest — CM `task.wait` extern import (canon builtin) |
| `task_yield()` | Cooperative yield to other tasks | Guest — CM `task.yield` extern import |
| `waitable_set_new / add / remove / drop` | Compose a set of streams/futures to wait on | Guest — CM `waitable-set.*` extern imports (Async.md §4) |
| `stream_read / write` with backpressure | Move bytes through a `stream<T>` | Guest, backed by CM's `stream.read` / `stream.write` extern imports (Async.md §5.2). Backpressure is the CM stream semantics itself — no host help needed. |
| `future_read / write / cancel` | One-shot future completion | Guest — CM `future.*` extern imports |
| **`wait_for_nanos(u64)`** | Sleep-with-wakeup for time-based waits | **New wasmos:runtime capability.** Each adapter (wasmtime / wamr / js) satisfies with its native sleep primitive. Not a host-primitives.wit op — routed through the higher wasmos layer per §5.4 spirit. |

Everything except `wait_for_nanos` maps directly to a CM canonical
builtin that wit-bindgen 0.36 already emits externs for. The
scheduler wraps them in an ergonomic Rust surface (`Executor`,
`spawn`, `.await` on stream/future types) but the raw wire is
CM-standard.

Reference: https://github.com/WebAssembly/component-model/blob/main/design/mvp/Async.md
§3–§5 cover subtask / task / waitable-set / stream / future
extern-import shapes.

## wit-bindgen 0.36 interaction

wit-bindgen 0.36 generates guest-side scaffolding for `async func`,
`stream<T>`, and `future<T>` types. What it emits:

- For each `async func`: an `impl` method returning `impl Future<Output = ...>`.
- For each `stream<T>` param/return: `StreamReader<T>` / `StreamWriter<T>` handle types with async `read` / `write` methods.
- For each `future<T>` param/return: `FutureReader<T>` / `FutureWriter<T>` similarly.
- No executor. wit-bindgen expects the guest to provide one via
  `wit_bindgen::rt::async_support::block_on(fut)` (see wit-bindgen
  0.36 `async_support` module). If unset at link time, the emitted
  code links but panics at first async op.

**`wasi-p3-async` implements the `AsyncSupport` shape** wit-bindgen
looks for — a small trait exposing spawn/wait/yield. Every wasi-p3-*
crate lists `wasi-p3-async` as a dep + calls a `wasi_p3_async::install()`
at guest entry (before any wit-bindgen-generated method runs).

Reference: wit-bindgen `crates/guest-rust/rt/src/async_support.rs`.

## Guest ↔ host scheduler handshake

Two schedulers exist:

- **Guest-side** (`wasi-p3-async`) — runs *inside* the wasm. Owns
  subtask handles, drives streams/futures, calls CM extern imports
  (`task.wait`, `task.yield`) which the CM runtime routes.
- **Host-side** (§5.3 JSPI/polyfill hybrid in wasmjs) — runs *outside*
  the wasm. Drains the JS Promise that `Instance.invoke()` returned.

Handshake:

1. JS caller invokes `instance.invoke("handle", args)` — returns a
   Promise.
2. Host-side scheduler enters JSPI's `WebAssembly.Suspending` /
   polyfill loop.
3. The wasm entry runs, eventually hitting a guest `.await` — this
   triggers a CM canonical `task.wait`, which surfaces to the host as
   a `WebAssembly.Suspending`-shaped yield (JSPI) or a polyfill
   pump-loop signal.
4. Host-side scheduler polls for readiness on the waitable-set
   (typically: `wait_for_nanos` completion, host-provided stream
   readiness, promise resolution) and resumes the wasm frame.
5. Loop until the wasm entry returns.

Divison of concerns:
- Guest scheduler decides *what* to wait on (waitable-set composition).
- Host scheduler decides *when* to resume (JSPI yield vs polyfill
  microtask).

Nobody drives both loops. JSPI does the wasm-side suspend/resume;
the guest scheduler orchestrates within a resumed frame.

## Sleep resolution — Option C wins

§5.4 forbids host-primitives.wit changes. Three options for how
`wait_for_nanos` reaches actual OS sleep:

- **A. Guest-side polling clock (spin).** Rejected. Spins wall power.
- **B. Narrow host-primitives.wit exception (`host_sleep_until_ns`).**
  Rejected. Contradicts §5.4; a "narrow" exception invites more
  ("just this one for sockets," "just this one for pollable"). §5.4
  exists specifically to draw that line.
- **C. Route through a `wasmos:runtime` capability.** Add a
  `wait-for-nanos(u64)` op to `wasmos:runtime/timers` (new
  interface). Each `wasmos:runtime` adapter (wasmtime / wamr / js)
  provides a native impl. wasi-p3-async imports this capability at
  guest link time.

Option C keeps host-primitives.wit sync-only (§5.4 preserved), gives
each adapter the freedom to use its idiomatic sleep primitive
(`tokio::time::sleep_until`, `setTimeout`, browser
`setTimeout`/`AbortSignal.timeout`), and localizes the tension to
the wasmos:runtime layer where it belongs.

**§5.4 signoff does NOT need to change.** The new `wasmos:runtime/
timers` interface is additive above host-primitives; it's the same
architectural place `wasmos:runtime/component-model` sits relative to
core-engine primitives.

## Impact on the 5 landed wasi-p3-* crates

| Crate | Change |
|---|---|
| wasi-p3-clocks | Wire `wait_until` / `wait_for` to `wasi_p3_async::wait_for_nanos`. Real behavior, not stub. |
| wasi-p3-random | No change — fully sync. |
| wasi-p3-cli | Wire `stdin/stdout/stderr.*-via-stream` to real StreamReader/StreamWriter. Backpressure from wit-bindgen. |
| wasi-p3-filesystem | Sync ops unchanged. Stream methods (`read-via-stream` / `write-via-stream` / `append-via-stream` / `read-directory`) now land as real StreamReader/StreamWriter wired against p2 primitives with buffering. |
| wasi-p3-sockets | Async surfaces (connect / send / receive / listen / resolve-addresses) rewired against the scheduler. Underlying OS-touching operations still return unsupported until `host_socket_*` primitives land — that's a separate axis from scheduler design. |

LOC delta per crate: +100–200 for rewiring; +0 net-new logic.

## wasi-p3-http implementation shape

With the scheduler landed, `wasi-p3-http` becomes conventional:

- `handler` interface's `handle: async func(request) → response`
  becomes a real Rust `async fn` — `wasi-p3-async` provides the
  executor.
- Request/response bodies are wit-bindgen `StreamReader<u8>` /
  `StreamWriter<u8>`; wasi-p3-http calls `.read` / `.write` inside
  async loops.
- Server-side handler registration = install a boxed
  `Fn(Request) -> impl Future<Response>` into a per-instance
  registry; the scheduler drives it on request arrival.
- Client-side `request` op returns a future; scheduler waits.

Estimated LOC: **~1200** for a full implementation covering methods /
headers / body streams / trailers. No unsupported-sentinels once
`host_socket_*` land.

## Phased execution plan

### Phase 3-async.1 — `wasi-p3-async` crate

- New `crates/wasi-p3-async/` in wasi-rs. Rust wasm-only.
- Executor + AsyncSupport shape wit-bindgen expects.
- Waitable-set / subtask / stream / future wrappers over CM externs.
- Unit tests exercising each primitive against a mock CM host.
- Acceptance: `cargo build --workspace --target wasm32-unknown-unknown`
  clean; unit tests pass.

### Phase 3-async.2 — `wasmos:runtime/timers` capability

- New WIT interface `wasmos:runtime/timers` in wasmos with
  `wait-for-nanos: async func(nanos: u64)`.
- Adapter impls: adapter-wasmtime (tokio sleep), adapter-wamr (stub
  → follow-up), adapter-js (setTimeout).
- Acceptance: `wait-for-nanos` unit test on wasmtime backend.

### Phase 3-async.3 — retrofit landed wasi-p3-* crates

- wasi-p3-clocks: real wait_until / wait_for.
- wasi-p3-cli: real streams.
- wasi-p3-filesystem: real stream methods.
- wasi-p3-sockets: async surfaces real (OS ops still stubbed).
- Acceptance: e2e smoke per crate.

### Phase 3-async.4 — `wasi-p3-http`

- Full implementation per the shape above.
- Acceptance: e2e request/response cycle against a fixture server.

### Phase 3-async.5 — validation

- Extend Endive smoke harness with `WasiP3AsyncClocksSmokeTest` (real
  sleep + wake).
- Add `e2e_nested_cm_async` in wasmos per wasip3-plan Phase 4.

## Design signoff required before execution

1. **Accept `wasi-p3-async` as a new crate** (not folded into
   runtime-guest yet).
2. **Accept Option C for sleep** (new wasmos:runtime/timers
   capability; §5.4 preserved).
3. **Accept the LOC + phase count** — five sub-phases add up to
   maybe two week's real work if the CM async spec extern imports
   behave as documented.

If all three approved, Phase 3-async.1 spawns as a mechanical
execution fork.
