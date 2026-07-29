# Milestone 2b — Runtime, Clock, and Random abstractions

Status: prototype landed as `crates/zenoh-wasm-runtime`.

This is the decision record for `docs/wasm-portability-audit.md`
§5 step 6 ("introduce `Clock` / `Random` traits"). It also covers
the runtime `spawn` surface (Bucket B, part of what the audit
already patched inside upstream `zenoh-runtime` under patch 0001)
because the three concerns are so intertwined at the
code-organization level that keeping them in the same crate is
the least-friction factoring. It refines that step in light of
`docs/wasi-capability-map.md` §5, which observes that on
`wasm32-wasip2` `std::time::Instant` and `getrandom` are already
WASI-backed transparently — so this milestone's abstractions
exist principally to accommodate `wasm32-unknown-unknown` (and to
give a place for native to plug in without every caller learning
tokio directly).

---

## 1. Framing

Milestone 2a (`docs/milestone-2-link-abstraction.md`) established
the pattern for a portable capability in this workspace: define a
small trait in a new crate that has no upstream Zenoh types in its
signature, ship a reference impl, and let concrete adapters
(native, wasip2, browser) live behind cfg gates. This milestone
applies that pattern to the three runtime primitives Zenoh touches
from the protocol layer per handoff §10, §32, §33:

- **Task spawning** — the ability to launch a cooperative future.
- **Monotonic clock** — durations, timeouts, RTT estimation, sleep.
- **Cryptographic random** — Zenoh IDs, protocol nonces.

Explicitly out of scope: `spawn_blocking` (deferred per audit
§3 Bucket E, which notes the wasm impl would need to refuse it
anyway); wall-clock time (protocol code must never use it per
§32); WIT files (a follow-up milestone will translate the trait
shapes into `wit` interfaces).

---

## 2. Upstream vocabulary survey

`upstream/zenoh/commons/zenoh-runtime/src/lib.rs` exposes `ZRuntime`,
an enum of pool-configurable tokio runtimes with fluid
`spawn`/`block_on`/`block_in_place`. Under patch 0001 those methods
compile on wasm because the tokio featureset shrinks to what tokio
itself permits there (`{sync, macros, io-util, rt, time}`). The
patch does not, however, extract a portable *trait* — every caller
of `ZRuntime::spawn` still writes tokio types.

The upstream crate imports its clock and RNG capabilities
*transitively* rather than explicitly: `std::time::Instant` inside
timer machinery, `getrandom` via `ahash`/`rand` inside protocol
crates. Neither the runtime crate nor any of its callers own a
`Clock` or `Random` abstraction. Wall-clock time appears in
`zenoh-buffers` timestamps but not in duration arithmetic.

So the upstream shape we are analogous to is:

- **Runtime**: `ZRuntime::spawn` (kept in scope; we generalize the
  return type from `tokio::task::JoinHandle` to something the
  caller can `await`).
- **Clock**: implicit `std::time::Instant`/`Duration` sprinkled
  through the protocol crates.
- **Random**: implicit `getrandom` (via `ahash`) plus explicit
  `rand::rngs::OsRng` in `zenoh-crypto`.

Our abstraction differs from upstream in that:

- The primitives are exported as traits, not free functions. Callers
  receive an `impl Runtime`, `impl Clock`, `impl Random` (or a
  boxed dyn) at construction time — no global state, no
  `lazy_static!` pool.
- The three concerns are *separate* traits (see §3), not fused
  into a single "Runtime" god-trait.
- `spawn` returns a boxed `Future<Output = T>` rather than a
  tokio-typed `JoinHandle`. The default outer workspace still uses
  tokio to *execute* the future; the trait just doesn't expose the
  concrete type. A browser impl would return a
  `wasm-bindgen-futures` shim wrapped the same way.

---

## 3. Three traits vs one

Chosen: **three separate traits** (`Runtime`, `Clock`, `Random`).

Rationale:

- **Different WASI interfaces supply them.** `wasi:clocks/monotonic-clock`,
  `wasi:random/random`, and any future task-spawning capability
  (`wasi-threads`, component-model async) are three distinct
  imports with three distinct capability grants. A single trait
  would force a caller who only needs randomness to also implement
  spawning, which is nonsensical on hosts that permit RNG but not
  additional code execution.
- **Different browser APIs supply them.** `wasm-bindgen-futures::spawn_local`
  for spawn; `performance.now()` for clock; `crypto.getRandomValues`
  for random. Fusing them wouldn't reduce browser wiring — every
  one still needs its own shim.
- **Different Cargo dep sets on native.** `tokio` for spawn +
  sleep; `std::time::Instant` (no dep) for clock's `now`;
  `getrandom` for random. A single trait would make every consumer
  of any one primitive pull the union.
