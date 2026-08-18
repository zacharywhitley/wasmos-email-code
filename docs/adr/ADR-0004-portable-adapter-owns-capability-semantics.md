# ADR 0004 — Portable adapter owns capability semantics; native adapters are opt-in perf

- **Status:** Accepted
- **Date:** 2026-07-25
- **Supersedes:** the §Rollout / §Five backends sections of `docs/adr/ADR-0003-http-as-runtime-capability.md`
  (top-level decision of ADR-0003 — HTTP as `wasmos:runtime` capability — is unchanged)
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0003-http-as-runtime-capability.md` (the decision this refines),
  `docs/wasip3-plan.md` §5.4 (sync-only capability signoff, still stands),
  `wit/deps/wasmos-runtime/timers.wit` (capability layer, unchanged),
  `wit/deps/wasmos-runtime/http.wit` (capability layer, unchanged)
- **Related docs (wasm-cm repo):**
  `docs/decisions/ADR-002-core-engine-boundary.md`
- **Related memory:** `wasmos-portability-pillar`

## Context

ADR-0003 decided HTTP lives at the `wasmos:runtime/http` capability
layer (not at `wasip2:host/primitives`). It did not decide **where
the implementation of that capability lives across the sandwich
stack**. The initial rollout that followed took the fastest path:
land a native impl per adapter — `adapter-wasmtime` + `wasmos-runtime`
(Rust), `adapter-wamr` + `host-wamr` (Rust), `adapter-js` +
`wasmos-host-js` (JS). Each adapter also introduced its own
adapter-specific host primitive namespace: `host:wasmtime/http`,
`host:wamr/http`, `host:js/http`.

The same pattern had shipped earlier for timers (`host:wasmtime/timers`,
`host:wamr/timers`, `host:js/timers`).

Under Pillar 2 (implementation lives in wasm; native only for edges)
this pattern is wrong for two reasons:

1. **Capability logic is native and duplicated.** Every `HttpGuest`
   impl inside a native adapter is Rust-in-wasm code, so it does live
   in wasm. But there are three of them for the same behavior — one
   per adapter — and they diverge over time. Same problem three times
   for timers.
2. **The primitive namespace is per-adapter.** `host:wasmtime/http`
   is only reachable from `adapter-wasmtime`. Nothing about the
   primitive's *shape* is wasmtime-specific — it's `fetch(request) →
   result<response, error>`. Splitting the namespace prevents a
   portable adapter (`adapter-wasm-cm`) from consuming the primitive
   uniformly, and forces Endive/JVM (which uses `adapter-wasm-cm`
   rather than a native adapter) into either a native Java capability
   impl or a fourth adapter of its own.

The user directive framing the correction: *"WebAssembly can be reused
across native hosts; native code has to be repeated for each host.
The only justification could be performance — and even then there
should be a WebAssembly and a performance-native option."*

## Decision

**wasmos:runtime capability semantics live in `adapter-wasm-cm.wasm`
(one wasm impl for every engine). Native code is a minimal per-host
primitive that adapter-wasm-cm imports. Native adapters remain
available as opt-in performance specializations that consume the
same uniform primitives.**

Three layers:

### Layer 1 — Uniform host primitives (native, per-host, thin)

A single WIT per capability under the `wasmos:host` namespace,
uniformly implemented across every engine host:

- `wasmos:host/timers` — `wait-for-nanos`, `wait-until-nanos`,
  `monotonic-now-nanos`
- `wasmos:host/http` — `fetch(request) → result<response, error>`

Every host provides both. Implementations are small (~20 LOC each),
edge-only code:

- Rust wasmtime host: `reqwest::blocking` + `std::thread::sleep` / tokio timer
- Rust WAMR host: `reqwest::blocking` + `std::thread::sleep`
- JVM host (Endive path via wasm-cm's JVM host): `java.net.http.HttpClient` + `Thread.sleep`
- JS host (browser / Workers): `fetch()` + `Atomics.wait` on SAB — same sync-crossing problem to solve, but in **one place**

Total native code across all hosts × all capabilities: ~100 LOC.
Adding another capability adds ~20 LOC per host.

### Layer 2 — Portable adapter (wasm, ONE impl per capability)

`adapter-wasm-cm.wasm` — Rust compiled once to wasm — owns:

- `impl HttpGuest for Component` (~150 LOC): pull the request body,
  validate the method, marshal headers, call `wasmos:host/http/fetch`,
  build the response resource, spawn the body-writer task, map
  errors to `wasi:http/types::ErrorCode`.
- `impl TimersGuest for Component` (~40 LOC): translate deadlines,
  call `wasmos:host/timers`, wrap in the guest-side async facade.
- Same pattern for every future capability.

One implementation. Runs on every engine that hosts adapter-wasm-cm
(wasmtime, WAMR, JS-embedding engines like V8/JSC, JVM via Endive).

### Layer 3 — Perf-native adapters (opt-in, optional)

`adapter-wasmtime`, `adapter-wamr`, `adapter-js` remain in the
architecture as **opt-in performance specializations**. Kept on the
`archive/http-native-adapter-legacy` branch until profiling shows
they're worth reviving. If they come back, they consume the same
`wasmos:host/*` primitives as adapter-wasm-cm — no duplicated
capability logic.

The rule from the directive: any native alternative to adapter-wasm-cm
exists **only** for perf and **must** be accompanied by the wasm
option (Layer 2). Users pick per deployment.

## Rejected

- **Native-per-adapter as the primary path** (what the initial ADR-0003
  rollout attempted). Rejected: Pillar 2 violation; per-host duplication
  of capability logic; per-adapter primitive namespaces don't compose;
  Endive can't reach any of the impls without a fourth adapter.
- **Native-only, no adapter-wasm-cm impl.** Rejected for the same
  reasons; also leaves Endive permanently stubbed since it uses
  adapter-wasm-cm as its sole path.
- **adapter-wasm-cm-only, no perf-native option.** Rejected because
  the directive explicitly requires a native perf path to exist
  alongside the wasm option when perf demands it.

## Consequences

Positive:

- Pillar 2 alignment. Capability semantics live in wasm; native code
  is only at the network / clock / OS edge.
- Uniform Layer-1 WITs let one Layer-2 impl serve every backend.
- Endive gets real HTTP / timers automatically once the wasm-cm JVM
  host provides `wasmos:host/*` — no Endive-specific adapter or
  Java-side capability impl needed.
- Adding a new wasmos:runtime capability costs: 1 primitive WIT +
  1 Layer-2 wasm impl + N thin host primitive impls (~20 LOC each).
- Layer-3 native adapters are decoupled from the primary path. They
  can be revived, redesigned, or dropped independently.

Negative / open:

- The two revert commits on wasmos and wasmos-host-js drop the timers
  impls we already had running against the (wrong-shaped) per-adapter
  WITs. Timers is now stubbed Unsupported everywhere until Layer 1 +
  Layer 2 land.
- adapter-wasm-cm's `TimersGuest` + `HttpGuest` real impls are the
  critical path. Until they land, every capability path returns
  Unsupported.
- The JS SAB+worker sync-crossing problem (open from ADR-0003) is
  unchanged. Layer 1's browser/Workers impl of `wasmos:host/http`
  still needs it; the win is that it only needs to be solved once
  (not per-adapter). Cloudflare Workers path is covered separately in
  `docs/http-on-cf-workers.md` — JSPI recommended over SAB (which
  Workers doesn't have).

## Rollout

1. **Add Layer 1 WITs**: `wit/deps/wasmos-host/timers.wit` +
   `wit/deps/wasmos-host/http.wit`. Both sync-shaped, matching the
   pattern already used for wasip2:host/primitives.
2. **Land wasmtime-side Layer 1 impl** in `wasmos-runtime` — reqwest
   for http, tokio timer for timers. Wired into `caps::*` and both
   linkers. Salvage code from `archive/http-native-adapter-legacy`.
3. **Land Layer 2 in adapter-wasm-cm** — replace both `HttpGuest` and
   `TimersGuest` Unsupported stubs with real impls that import
   `wasmos:host/timers` + `wasmos:host/http`. This is the pillar-2
   payoff commit.
4. **JVM host Layer 1** — wasm-cm's Rust JVM host (or the equivalent
   layer) provides `wasmos:host/*` via `java.net.http.HttpClient` and
   `Thread.sleep`. Endive falls out.
5. **JS host Layer 1** — `wasmos-host-js` provides `wasmos:host/*`
   via `fetch()` + Atomics.wait when SAB is available, else
   unsupported. Solves the sync-crossing arch once.
6. **WAMR host Layer 1** — mirrors wasmtime's Rust impl.
7. **Perf-native adapters revival** (optional, deferred) — if/when
   profiling justifies. Consume the same Layer-1 primitives.

Steps 1 + 2 + 3 are the minimum viable landing that gets Endive
(and every other adapter-wasm-cm user) real HTTP + timers.

## Endive-lane sub-rollout (JVM path via wasm-cm)

The Endive/JVM lane consumes adapter-wasm-cm through wasm-cm's
runtime-guest, so it lands in four incremental JVM-side steps:

1. **Endive Step 1** — cross-repo dependency wire from the Endive
   shim to the generated `wasmos:host/embedder` surface. *Landed.*
2. **Endive Step 2** — production `ProviderRouter` + `ProviderHandler`
   in `run.tegmentum.wasip2.endive`. Middle bridge from the raw
   `(funcIdx, argFrame) -> resultFrame` shape onto typed
   `List<ComponentValue>` handlers, plus a codec-round-trip test
   pack. *Landed.*
3. **Endive Step 3 — harness for adapter-wasm-cm.** *Landed.*
   - **Dist artefact discovery.** The componentized artefact is
     published as `wasmos/dist/adapter-wasm-cm.component.wasm`
     (`just dist-adapter-wasm-cm` in this repo). Endive's smoke
     test discovers it via the same `Path[] { "../../dist/…",
     "dist/…" }` fallback that the wasi-p2-clocks fixtures use;
     the `WASMOS_ADAPTER_WASM_CM=/abs/path/to/dist` env var
     overrides the search. wasi-rs's `just dist-adapter-wasm-cm`
     copies the pair from a sibling `../wasmos` checkout into
     `wasi-rs/dist/`.
   - **Slot-order manifest.** `wasmos/dist/adapter-wasm-cm.slots.json`
     is emitted by `scripts/adapter-wasm-cm-slots.py` reading the
     JSON dump of `wasm-tools component wit --json`. Every imported
     `wasmos:host/*` and `wasmcm:host/*` interface publishes an
     ordered slot list: `{ interfaceName, [ { funcIdx, name } ] }`.
     `funcIdx` is the WIT-declared function position embedded in
     the built component; downstream hosts route
     `(providerHandle, funcIdx)` off it. Endive's
     `WasmcmAdapterSmokeTest` parses the manifest and asserts the
     current slots match `AdapterSlots.TIMERS_*` / `HTTP_*` — WIT
     reorderings surface as an in-repo test failure, not a wire
     misroute.
   - **Smoke rig.** `WasmcmAdapterSmokeTest` builds
     `ProviderRouter`s for the mock-timers / mock-http lanes,
     registers them through `WasmosEmbedderConnector`, and
     attempts to instantiate + call `wait-for-nanos(0)`. The
     instantiate arm is `assumeTrue`-gated on the wasm-cm
     runtime-guest wasm being buildable and on Step 4 wiring the
     resource-typed `wasmcm:host/component-runtime` imports; the
     dispatch and slot-manifest arms run unconditionally.
4. **Endive Step 4 — `JvmWasmosHost`.** *Landed.* Replaced
   `WasmcmAdapterSmokeTest.MockTimersHandler` /
   `MockHttpHandler` with real handlers moved from the test
   source into `run.tegmentum.wasip2.endive.JvmWasmosHost`,
   backed by `java.net.http.HttpClient` (buffered
   `BodyHandlers.ofByteArray()`) + `Thread.sleep`. The
   `ProviderRouter.Builder.slot(int, ProviderHandler)` shape
   and `AdapterSlots` constants set by Step 3 were the plug-in
   seams. Error mapping matches the WIT
   `tegmentum:common/errors.error-category`: `ConnectException`
   -> `io("connection refused")`, `HttpTimeoutException` ->
   `io("timeout")`, `IllegalArgumentException` ->
   `invalid-argument`, else `internal`. The two smoke tests
   now assert real behaviour: `wait-for-nanos(10 ms)` blocks
   for ≥10 ms, and `http.fetch` round-trips against a
   loopback `com.sun.net.httpserver.HttpServer`. The
   connector-instantiate test still `assumeTrue`-skips
   pending the resource-typed
   `wasmcm:host/component-runtime` wiring, which is the next
   follow-up.
