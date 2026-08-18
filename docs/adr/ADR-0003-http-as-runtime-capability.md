# ADR 0003 — HTTP as a wasmos:runtime capability

- **Status:** Accepted
- **Date:** 2026-07-25
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/wasip3-plan.md` §5.4 (sync-only host-primitives signoff),
  `wit/deps/wasmos-runtime/timers.wit` (precedent for capability-layer
  sync-WIT + guest-side async wrap),
  `docs/adr/ADR-0001-capability-resolved-assembly.md`
- **Related docs (wasi-rs repo):**
  `docs/http-handler-impl.md` (route audit),
  `docs/host-primitives-fs-sockets.md` §3.3 (policy-lives-above-primitives),
  `wit/host-primitives.wit` (the ADR-002 boundary this preserves),
  `crates/wasi-p3-http-cm/src/lib.rs` (`handler.handle` scaffold-only stub)
- **Related docs (wasm-cm repo):**
  `docs/decisions/ADR-002-core-engine-boundary.md` (ADR-002 discipline)

## Context

`wasi-p3-http-cm`'s `handler.handle` and `client.send` currently return
`error-code::internal-error("scaffold-only …")`. The audit at
`wasi-rs/docs/http-handler-impl.md` names two implementation routes and
recommends deferring until a primitives-boundary decision is made. This
ADR is that decision.

The debate is not "how do we implement HTTP" — both feasible impls are
well understood. The debate is **where the HTTP contract lives in the
sandwich stack**:

- **Route A** — sockets primitives + guest-side HTTP parser + guest-side
  TLS. Aligns with ADR-002 (primitives stays WASI-agnostic) and with
  Pillar 2 (implementation in wasm). Blocked on two independent gaps:
  socket primitives don't exist yet, and TLS-in-wasm is a
  6–12-month project (rustls + a wasm-friendly crypto backend +
  cert-store bootstrapping). Also **fundamentally broken on browsers
  and Cloudflare Workers**, which cannot open raw TCP sockets at all.
  A stack that only works on 3 of 5 backends violates Pillar 1.
- **Route B** — an `http-request-sync` leaf added to
  `wasip2:host/primitives`. Ships today because every native host
  already has an HTTP client (browser `fetch`, Workers `fetch`, JVM
  `java.net.http.HttpClient`, wasmtime-side `reqwest`/`hyper`, WAMR
  `libcurl`). Breaks ADR-002 by pulling a WASI-shaped concept below the
  primitives boundary. The primitives layer stops being WASI-agnostic
  the moment HTTP semantics live there.

Neither route on its own satisfies **all three** of ADR-002 + Pillar 1
+ ships-in-a-reasonable-timeframe. Route A picks purity and gives up
uniformity + timeliness. Route B picks uniformity + timeliness and
gives up ADR-002.

## Decision

Land HTTP as an **optional `wasmos:runtime/http@0.3.0` capability**,
not as a `wasip2:host/primitives` leaf.

This is the same three-tier pattern that timers landed under after the
identical debate in `wasip3-plan.md` §5.4. The WIT sits at the
capability layer (sync-shaped), each backend implements it natively
against its edge HTTP surface, and the guest-side async facade lives in
`wasi-p3-async` (or its HTTP-shaped sibling).

`wasip2:host/primitives` stays WASI-agnostic. ADR-002 is preserved at
the primitives boundary — where it was actually load-bearing — and the
capability layer is where WASI-shaped concepts have always been
intended to live. HTTP joins timers as a capability, not a primitive.

### The WIT

```wit
package wasmos:runtime@0.3.0;

/// HTTP client capability. OPTIONAL — hosts that lack a real HTTP
/// stack advertise `unsupported` via info.supports("http"), and
/// callers receive `error-category::unsupported` when they try to
/// fetch.
///
/// Per §5.4 of docs/wasip3-plan.md, HTTP lives at the wasmos:runtime
/// capability layer rather than being pushed into
/// wasip2:host/primitives (which stays WASI-agnostic per ADR-002).
/// Grantable as a portable capability via the standard cap system.
///
/// Signatures are sync (blocking) at the WIT level; guest-side
/// executors wrap them in async facades matching pillar 2
/// (implementation in wasm). TLS is delegated to the host — the host
/// owns the socket, so the host owns the TLS stack — which is why
/// this capability can ship today without waiting on TLS-in-wasm.
interface http {
    use types.{error};

