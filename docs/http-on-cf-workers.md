# HTTP on Cloudflare Workers — sync-crossing options

- **Status:** design memo (no code yet)
- **Date:** 2026-07-25
- **Related ADRs:** `docs/adr/ADR-0003-http-as-runtime-capability.md`,
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md`
- **Related docs:** `docs/workers-caps-phase-b.md` (the JSPI probe that
  underpins §3), `docs/perf-http-sandwich.md`
- **Related memory:** `nested-instantiation-sync-constraint`,
  `platform-wit-strategy`, `user-infra-preferences`

## 1. Context

ADR-0004 §Rollout Step 5 lists Cloudflare Workers as one of the five
backends that must implement Layer-1 `wasmos:host/http` — the thin,
sync-shaped `fetch(request) → result<response, error>` primitive that
`adapter-wasm-cm` consumes. Every other backend has a working path
(wasmtime + `reqwest::blocking`, JVM + `java.net.http.HttpClient`,
Node worker + `SharedArrayBuffer`/`Atomics.wait`). Workers is the
odd one out.

Today the Workers-side impl in `wasmos-host-js` (host-js.ts:572) is
`httpFetchUnsupported` — a hard error explaining why. The two blockers
Workers uniquely presents:

1. **No `SharedArrayBuffer`.** The Node path pumps async `fetch()`
   from the parent thread through a SAB while the wasm thread does
   `Atomics.wait` on the response buffer. Workers refuses to allocate
   a `SharedArrayBuffer` at all (no COOP/COEP handshake exists in the
   Worker runtime; nothing to gate cross-origin isolation on).
2. **No nested Workers.** The Node fallback assumes a parent thread
   that can be blocked on and a worker thread that drives wasm.
   Workers has neither `worker_threads` nor `Worker` — the whole
   invocation runs on one V8 isolate.

The sync boundary itself is unavoidable at the wasm→JS import level
per the `nested-instantiation-sync-constraint` memory: wasm imports
resolve synchronously; an async JS function returning a `Promise` into
wasm hands it a garbage `externref` unless something bridges the gap.

## 2. Current constraints

| Constraint                                | Where it comes from                                 |
| ---                                       | ---                                                 |
| wasm→JS import calls are sync             | core wasm spec; unchanged                           |
| no `SharedArrayBuffer` in Workers         | workerd — no COOP/COEP surface                      |
| no nested `Worker` / `worker_threads`     | Workers execution model                             |
| outbound `fetch()` is async, returns Promise | Workers runtime API                              |
| subrequests: 10k default / 10M max on paid ([changelog 2026-02-11][changelog-subreq]) | plan-tier limit — no longer a hard 1k ceiling |
| CPU time: 30s default, 5min max on paid   | plan-tier limit                                     |
| Service-binding calls avoid network hop but count as subrequests | Workers docs                       |

The February 2026 subrequest-limit lift matters for §4 — the external
proxy pattern is no longer capped at 1k fetches per invocation.

## 3. Option A — JSPI (JavaScript Promise Integration)

**Recommendation.** This is the path.

### 3.1 Upstream state

- **Spec.** JSPI is at **W3C Wasm CG Phase 4** ("Standardize the
  Feature"), advanced during 2025; Safari dropped its objection late
  2025 ([State of WebAssembly 2026][state-wasm]). It's listed on
  [WebAssembly/proposals][wasm-proposals] as one of the standardized
  proposals not yet merged into the core spec.
- **V8 / Chrome.** Origin trial M123–M128. Post-trial the API landed
  as `WebAssembly.Suspending` (constructor wrapping a JS async fn) and
  `WebAssembly.promising` (wraps a wasm export so calling it returns
  a `Promise`). New API described at [v8.dev/blog/jspi-newapi][v8-jspi-newapi].
- **workerd.** JSPI is present *without* a compat flag on any
  reasonably-recent workerd. Merge history:
  - [cloudflare/workerd#1685][workerd-1685] — "Get JSPI working"
    (per-isolate toggle, Nov 2024)
  - [cloudflare/workerd#3990][workerd-3990] — "Make JSPI work
    correctly" (merged 2025-04-23; fixed new-module lookup +
    sync-handler bugs)
  - [cloudflare/workerd#4028][workerd-4028] — "Support JSPI in
    durable objects" (merged 2025-04-25)
  - [cloudflare/workerd#5267][workerd-5267] / [#5333][workerd-5333]
    — transient ifdef during V8 14.1→14.2 upgrade (Oct 2025);
    post-upgrade the API is back and current workerd exposes both
    `WebAssembly.Suspending` and `WebAssembly.promising`.
- **Empirical probe (in-repo).** `docs/workers-caps-phase-b.md` §2.1
  documents a working probe run against `wrangler dev --local` at
  `compatibility_date: "2025-01-01"`, wrangler 4.107.0, workerd
  1.20260714.1: `hasSuspending: true`, `hasPromising: true`, and the
  suspended wasm callee returns the real resolved value (`42`, not a
  Promise or undefined). The stack switch actually round-trips.

### 3.2 jco support

jco already ships `--async-mode jspi`, `--async-imports`, and
`--async-exports` (surfaced by `jco transpile --help`). Relevant
upstream signal:

- **[bytecodealliance/jco#1249][jco-1249]** — "feat(preview2-shim):
  implement browser HTTP fetch support via JSPI" (merged Feb 8 2026,
  released in preview2-shim v0.17.8). This is the exact pattern we
  need — the browser preview2 shim now bridges `wasi:http` through
  `Suspending`-wrapped `fetch()`.
- **[bytecodealliance/jco#1448][jco-1448]** — "fix(ci): detect jspi
  support in nodejs" (merged May 6 2026). JSPI CI now part of jco.
- **[bytecodealliance/jco#1601][jco-1601]** — "transpile/jspi: async
  import taking a `future` or `stream` param leads to ReferenceError"
  (closed Jun 9 2026). Fixed. Relevant because streaming bodies will
  hit this once we bump beyond buffered.

The flags are still tagged EXPERIMENTAL in `jco transpile --help`, but
they are actively CI-covered and used in-tree by preview2-shim.

### 3.3 What the impl looks like

The `wasmos-host-js`-side implementation of `wasmos:host/http` on
Workers, once JSPI is enabled at transpile time:

```ts
// makeHttpImports() returns this on Workers:
async function fetchImpl(req: WasmosHostHttpRequest): Promise<WasmosHostHttpResponse> {
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), Number(req.timeoutNs / 1_000_000n))
  try {
    const resp = await fetch(req.url, {
      method: req.method,
      headers: req.headers,
      body: req.body.length ? req.body : undefined,
      signal: controller.signal,
    })
    const body = new Uint8Array(await resp.arrayBuffer())
    return {
      status: resp.status,
      headers: [...resp.headers.entries()].map(([k, v]) => [k, new TextEncoder().encode(v)]),
      body,
    }
  } finally {
    clearTimeout(timer)
  }
}
```

The build-side change is the `jco transpile` invocation — mirrors the
Phase B KV recipe in `workers-caps-phase-b.md` §3.1:

```
jco transpile <composed>.wasm \
  --instantiation async \
  --import-bindings hybrid \
  --async-mode jspi \
  --async-imports 'wasmos:host/http@0.1.0#fetch' \
  --async-exports 'wasi:cli/run@0.2.0#run'