- **Tests only need one at a time.** A protocol-layer unit test that
  wants a fake clock does not want to also fake spawning. Three
  traits are separately-swappable; one god-trait is not.

We considered a single `Runtime` trait with `now`/`sleep`/`spawn`/
`fill_random` and rejected it on the above grounds. A super-trait
`RuntimeCapabilities: Runtime + Clock + Random` may make sense
later as a convenience alias, but is not defined today.

Note that on **native and wasip2**, all three traits are satisfied
by a single concrete struct (`TokioRuntime` in the current impl —
see §5). Splitting the interface does not force splitting the
implementation.

---

## 4. `Send` handling

Adopted verbatim from M2a's `docs/milestone-2-link-abstraction.md`
§3.3: a Cargo feature `send`, default on, that toggles
`async_trait`'s `Send`-ness via `cfg_attr`:

```rust
#[cfg_attr(feature = "send", async_trait::async_trait)]
#[cfg_attr(not(feature = "send"), async_trait::async_trait(?Send))]
pub trait Clock { /* ... */ }
```

`Runtime::spawn` — which takes a boxed future — additionally
gates the `Send + 'static` bound on the future itself under the
`send` feature. The `!send` variant drops both `Send` bounds. This
matches how tokio's `spawn` differs between multi-thread and
current-thread / LocalSet contexts.

No divergence from M2a beyond the extra bound on the spawn future
argument, which is required by tokio's own `spawn` signature. The
`Random::fill` method has no async form (RNG on both native and
wasip2 is synchronous — it's a syscall or a WASI call, neither
of which suspends), so the `send` feature does not affect it.

---

## 5. Concrete impls

### 5.1 Native + wasip2 (`TokioRuntime`)

A single struct implementing all three traits. Ships in the
`impls::tokio_rt` module, gated on
`cfg(any(not(target_family = "wasm"), target_os = "wasi"))` — i.e.
"native OR wasip2". Uses:

- `tokio::task::spawn(future)` for `Runtime::spawn`. The
  returned `JoinHandle` is awaited internally and its `Ok` output
  is yielded to the caller; panics in the spawned future are
  re-raised (matching tokio's own default behavior for the
  join-handle unwrap pattern).
- `tokio::time::sleep(duration)` for `Clock::sleep`.
- `std::time::Instant` for `Clock::monotonic_now`, computed against
  a per-instance base `Instant` captured at construction so the
  returned `Duration` is a small monotonically-increasing value
  even across long-lived processes.
- `getrandom::fill` for `Random::fill`. Errors converted into
  `RandomError` at the boundary.

Construction: `TokioRuntime::new()`. Callers that already run
inside a tokio runtime can construct one; there is no crate-level
runtime pool. This is a deliberate departure from `ZRuntime`'s
`lazy_static!` pool — it's the caller's job to know where its
tasks run.

### 5.2 wasip2 specifics

The audit and the WASI capability map both note that on wasip2:

- `std::time::Instant` transparently routes to
  `wasi:clocks/monotonic-clock`.
- `getrandom` transparently routes to `wasi:random/random` (no
  `wasm_js` rustflag needed).
- `tokio` supports `{sync, macros, io-util, rt, time}` and
  `tokio::spawn` / `tokio::time::sleep` work under a
  `new_current_thread` executor.

Consequently, **wasip2 uses the same `TokioRuntime` impl as
native**. The cfg gate for the tokio dep is `cfg(any(not(target_family
= "wasm"), target_os = "wasi"))`. The `impls::tokio_rt` module is
gated identically. On wasip2 the tokio dep is restricted to the
featureset tokio's own `compile_error!` permits:
`{macros, rt, sync, time, io-util}` — matching what patch 0001
already established for `zenoh-runtime`.

Empirically verified: `cargo check --target wasm32-wasip2` on this
crate succeeds with tokio's wasm featureset (no `rt-multi-thread`,
no `net`, no `fs`) and `TokioRuntime` compiles and links. The
tests themselves aren't run against wasip2 in this milestone —
that requires a wasmtime harness that isn't part of the workspace
yet.

### 5.3 Browser (`wasm32-unknown-unknown`) — DEFERRED

Not implemented in this milestone. A future milestone will add an
`impls::browser` module gated on `cfg(all(target_family = "wasm",
not(target_os = "wasi")))` that:

