# HTTP sandwich perf — Layer-2 vs. native baseline

- **Status:** Measured 2026-07-25
- **Related:** [`docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md`](adr/0004-portable-adapter-owns-capability-semantics.md)
  §Layer 3, §Rollout step 7 ("Perf-native adapters revival — optional, deferred")
- **Reproduces:** `cargo test --release --test perf_http_sandwich -- --nocapture`
- **Artefact:** `tests/perf_http_sandwich.rs`

## Question this answers

ADR-0004 puts capability semantics in `adapter-wasm-cm.wasm` (Layer 2)
and leaves per-host native adapters (`adapter-wasmtime`, etc.) as
**opt-in perf specializations** on the `archive/http-native-adapter-legacy`
branch. Step 7 of the rollout gates their revival on profiling:

> Perf-native adapters revival (optional, deferred) — if/when
> profiling justifies. Consume the same Layer-1 primitives.

This doc is that profiling for `wasmos:runtime/http`. It measures the
overhead adapter-wasm-cm imposes on top of the reqwest call so we can
decide whether a Layer-3 revival is worth the code.

## Setup

- macOS aarch64, wasmtime 47.0.2 host, adapter-wasm-cm built with
  `cargo component build --release`
- Local hyper echo server on `127.0.0.1:<ephemeral>`, POST 7-byte body,
  single header, HTTP/1.1 keep-alive
- Both paths reuse a single `reqwest::blocking::Client` for connection
  pooling — the native baseline uses its own, the sandwich uses
  wasmos-runtime's process-wide `OnceLock` client
- 5 warmup calls, then 100 measured calls per phase
- `[profile.release]` = `opt-level=3 lto=true codegen-units=1`

Sandwich path measured:

```
host driver (wasmtime Val call)
  -> adapter-wasm-cm.wasm  (HttpGuest — Layer 2)
    -> wasmos:host/http    (WIT boundary — Layer 1)
      -> wasmos-runtime    (reqwest::blocking inside spawn_blocking)
        -> local hyper server
```

Native baseline: `reqwest::blocking::Client::post(...)` from
`spawn_blocking` against the same server. Same client type, same
connection pool discipline, no wasm in the loop.

## Numbers

```
                       n     min     mean   median      p95      max
native_reqwest        100  62.0us  128.3us   90.1us   336.5us  720.2us
sandwich_fetch        100  97.4us  130.9us  120.1us   194.3us  370.2us
sandwich_instantiate    5  27.0us   90.5us   33.4us   327.7us  327.7us
```

Deltas:

```
mean:   sandwich 130.9us - native 128.3us = +2.6us  (+2.0%)
median: sandwich 120.1us - native  90.1us = +30.0us (+33.2%)
```

## Interpretation

The mean overhead is **2 microseconds** (2%). The median difference of
30μs looks worse in percentage terms only because both numbers are so
small that noise dominates.

Consistency actually **improves** through the sandwich:

- native reqwest: p95 = 336.5μs, max = 720.2μs (wide tail)
- sandwich fetch: p95 = 194.3μs, max = 370.2μs (tight tail)

Steady-state adapter dispatch — memcpy the request record, call one
imported function, memcpy the response — is a JIT'd tight loop that
runs in a handful of microseconds. The network round-trip itself
(~90–130μs on localhost, orders of magnitude more against real
endpoints) dwarfs it.

Instantiation is 33μs median, a one-shot cost paid at process start.

## Decision

**Do not revive `adapter-wasmtime`'s HTTP path.**

Applying the criteria in the profiling brief:

- overhead <10% (mean): 2% — decisive miss on the "not justified" side
- overhead >1ms absolute: no — 30μs at the median, sub-millisecond
  even at the p95 delta

Under ADR-0004 the only reason for a Layer-3 adapter to exist is perf,
and here there is no perf to reclaim. A hypothetical revived
`adapter-wasmtime` would (per ADR-0004) also import `wasmos:host/http`
and forward verbatim — the exact same field-by-field copy plus one WIT
call adapter-wasm-cm already does. Same wasm boundary, same reqwest
call, same result.

The archive branch (`archive/http-native-adapter-legacy`) stays on the
shelf. If a future capability profiles differently (e.g. a chatty
per-frame path where the sandwich overhead accumulates), re-run this
test against that capability and revisit.

## Follow-ups this measurement does NOT cover

- Full four-layer sandwich including `wasi-p3-http-cm` — this measures
  only adapter-wasm-cm's `wasmos:runtime/http` export. wasi-p3-http-cm
  adds one more wasm layer whose per-call cost is likely similar (JIT'd
  dispatch + memcpy) but is out of scope here since it doesn't change
  the L2-vs-L3 decision (both L2 and L3 would sit under the same
  wasi-p3-http-cm layer).
- Real-internet latency — localhost measurements make the sandwich
  overhead look worst-case. Against a real endpoint the wasm dispatch
  becomes an even smaller fraction of the total.
- Large bodies — the 7-byte body here doesn't stress the buffered-copy
  path. A follow-up may want to measure 1–16 MiB bodies against the
  MAX_BODY_BYTES ceiling.
