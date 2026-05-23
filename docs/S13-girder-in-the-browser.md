# S13 — girder in the browser (OPEN — analysis & scoped plan banked, not built)

A **new** design spike, banked like S8–S12 as *a decision and a scoped
plan* — but unlike them **not yet greenlit to build**. The question:
*how can we run girder in the browser?* The honest answer is structural,
so this spike records the substrate analysis, the one architectural seam
that makes a browser port conceivable at all (S12's `girder:host`), the
degraded execution model the browser forces, and a smallest gated
increment to attempt **if** greenlit. Section refs (§) → `DESIGN.md`.

## The reframing: "in the browser" is three different questions

"Run girder in the browser" is not one request. It splits the way S12's
"runtime in wasm" did — into things that are impossible, large, or cheap:

1. **girder-as-a-host, in the browser** — ship the native runtime
   (Wasmtime + Tokio) *into* the browser so it hosts other wasm. This is
   the literal reading and it is **impossible, not merely hard**: the
   browser sandbox forbids the native codegen (`mmap`+exec) Cranelift
   needs, and the browser is *already a wasm host* — you cannot nest a
   second JIT engine inside it. "girder in the browser" can therefore
   **never** mean "girder compiled to wasm and run." **Anti-goal /
   out of model.**
2. **The browser AS the engine** — drop Wasmtime; use the browser's own
   `WebAssembly` engine as the executor and re-implement the runtime
   plane (scheduler, mailboxes, supervision mechanism, instantiation)
   against browser primitives, behind `girder-core`'s seams. This is the
   *true* port. It is large, and it forces a degraded preemption model
   (D4). **In scope, but spike-gated further (D2/D5).**
3. **The browser as an edge node over the transport** — the native
   runtime stays on a server; the browser is just a participant that
   sends and receives messages over a browser-reachable transport
   (WebTransport / WebSocket). Lowest surgery, and the most §2.3-honest
   reading (girder was never a transparent distributed system; a browser
   tab is simply another node that speaks the wire). **In scope; the
   recommended first increment (D5).**

The decisive framing: **girder is a host that embeds an engine; the
browser is itself a host.** So a browser girder is never a recompile — it
is either a *re-implementation of the runtime plane against a different
substrate* (#2) or a *client that talks to a native runtime* (#3).

## What exists / the precise gap

Grounded in the tree as it stands:

- **`girder-core` is genuinely portable.** Its `[dependencies]` is empty
  and it has **zero** `tokio::` references — it compiles to `wasm32`
  untouched. The vocabulary and any pure scheduling/supervision logic
  living there is the one asset that crosses the boundary for free.
- **Everything below core is substrate-bound.** Four hard dependencies,
  each confirmed, have **no** browser equivalent:
  - Cranelift JIT — `Engine::new(&config)` with the `cranelift` feature
    (`girder-wasmtime/src/lib.rs:714`). The browser runs its *own* engine.
  - An **OS-thread epoch ticker** — a `std::thread` named `girder-epoch`
    calling `increment_epoch()` (`girder-wasmtime/src/lib.rs:723`). The
    browser has no equivalent way to preempt running wasm.
  - **Multi-thread Tokio** — `rt-multi-thread`, 39 `tokio::` sites across
    `girder-runtime`. No threads/epoll on the JS event loop.
  - **Native sockets** — `tokio::net` TCP + QUIC in `girder-transport`.
    The browser exposes only WebSocket / WebTransport / fetch.
- **The actors themselves already target wasm** (`wasm32-unknown-unknown`
  guest fixtures), but they are *components* (`girder:actor` world). The
  browser runs **core** wasm only; running a component in the browser
  needs `jco transpile` (Bytecode Alliance) to lower it to JS glue + core
  wasm. That path is mature enough to rely on.

The gap S13 names: **the runtime plane has no substrate abstraction.**
There is no `Engine`/`Executor`/`Backend` trait — `girder-wasmtime` *is*
the substrate, hardcoded. A browser port is therefore a *second backend*,
not a flag; the only existing seam that points the way is S12's.

## The seam that already exists — S12

S12 split the system into **`girder:host`** (the thin pass-through *the
host implements* — `restart`/`stop`/`is-up`/`set-timer`/`deliver`/
`instantiate`) and **`girder:control`** (the policy the wasm control-actor
*exports*). That split is exactly the lever for the browser:

> In the browser, you re-implement `girder:host` in **JS/TS over the
> browser's own `WebAssembly` API + the event loop**, instead of in
> native Rust over Wasmtime + Tokio. The control-actor and the
> application actors are already wasm components — `jco` lowers them and
> they port **unchanged**.

So the **control plane is portable; the runtime plane is what gets
rewritten.** S12 did not anticipate the browser, but by factoring the
host into a typed pass-through it drew the line a browser backend would
need anyway. This is the strongest reason the port is *conceivable* at
all rather than a from-scratch rewrite.

## Decisions

| # | Decision | Rationale |
|---|---|---|
| **D1** | **"girder in the browser" ≠ "girder compiled to wasm." Nesting the native host inside the browser is an anti-goal — it is impossible, not just costly.** The browser sandbox forbids the native codegen Cranelift needs, and the browser is already a wasm host; a second engine cannot live inside it. | Same irreducible finding as S12-D1 from the other side: only a native runtime can own an engine. In the browser, the *browser* is that native runtime — so girder cannot *be* the engine there; it can only *use* the browser's engine (#2) or *talk to* a native one (#3). |
| **D2** | **Three readings, ranked by surgery and §2.3-honesty. Recommend #3 first (edge node), #2 second (browser-as-engine), reject #1 (nest the host).** #3 is a transport addition; #2 is a whole new runtime backend; #1 is out of model. | Match effort to value and to the existing discipline (smallest gated increment). #3 makes girder *reachable* from the browser with `girder-core`/runtime untouched; #2 makes girder *run* in the browser and is a milestone, not an increment — it earns its own follow-on spike before any code. |
| **D3** | **The S12 `girder:host` seam is the template for #2.** A browser backend re-implements `girder:host` in JS/TS over `WebAssembly` + the event loop; `girder:control` and the `girder:actor` components port via `jco` unchanged. The runtime plane (scheduler/mailbox/supervision mechanism/instantiation) is rewritten against browser primitives behind `girder-core`. | The control plane is already wasm and substrate-agnostic by construction (S12). Reusing the seam means a browser port inherits the supervision *policy* for free and only re-homes *mechanism* — exactly the mechanism/policy split S12-D1 drew. |
| **D4** | **Preemption degrades, stated honestly. The browser has no engine-owned epoch preemption; the only kill primitive is `Worker.terminate()` (coarse, whole-worker).** Two execution models, each with explicit trade-offs: **(a) per-actor/per-shard Web Worker** — `terminate()` becomes the trap/kill mechanism (process-like isolation, coarse, no fair time-slicing within a worker); **(b) single-context cooperative** — `girder-wasmtime`'s *existing* epoch-OFF "fairness counterfactual" (`lib.rs:822`) made permanent, which **loses §7.4 fairness** but is already a designed-for mode. | This is the deep finding. Girder's §2.3/§7.4 preemption guarantee cannot survive the browser as-is; pretending otherwise would be dishonest. Notably the design *already contains* the degraded model — the cooperative mode exists as the fairness counterfactual — so a single-context browser backend is that mode promoted, not a new invention. A worker-per-shard backend trades fairness for `terminate()`-based isolation. The choice is real and must be made explicitly, not defaulted. |
| **D5** | **Smallest gated increment, IF greenlit: the #3 edge node — a browser-reachable transport speaking the *existing* `girder-transport` `Envelope` framing.** A WebTransport (or WebSocket) endpoint that reuses the phase-2/3 framing/demux byte-for-byte; the native runtime is untouched. **Gate shape** (e.g. `c13_browser_node_request_reply`): a WebTransport client (a headless/node stand-in is acceptable for CI determinism) sends a request to a native node and receives the reply over the existing wire; `girder-core`/runtime/`girder-wasmtime` byte-for-byte untouched. #2 (browser-as-engine) follows **only** if separately greenlit, behind its own spike. | Same gate shape as every S-series increment, and it lands the value (girder reachable from a browser tab) at the cost of a transport variant — mirroring exactly how S7 added QUIC as a third `PeerLink` behind the same `Envelope`. It proves the cheap, honest reading end-to-end while #2's far larger executor rewrite stays gated behind a decision. |

## Deliberate omissions (deferred / anti-goal — explicit)

| Item | Status | Why |
|---|---|---|
| **Nesting the native host (Wasmtime + Tokio) inside the browser** | Anti-goal / impossible (D1) | Sandbox forbids Cranelift's native codegen; the browser is already a wasm host. No engine-in-engine. |
| **The full browser-as-engine executor (#2) in one step** | Deferred (D2/D5) | A new runtime backend + worker-scheduler design + the `jco` toolchain — a milestone, not an increment. Needs its own spike before any code. |
| **Engine-fair epoch preemption in the browser** | Not achievable (D4) | No browser primitive preempts running wasm; degrade explicitly to `Worker.terminate()` (coarse) or cooperative (no fairness). |
| **Transparent location independence** (a browser actor and a native actor indistinguishable, silently re-addressed) | Anti-goal-adjacent | §2.3 / §5.3, exactly as S10/S11 held the line. A browser node is an *explicit* node; refs to a gone actor stay `StaleReference`, never silently rebound. |
| **The data plane in the browser** (SIR / tvm-wasm zero-copy, >4 GB, shared native regions) | Out of scope for v1 | wasm32 in the browser caps linear memory at 4 GB and has no shared *native* regions; the §19.2 data-plane substrate does not cross. The browser path is control-plane/messaging first. |
| **Distributed browser↔native clustering** (membership, gossip, quorum spanning tabs and servers) | Anti-goal-adjacent | Past the C1/§2.3 boundary S11 closed at its principled edge. S13 #3 is point-to-point edge messaging, not cluster expansion. |

## Status

**OPEN — analysis & scoped plan banked; not greenlit to build.** The
substrate verdict (D1) and the degraded-preemption finding (D4) are firm
conclusions; the three readings (D2), the S12-seam template (D3), and the
smallest gated increment (D5) are recorded but **no code is written**.
The honest headline: *as it stands girder cannot run in the browser,
because it is a Wasmtime+Tokio host and neither runs there; a browser
girder is either a new executor backend against the browser's own engine
(#2, large) or a thin edge node over a browser-reachable transport (#3,
cheap) — and S12's `girder:host` seam is what makes #2 a port rather than
a rewrite.* When/if greenlit, D5 (the #3 edge node) is the first gated
step; #2 earns its own follow-on spike first. The standing operator-side
gap is still **A1** (green CI on a real runner).