```

From wit-bindgen / adapter-wasm-cm's point of view nothing changes —
the wasm-side call remains `call $import "wasmos:host/http" "fetch"`
against a sync signature. JSPI is a JS-side wrapping decision applied
at instantiate time; the wasm bytecode is identical to any other
sync-import build.

### 3.4 Failure modes

Same table shape as `workers-caps-phase-b.md` §3.7:

| Symptom                                                       | Cause                                                        | Detection                                                                 |
| ---                                                           | ---                                                          | ---                                                                       |
| `TypeError: WebAssembly.Suspending is not a constructor`      | workerd too old (< 1.20250501)                               | Startup probe on `WasmOsWorker.load`; fall back to `unsupported` stub.    |
| `cannot suspend a non-promising invocation`                   | wasm export path not wrapped with `--async-exports`          | Deterministic first call; caught by e2e test.                             |
| Silent wasm-side garbage / hang                               | `--async-imports` markers missed; JS returned a Promise into wasm | pin jco ≥ 1.10; assert `--async-imports` includes fetch during prep. |
| Subrequest limit tripped                                      | many small fetches from one wasm invocation                  | 10k default is generous; expose count in probe metadata.                  |

### 3.5 Cost estimate

Following the Phase B KV pattern, roughly a day of work: prep-script
flags, drop the `httpFetchUnsupported` stub, add a startup-probe
fallback, e2e test in `vitest-pool-workers`. No WIT changes — the
`wasmos:host/http@0.1.0` shape stays sync-declared.

## 4. Option B — External proxy (rejected as primary)

### 4.1 Shape

Route the fetch out through a second Worker (via
[Service Binding][worker-services] to avoid network hop) or a
Durable Object, both of which can await the fetch and return the
buffered response. The wasm side still needs a sync bridge into that
proxy call — which is exactly the problem JSPI solves, so **this
option only makes sense if JSPI is unavailable**. Without JSPI,
"synchronous outbound fetch from wasm" has no solution on Workers.

### 4.2 If we assume JSPI is missing

- **Latency floor.** Service-binding hop is documented as "no network
  traversal" but still adds a full JS event-loop turn plus a fresh
  Worker isolate boot on cold path — ballpark 5–20ms per call even
  intra-account. Real fetches then pay their own RTT on top.
- **Subrequest accounting.** Each proxy call counts as a subrequest
  against the caller *and* the callee ([changelog 2026-02-11][changelog-subreq]).
  With the Feb 2026 lift to 10k/10M this is no longer a hard blocker,
  but doubles the accounting.
- **"No external hop" assumption.** Most `wasmos:runtime/http/fetch`
  callers expect a single outbound request; a proxy hop shows up as
  a mysterious extra subrequest in the Workers analytics. Documenting
  it is possible but leaks the workaround.
- **Still doesn't solve sync-crossing.** The proxy call is *also*
  async at the wasm→JS boundary; without JSPI you'd need SAB (absent)
  or a nested worker (absent) to block on it. So this option
  degenerates to Option C when JSPI is off the table.

Kept in the design space only as the "JSPI-broke-please-help" contingency.

## 5. Option C — Async at the whole-request level (rejected as primary)

### 5.1 Shape

Give up on synchronous `wasmos:host/http/fetch` on Workers entirely.
Instead:

- Mark `fetch` as **async in the WIT** on the `host:js@0.2.0`
  variant (component-model `async func` sugar or a `future<T>`
  return).
- Have jco emit an async binding for that import; the Worker's outer
  `fetch()` handler awaits the wasm call end-to-end.
- adapter-wasm-cm's `HttpGuest` impl becomes async-aware.

### 5.2 Why we reject it

- **WIT surface fragmentation.** ADR-0003 chose a sync-shaped WIT
  precisely so one contract runs on every backend. Adding an async
  variant either bifurcates the WIT (0.1.0 sync vs 0.2.0 async) or
  forces every other host to implement async when they don't need to.
  `docs/workers-caps-phase-b.md` §4 already litigates this for
  workers-caps and rejects the WIT-bump path at **6–8× the JSPI
  effort** across four repos.
- **Component-model async is still moving.** WebAssembly/proposals
  lists Component Model as Phase 1 — the async surface is not stable
  enough to build the primary contract around.
- **wasm-side changes propagate.** adapter-wasm-cm's `HttpGuest`
  would need an async variant, meaning wit-bindgen 0.60 stream/future
  support end-to-end. Already gated in-tree — see
  `docs/adr/ADR-0003-http-as-runtime-capability.md` §Streaming (partial
  landing paragraph) — but that's about response bodies, not the
  primitive call shape.
- **Same JSPI dependency underneath.** jco's *implementation* of an
  async-declared component-model import on a JS host currently uses
  JSPI or asyncify under the hood anyway. If JSPI is present, use it
  directly through Option A. If it isn't, this option doesn't help.

## 6. Recommendation

**Ship Option A (JSPI).** Concretely:

1. Add a JSPI-branch to `wasmos-host-js`'s `wasmos:host/http` factory:
   `installWorkersHttpImpl()` that assumes JSPI and replaces
   `httpFetchUnsupported`.
2. Update `wasmworkers/scripts/prep.mjs` to add `--async-mode jspi
   --async-imports 'wasmos:host/http@0.1.0#fetch'` alongside the
   existing KV markers.
3. Startup probe in `WasmOsWorker.load`: if
   `typeof WebAssembly.Suspending !== 'function'`, log a warning and
   keep the `unsupported` stub — matches the KV Phase A fallback
   pattern.
4. e2e test in `wasmworkers/test/` hitting an `httpbin`-style route
   through the composed component in `vitest-pool-workers`.

Estimated: same 4–6 hours as Phase B slice 1, since the shape is
identical.

**Do not** keep Workers on `unsupported` indefinitely. The tooling
(JSPI in workerd, `--async-mode jspi` in jco, HTTP-fetch-via-JSPI
already merged in jco's preview2-shim) is production-ready as of
Q2 2026; the remaining work is repo-local wiring.

## 7. Follow-up triggers

Revisit this doc if:

- JSPI is regressed in workerd for a sustained release window (the
  Oct 2025 ifdef-out episode was transient; monitor
  [cloudflare/workerd releases][workerd-releases] for another).
- jco declares `--async-mode jspi` non-experimental (the label
  currently blocks calling this stable in
  `docs/wit-alignment.md`-style pinning). Also worth tracking
  [bytecodealliance/jco#1601][jco-1601]-style JSPI bugs in async
  import edge cases as they surface.
- Component-model async advances to a Phase where reshaping the WIT
  to be async-shaped is cheaper than maintaining the JSPI wrapper.
  Currently Phase 1 — unlikely inside a year.
- Streaming HTTP (ADR-0003 §Streaming) becomes required on Workers.
  `stream<u8>` bodies with JSPI need the fix from jco#1601 shipped
  and additional wiring for the async streams API — not blocked but
  not free.

## Sources

- [WebAssembly/proposals — feature phases][wasm-proposals]
- [V8 blog — "WebAssembly JSPI has a new API"][v8-jspi-newapi]
- [State of WebAssembly 2026][state-wasm]
- [cloudflare/workerd#1685 — Get JSPI working][workerd-1685]
- [cloudflare/workerd#3990 — Make JSPI work correctly][workerd-3990]
- [cloudflare/workerd#4028 — Support JSPI in durable objects][workerd-4028]
- [cloudflare/workerd#5267 — ifdef out JSPI-related API usage][workerd-5267]
- [cloudflare/workerd#5333 — Update V8 14.1 -> 14.2][workerd-5333]
- [bytecodealliance/jco#1249 — browser HTTP fetch via JSPI][jco-1249]
- [bytecodealliance/jco#1448 — detect jspi support in nodejs][jco-1448]
- [bytecodealliance/jco#1601 — jspi async import with future/stream param][jco-1601]
- [Cloudflare Changelog — Workers no longer limited to 1000 subrequests (2026-02-11)][changelog-subreq]
- [Cloudflare Workers Service bindings][worker-services]

[wasm-proposals]: https://github.com/WebAssembly/proposals
[v8-jspi-newapi]: https://v8.dev/blog/jspi-newapi
[state-wasm]: https://platform.uno/blog/the-state-of-webassembly-2025-2026/
[workerd-1685]: https://github.com/cloudflare/workerd/pull/1685
[workerd-3990]: https://github.com/cloudflare/workerd/pull/3990
[workerd-4028]: https://github.com/cloudflare/workerd/pull/4028
[workerd-5267]: https://github.com/cloudflare/workerd/pull/5267
[workerd-5333]: https://github.com/cloudflare/workerd/pull/5333
[workerd-releases]: https://github.com/cloudflare/workerd/releases
[jco-1249]: https://github.com/bytecodealliance/jco/pull/1249
[jco-1448]: https://github.com/bytecodealliance/jco/pull/1448
[jco-1601]: https://github.com/bytecodealliance/jco/issues/1601
[changelog-subreq]: https://developers.cloudflare.com/changelog/2026-02-11-subrequests-limit/
[worker-services]: https://developers.cloudflare.com/workers/runtime-apis/bindings/service-bindings/