    record request {
        method:      string,
        url:         string,
        headers:     list<tuple<string, list<u8>>>,
        body:        list<u8>,
        timeout-ns:  u64,
    }
    record response {
        status:  u16,
        headers: list<tuple<string, list<u8>>>,
        body:    list<u8>,
    }

    /// Perform a single HTTP request-response transaction. Body is
    /// fully buffered on both request and response — see §Streaming
    /// below for the follow-up shape.
    fetch: func(req: request) -> result<response, error>;
}
```

### The five backends

| Backend    | Native surface used            | Est LOC |
|---         |---                             |---      |
| wasmtime   | `reqwest::blocking` (tokio worker) | ~40 Rust |
| WAMR       | `libcurl` (dep is common in embedded builds) | ~60 C |
| Endive     | `java.net.http.HttpClient.send(...)` | ~30 Java |
| Browser    | `fetch()` via SAB + Atomics.wait (same sync-crossing constraint as timers) | ~20 JS |
| CF Workers | `fetch()` (native async, so needs the same jco-sync-shim treatment)     | ~15 JS |

Guest side: `wasi-p3-http-cm::handler.handle` becomes ~120 LOC (per
`http-handler-impl.md` §5) pointed at `wasmos:runtime/http/fetch`
instead of a wasip2:host primitive.

## Rejected options

- **Route A alone.** Rejected because browsers and Workers can't do it.
  Ships only on 3 of 5 backends, breaks Pillar 1.
- **Route B at `wasip2:host/primitives`.** Rejected because it breaks
  ADR-002 — that boundary's module comment ("A host implementing this
  interface has no knowledge of WASI") is load-bearing, and once HTTP
  lives there the discipline is gone.
- **Both A and B.** Two implementations of the same interface with
  different observable behavior per backend violates Pillar 1 harder
  than either route alone.
- **Skip HTTP until TLS-in-wasm matures.** Rejected because it would
  leave `wasi-p3-http-cm` stubbed for 6–12 months (probably longer) and
  provide zero real HTTP on any backend for that entire window.

## Consequences

Positive:

- ADR-002 preserved at the primitives layer. `wasip2:host/primitives`
  stays WASI-agnostic.
- Pillar 1 satisfied: one WIT contract, uniform observable behavior
  across all 5 backends.
- Ships today. No TLS-in-wasm dependency.
- Timers precedent already proves the three-tier sync-WIT + guest-side
  async wrap pattern works.
- Sockets primitives from `docs/host-primitives-fs-sockets.md` §3.2
  can still land independently for `wasi-p3-sockets` — HTTP does not
  depend on them.
- A future wasm-only HTTP impl (once TLS-in-wasm matures) can slot in
  behind the same capability contract as an alt provider. Route A
  becomes an alternate implementation of the same capability, not a
  competing surface.

Negative / open:

- **Buffered bodies for MVP.** `list<u8>` for both request and
  response. Adequate for typical REST payloads; a streaming variant
  with `stream<u8>` request/response bodies (matching the wit-bindgen
  0.60 stream-return pattern in `wasi-rs/docs/wit-bindgen-stream-returns.md`)
  is a v2 follow-up. Not blocking on this ADR.
- **Timeout semantics vary per backend.** `timeout-ns` is a best-effort
  ceiling; different backends measure it differently (connect vs
  end-to-end). The capability contract requires "end-to-end monotonic
  ceiling" with a note that backend-specific slop is acceptable.
- **Workers-specific policy.** Subrequest budgets, hostname allow-lists,
  connection limits don't have a natural home yet. Reuse the
  policy-lives-above-primitives approach from
  `docs/host-primitives-fs-sockets.md` §3.3 — extend
  `wasmos:runtime/grants` (or an `http-policy` sibling) with a per-cap
  policy schema. Not blocking on this ADR either; MVP uses hard-coded
  "allow all" from the host.
- **Five backend impls to write.** Bounded (~165 LOC total across all
  languages), each independently gated. Same rollout shape as the
  timers three-backend push in the deferred-fanout arc.

## Rollout

Per-backend, one PR each. Order matches value/risk:

1. **Add `wasmos:runtime/http` WIT** to `wit/deps/wasmos-runtime/`. Add
   the `http` interface to `wasmos-runtime` worlds where appropriate.
2. **Wasmtime backend** (`wasmos/src/lib.rs` + adapter-wasmtime). First
   real impl. Reqwest blocking client in a tokio worker; wire into the
   linker + nested-store linker; add `caps::http`. Extends the pattern
   set by `feat(timers): wire real host:wasmtime timers` (217f756).
3. **Endive backend** — `java.net.http.HttpClient.send`. Wire into
   `WasmcmEndiveAdapter` alongside timers.
4. **Browser backend** — `fetch()` + SAB/Atomics.wait shim. Extends
   the pattern set by `feat(timers): serve host:js/timers via
   Atomics.wait` (`wasmos-host-js@39e0a12`).
5. **Workers backend** — `fetch()`. Needs subrequest counting; punt
   real policy to the follow-up ADR on capability-grant schema.
6. **WAMR backend** — `libcurl`. Lowest priority for now (WAMR is
   edge / embedded, HTTP client is less critical than filesystem +
   sockets).
7. **Wire `wasi-p3-http-cm::handler.handle`** to call
   `wasmos:runtime/http/fetch`. ~120 LOC. Update
   `wasi-rs/docs/http-handler-impl.md` to reflect the decision and
   remove the "deferred" status.

Steps 1 and 2 are the minimum viable landing. Steps 3–6 are per-backend
pushes, each independently useful. Step 7 unblocks
`wasi-p3-http-cm` as a real handler impl.

## Streaming (out of scope for this ADR)

A follow-up capability `wasmos:runtime/http-streaming` with
`stream<u8>` request and response bodies plus incremental header
delivery lands when a real caller surfaces large-body requirements.
Buffered-first mirrors how the socket + fs primitives are landing —
scalar-first, streaming-later.

### Streaming — first landing (2026-07-25)

WITs + wasmtime Rust primitive + smoke test landed as a partial pass;
adapter Layer-2 and world-wiring deferred pending wasmtime host-stream
API + cargo-component wit-bindgen bump.

- **WITs (landed):** `wit/deps/wasmos-runtime/http-streaming.wit` and
  `wit/deps/wasmos-host/http-streaming.wit`. Both use `stream<u8>`
  bodies + `async func fetch(req, body) -> result<streaming-response,
  error>` where `streaming-response` carries eager `status` + `headers`
  plus a `stream<u8> body`. Truncation surfaces via
  `StreamResult::Cancelled` on the body reader (mid-body error) vs
  `Complete` + EOF (clean end). Pre-body errors return via `result`.
- **Wasmtime Rust primitive (landed):** `src/http_streaming.rs`.
  Reqwest async + `bytes_stream()` pump. Backs the eventual
  `wasmos:host/http-streaming::Host` trait impl 1:1.
- **Smoke test (landed):** `tests/e2e_wasmos_host_streaming.rs`. Hits
  a local hyper server that hand-chunks its response with sleeps
  between chunks; asserts headers arrive before body, chunks arrive
  with observable time spread (not buffered), and POST bodies round-
  trip via echo.
- **World wiring (stubbed):** wasmtime 47's public API doesn't yet
  expose `HostStream<T>` / `HostFuture<T>` — the wasmtime bindgen
  emits references to those types but they aren't in `wasmtime
  ::component::*`. Adding the WITs to a world would produce
  unresolved-import errors. Turn on once wasmtime stabilises the host
  stream/future surface.
- **Adapter Layer-2 (stubbed):** design frozen at
  `crates/adapter-wasm-cm/src/http_streaming_design.rs` behind a
  `#[cfg(any())]` gate. cargo-component 0.21.1 pins an internal
  wit-bindgen at 0.41; the `stream<u8>` return recipe needs 0.60
  (`wit_stream::new::<T>()` / `wit_future::new::<T>(default)` /
  `wit_bindgen::spawn_local`). Turn on either by (a) waiting for
  cargo-component to ship the 0.60 bump or (b) migrating adapter-
  wasm-cm off cargo-component onto direct `wit_bindgen::generate!` +
  `wasm-tools component new`, matching `wasi-p3-http-cm`.