- Spawns via `wasm_bindgen_futures::spawn_local` (a fire-and-forget
  API; the trait's `spawn` will need a small shim over a oneshot
  channel to return the future's output).
- Reads monotonic time via `performance.now()` through `web_sys`
  (returning millisecond-resolution `Duration`s).
- Fills random buffers via `crypto.getRandomValues` (either
  directly via `web_sys` or transitively via `getrandom` with the
  `wasm_js` feature — the latter is already wired into the
  workspace `.cargo/config.toml` rustflag).

The trait signatures are chosen so that this future impl can drop
in without touching them. `spawn`'s `Send` bound is dropped in
the `!send` featureset (which the browser build will use), and the
future itself doesn't need `Send`.

The reason to defer: implementing browser bindings requires
pulling `wasm-bindgen`, `web-sys`, `wasm-bindgen-futures`, and
their transitive JS glue into the workspace. That's a materially
larger dependency surface than the three-trait definition itself
warrants, and it belongs in a milestone whose purpose is
specifically to bring up browser interop (per the M2a decision
record §5.3, the WebSocket link is in the same boat and will land
in a follow-up).

### 5.4 `wasm32-unknown-unknown` compile status today

`cargo check --target wasm32-unknown-unknown` on this crate
succeeds because no impl is gated in for that target — the trait
definitions themselves have no target-specific dependencies. This
is the same posture the M2a link crate takes: the trait crate
compiles everywhere; concrete impls are their own compile targets.

Once the browser impl lands it will pull `getrandom` with the
`wasm_js` feature. Per audit §8.2 the workspace-level feature
unification (either `[patch.crates-io]` or a direct workspace dep)
will need to land at the workspace root. The workspace root
`Cargo.toml` already has a TODO for exactly this. Not blocking
Milestone 2b.

---

## 6. WIT-shape considerations

For future translation to a WIT interface, the current signatures
map as follows:

- `Clock::monotonic_now() -> Duration` maps to
  `wasi:clocks/monotonic-clock.now() -> instant` (a `u64`
  nanoseconds since arbitrary base). We picked `Duration` in Rust
  for ergonomics — every caller in the protocol layer wants to
  do `deadline - now` arithmetic and `Duration` supports that
  directly. Translation to `u64` nanos at the WIT boundary is
  lossless (`Duration::as_nanos()` fits until year 2554 in a u64).
- `Clock::sleep(duration) -> impl Future<Output = ()>` maps to
  `wasi:clocks/monotonic-clock.subscribe-duration(duration) -> pollable`
  plus a wait — the WIT surface exposes a pollable resource, the
  Rust surface exposes the awaited-through form. Same effect.
- `Random::fill(&mut [u8]) -> Result<(), RandomError>` maps to
  `wasi:random/random.get-random-bytes(u64) -> list<u8>`. WIT
  allocates; our Rust surface fills a caller buffer. This is the
  more common Rust convention (matches `getrandom`) and avoids
  copying. Translation is a small adapter.
- `Runtime::spawn(&self, fut) -> impl Future<Output = T>` has no
  direct WIT equivalent today. Component-model async
  ("task-with-result") is still being specified. When it stabilizes
  the trait will grow a corresponding shape; today the WIT surface
  simply doesn't need to include spawning because the guest owns
  the executor.

The choice of `Duration` (Rust ergonomic) over `u64` nanos (WIT
literal) is a deliberate priority ordering: Rust ergonomics wins
for the trait, and the WIT translation layer converts. This mirrors
how `std::time::Duration` is what every Rust async ecosystem uses
even though every underlying OS timer takes some flavor of
integer.

---

## 7. Open questions

1. **Should `Runtime::spawn` return a joinable handle or the future
   directly?** Currently returns a boxed `Future<Output = T>` for
   ergonomic use in `.await`. If a caller needs `abort()` or
   detached-fire-and-forget semantics, we may need a
   `JoinHandle`-like type. The current shape doesn't preclude
   that — a follow-up can add `spawn_handle` alongside `spawn`.
2. **Should there be a `Runtime::spawn_local` for `!Send` futures
   even under the `send` feature?** Tokio's `LocalSet` needs it.
   Deferred until a caller demands it.
3. **`spawn_blocking`.** Audit §3 Bucket E notes the wasm impl
   would refuse it. Not added to the trait today — no caller in
   this workspace needs it yet.
4. **`RandomError` variants.** Currently a single opaque
   `RandomError { message: String }`. `getrandom::Error` carries
   an OS errno; browser `crypto.getRandomValues` throws
   `QuotaExceededError` on absurdly large buffers. Neither is
   actionable by callers in interesting ways, so a `String` is
   the smallest sufficient surface, matching M2a's `LinkError`
   rationale.
5. **`Clock::monotonic_now` base.** Captured at
   `TokioRuntime::new()`, so two `TokioRuntime` instances in the
   same process report different absolute values. This is fine for
   duration arithmetic but could confuse tests that construct two
   runtimes and expect comparable clocks. Documented as a caveat
   on `TokioRuntime::new`.
6. **`RuntimeCapabilities` super-trait alias.** Not defined today.
   If a growing number of callers end up wanting `impl Runtime +
   Clock + Random` in one bound, add it then.
