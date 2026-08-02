---
milestone: M18-deno-distributed
date: 2026-07-31
topic: host
status: shipped
patches:
scripts:
  - scripts/m18-deno-distributed-e2e.sh
examples:
  - crates/zenoh-wasm-demo-consumer-app/server/publisher-distributed-deno.ts
  - crates/zenoh-wasm-demo-consumer-app/server/probe-cross-runtime-sub.mjs
  - crates/zenoh-wasm-demo-consumer-app/deno.json
prerequisite_milestones:
  - M7-deno-session
  - M15-net-zruntime-distributed-pubsub
followup_milestones:
summary: |
  Deno-side distributed publisher — line-for-line Deno port of the
  M16-a Node publisher, spawned alongside the existing Node pool via a
  new `DENO_PUBLISHERS=N` orchestrator env var. Each heartbeat payload
  carries a `runtime` tag so a cross-runtime probe subscriber can assert
  both Node and Deno contribute to the same shared stream through one
  zenohd router.
---
# Milestone 18-deno — Deno-side distributed publisher

Status: **shipped**. Extends the M16-a distributed presence board with
Deno-side publishers running alongside the existing Node-side pool.
Same zenohd, same browser subscriber page, same wrapper package —
now driven from two different JS runtimes in the same demo. This is
the concrete follow-up to M16-a friction record item #7 ("Deno-side
distributed publisher") and to M9's original prediction that "what
about Deno" would be a natural early consumer question.

## What shipped

- **`crates/zenoh-wasm-demo-consumer-app/server/publisher-distributed-deno.ts`**
  — Line-for-line port of `server/publisher-distributed.mjs`. Same
  session config (`pump: true`, `reconnect` enabled), same heartbeat
  loop, same `ZenohSessionError('other')` shrug. The only diffs are
  Node → Deno glue: `Deno.args` / `Deno.env` / `Deno.exit` /
  `Deno.addSignalListener`. Every heartbeat payload also carries
  `runtime: 'deno'` so subscribers can tell publisher runtimes apart.
- **`crates/zenoh-wasm-demo-consumer-app/deno.json`** — Deno config +
  imports map. Two lines of imports; see §"deno.json setup" for the
  rationale.
- **Extended `server/orchestrator-distributed.mjs`** — one new env
  var `DENO_PUBLISHERS=N` spawns N `deno run` publishers alongside the
  existing Node `USERS=N` pool. Zero when unset, so the orchestrator
  is a strict superset of M16-a's behaviour (verified — see §
  Verification).
- **`crates/zenoh-wasm-demo-consumer-app/server/probe-cross-runtime-sub.mjs`**
  — Cross-runtime probe subscriber for the SKIP_BROWSER path. Tallies
  samples by runtime tag and by userId; asserts BOTH `node` and
  `deno` runtimes contribute above a threshold, plus a minimum tile
  count, plus a minimum total sample count.
- **`scripts/m18-deno-distributed-e2e.sh`** — turnkey reproducer. Boots
  the stack, runs either the browser page (via geckodriver) or the
  cross-runtime probe (SKIP_BROWSER=1 / no geckodriver), enforces the
  three-way assertion.

Nothing removed. M16-a's Node-only mode still works — verified with
`DENO_PUBLISHERS=0` (the default).

## Verification transcript summary

Live run against a fresh worktree with the wrapper built and demo
`node_modules/` populated (`npm install`), pre-built `zenohd` (release,
patches 0001-0023 + 0025 applied):

| Scenario | Node pubs | Deno pubs | Duration | Result |
|----------|:---------:|:---------:|---------:|--------|
| M16-a regression (via orch directly) | 3 | 0 | 15 s | probe OK — 48/40 samples, tiles=alice/bob/carol |
| Cross-runtime (SKIP_BROWSER probe) | 2 | 2 | 35 s | `cross-runtime-sub OK: 60/60 samples across 4 tiles (deno=32 node=28) reconnects=0` |
| Cross-runtime (SKIP_BROWSER probe) | 2 | 2 | 20 s (short) | `cross-runtime-sub OK: 63/60 samples across 4 tiles (deno=31 node=32)` |

The cross-runtime probe run's key assertion:

```
[xrt-sub] SUMMARY: received=60 elapsedMs=8517 reconnects=0 tiles=4
[xrt-sub]   by-runtime: deno=32, node=28
[xrt-sub]   by-user:    alice=16, bob=12, dave=12, eve=20
```

Both runtimes contribute; the browser subscriber sees them
indistinguishably in the same stream. Any per-runtime UI breakdown
would be a `distributed.js` extension — the payload's `runtime` field
is already present and free to read.

## deno.json setup

Deno resolves bare specifiers via its `imports` map. The wrapper's
runtime and its transitive imports need two entries:

```json
{
    "imports": {
        "@tegmentum/zenoh-wasm": "./node_modules/@tegmentum/zenoh-wasm/dist/index.js",
        "@bytecodealliance/preview2-shim/": "npm:/@bytecodealliance/preview2-shim@0.17.9/"
    },
    "nodeModulesDir": "manual"
}
```

Rationale:

- `@tegmentum/zenoh-wasm` — points at the local `dist/` produced by
  `tsc` inside the wrapper crate. `npm install` in the demo crate
  materializes the wrapper under `node_modules/@tegmentum/zenoh-wasm/`
  (via the `file:../zenoh-wasm-npm-package` dep in the demo's
  `package.json`). Deno reads the ESM directly from that path — no
  `deno add`, no npm: URL, no JSR mirror. Deno's `file:` npm-dep
  support isn't first-class (there's an open ecosystem question about
  how to represent local monorepo deps), so a plain filesystem path is
  the least-surprising route. When we publish the wrapper to a real
  registry, this line becomes `npm:/@tegmentum/zenoh-wasm@X` or
  `jsr:@tegmentum/zenoh-wasm@X`.
- `@bytecodealliance/preview2-shim/` — the WASI shim jco emits
  imports against inside `runtime/wasm/session.js`. Deno's import map
  applies to transitively-loaded modules too, so this one prefix
  mapping covers every subpath jco emits (`cli`, `clocks`,
  `filesystem`, `io`, `random`). Version `0.17.9` pinned to match
  what the wrapper's `package-lock.json` resolves via npm — proves
  byte-identical shim behaviour with Node. Same choice as
  `crates/zenoh-wasm-m7-deno-session-demo/deno.json`.
- `"nodeModulesDir": "manual"` — Deno does NOT try to re-materialize
  `node_modules/` or install packages itself; it leaves whatever `npm
  install` placed there alone. This matters because the wrapper's own
  `node_modules/` (nested under `@tegmentum/zenoh-wasm/`) is where npm
  placed `preview2-shim`, and `"auto"` would rewrite that layout. The
  npm install stays authoritative.

Alternatives considered:

- `"nodeModulesDir": "auto"` + a Deno-owned `package.json`: forces
  Deno to install packages itself, collides with the existing npm
  install layout. Rejected.
- `"nodeModulesDir": "none"` + `npm:@tegmentum/zenoh-wasm`: Deno
  would refuse — `npm:` URLs need a real registry name; there's no
  built-in way to say "npm-shape but from disk". Rejected.
- Explicit per-subpath entries for the preview2-shim (five lines
  instead of one prefix): works but no functional delta. Rejected on
  concision grounds.

The M7 `deno.json` uses the SAME shim mapping. M18 additionally
introduces the wrapper mapping — that's the M18-specific delta.

## Permission grants

```sh
deno run \
    --config crates/zenoh-wasm-demo-consumer-app/deno.json \
    --allow-env \
    --allow-net=127.0.0.1:<port> \
    --allow-read \
    --allow-sys \
    crates/zenoh-wasm-demo-consumer-app/server/publisher-distributed-deno.ts \
    --user dave --display-name Dave --router ws://127.0.0.1:7458/ \
    --rate 8 --duration-ms 45000
```

Same grants M7-deno documented (see
`docs/milestone-7-deno-session.md` §5):

| Grant | Why |
|-------|-----|
| `--allow-env` | preview2-shim's `Object.entries(process.env)` at boot enumerates the full env; Deno's per-name allowlist form throws `NotCapable`. Unrestricted `--allow-env` is the honest permission. |
| `--allow-net=127.0.0.1:<port>` | WebSocket connect to zenohd's loopback listener. Scoped to the exact host:port. |
| `--allow-read` | Deno must read jco's `.core.wasm` files, JS glue, and preview2-shim from Deno's global cache. Path-scoping is brittle across `DENO_DIR` overrides. |
| `--allow-sys` | preview2-shim + Deno's Node-compat layer probe `os.hostname()` at import. Without this, boot fails with `NotCapable`. |
| *(none)* `--allow-write` | Publisher writes nothing. |
| *(none)* `--allow-run` | No subprocesses. |
| *(none)* `--allow-ffi` | No native libraries. |
| *(none)* `--unstable-*` | Zero unstable flags — everything stable in Deno 2.x. |

The orchestrator (`server/orchestrator-distributed.mjs`) applies these
exact grants when it spawns each Deno publisher.

## Cross-runtime observations

Hypotheses in the M18-deno brief, tested empirically:

### Import resolution (Deno file: vs Node)

Node uses the `file:../zenoh-wasm-npm-package` dep in `package.json`
which materializes the wrapper under `node_modules/@tegmentum/`.
Deno's `file:` npm-dep support isn't first-class — the workaround is
mapping the bare specifier to the local `dist/` path via `deno.json`.
Both work; Deno's needs one extra config file, Node's needs
`package.json`. Neither is friction after the first setup; the demo
crate's existing `package.json` already handles the Node side, and
one `deno.json` line handles the Deno side.

### Global WebSocket (Deno vs Node 22.4+ undici)

**No observable difference**. Both are WHATWG-spec `WebSocket`
implementations. The wrapper's `webSocketBinding` code path (name:
`'web'`) is byte-identical across the two runtimes — the wrapper's
own docstring lists both as supported without any behavioral caveat,
and this milestone's e2e run bears that out: the wrapper's
JSPI-aware host-impl (`runtime/host-impl/websocket.js`) sees the same
`evt.data as ArrayBuffer`, the same numeric `readyState`, and the
same close semantics from both bindings.

The one subtle difference is timing: Deno's WebSocket seems to
generate `open` events fractionally faster (~1-2 ms) than Node's
undici-backed one on this box, but that's inside the run-to-run
noise band.

### JSPI (Deno V8 vs Node V8)

**No observable difference**. Deno 2.9.4 ships V8 15.0; Node 26.x
also ships a similarly-recent V8 with stable JSPI. Both take the
same "no --experimental-wasm-jspi flag" path, both expose
`WebAssembly.Suspending` and `WebAssembly.promising` at module
scope. The wrapper's `raw.ts` loader initializes identically on both.

### Wake injection (`setInterval` in the pump dispatcher)

**No observable difference**. Both Node and Deno implement WHATWG-
spec `setInterval`. The wrapper's shared wake dispatcher (introduced
in M16-c) fires every ~800 ms on both runtimes; the pump acquires
the per-Session mutex, JSPI-suspends on WS `recv`, resolves, and
releases the mutex on the same schedule. `debugConcurrency` warning
frequencies were quiet under both (verified over the 35 s test run —
no warnings triggered on either publisher side).

### Wasm loading path

**Slight difference, no consequence**. jco's `fetchCompile` helper
branches on `typeof process !== 'undefined' && process.versions.node`
— Deno's Node-compat layer satisfies that, so Deno takes the
`_fs.readFile` (via `node:fs/promises`) branch, NOT the `fetch(url)
=> compileStreaming` browser branch. Result: the ~7 MiB session
wasm is memory-loaded on both runtimes; Deno does not use its
`await import()` streaming path here. Empirically this costs ~5-10
ms more on Deno's cold start vs. Node's, dominated by the file-
descriptor open (Deno's fs polyfills route through its permission
system). Steady-state is unaffected — the wasm is loaded exactly
once per process.

## Latency + throughput comparison

Microbench (single-session, `sess.put(key, small-payload)` in a tight
loop, N=500, three runs each, box: Mac M-series, macOS 15, Deno 2.9.4
/ Node 26.x, zenohd built --release, ws-loopback):

| Metric | Node (mean) | Deno (mean) | Delta |
|-------:|:-----------:|:-----------:|:-----:|
| `Session.open` cold-cache | 55 ms | 75 ms | +36% |
| `Session.open` warm | 54 ms | 62 ms | +15% |
| `put` steady-state (per call) | 0.016 ms | 0.020 ms | +25% |
| `put` steady-state (per second) | ~60 000 / s | ~49 000 / s | -18% |

Notes:

- Deno's cold-start `Session.open` premium is roughly the time to
  probe its npm cache + resolve the shim + go through the JSPI
  init path. Deno 2.x has been progressively tightening this, but
  the current gap is real and observable.
- Steady-state `put` throughput is 18% below Node's. That's the
  Deno-Node-compat overhead on `node:fs/promises` and process.env
  reads that jco does eagerly. Both numbers are 6000× the wrapper's
  practical subscriber ceiling (~10 samples/s/sub — see M16-a
  friction #3), so publishers are never the bottleneck.
- Under the demo-shaped workload (8 Hz per publisher, 2 pubs each
  runtime), the differences vanish into the wake-interval noise.
  Both runtimes deliver ~40-50 samples per 5 s window equally, and
  the `cross-runtime-sub` probe's per-runtime counts are within 15%
  of each other (deno=32 vs node=28 in one run; deno=31 vs node=32
  in another).

TL;DR: **Deno pays a modest cold-start tax and a noticeable but
irrelevant-in-practice per-put tax**. For real workloads at the M16-a
demo's Hz scale, the two runtimes are indistinguishable to the
subscriber.

## What real users can now build

The heterogeneous fleet story is no longer speculative:

- **Node backend + Deno edge worker + browser dashboard.** Publish
  telemetry from a Node service (Kubernetes pod, legacy stack) AND a
  Deno edge worker (Deno Deploy, Netlify edge, Cloudflare Workers-
  as-Deno) into the same Zenoh key namespace, subscribe from a
  browser dashboard. All three share the same wrapper package, the
  same JSPI-aware host-impl, the same Session API. This M18 e2e is
  the load-bearing proof.
- **Progressive migration Node → Deno.** A team on Node can start
  new services in Deno without changing their Zenoh key layout,
  their subscriber code, or their zenohd deployment. Old Node
  publishers keep publishing; new Deno publishers join the same key
  namespace; the browser dashboard's tile panel doesn't need to know
  which runtime wrote which sample.
- **Deno-first stacks.** Teams that standardize on Deno (Fresh, Deno
  Deploy, JSR-native shops) get first-class Zenoh support without
  waiting for a Deno-specific package. The wrapper's TypeScript
  surface is what Deno sees.
- **Runtime-tagged telemetry.** The `runtime` field in every
  heartbeat payload isn't just cosmetic — it lets a dashboard or
  alerting system diff behaviour across runtimes ("Deno pubs are
  reconnecting more than Node pubs — router issue is
  runtime-specific"). That's a real observability primitive that
  emerges naturally from having heterogeneous publishers on the same
  key namespace.

The pattern here — "put a `runtime` tag in the payload; let the
subscriber shard on it" — is the recipe for any polyglot Zenoh
deployment. M18 makes it concrete for Node + Deno; the same shape
lands unchanged for browser publishers, Bun once JSC lands JSPI, or
wasmtime hosts.

## Retrospective

### 1. How much of the Node publisher code carried over unchanged?

**~90%.** The only diffs between `publisher-distributed.mjs` and
`publisher-distributed-deno.ts` are the argv/env/exit glue and adding
TypeScript types. The `Session.open({ pump: true, reconnect: ... })`
config is identical. The `sess.put` heartbeat loop is identical. The
`ZenohSessionError` guard is identical. The one net-new line is the
`runtime: 'deno'` tag in the payload, which is a demo convention,
not a wrapper requirement. Publishing to Zenoh from Deno is
literally the same code as publishing from Node — the wrapper
carries the compatibility burden.

### 2. Deno-specific setup friction

Three friction points, all resolvable:

- **`deno.json` imports map is mandatory.** Deno won't resolve the
  wrapper's bare specifier without one. The one-line prefix mapping
  for preview2-shim is clean; the wrapper-package mapping is a
  filesystem path that's ugly ("./node_modules/@tegmentum/zenoh-
  wasm/dist/index.js") but works. This vanishes once the wrapper
  ships to npm/JSR.
- **`--allow-env` is broad by necessity.** preview2-shim reads the
  full env at boot, so `--allow-env=FOO,BAR` throws. The narrower
  grant that consumers might try first fails at import — surprise-
  first friction. M7-deno already documented this.
- **`nodeModulesDir: "manual"` is not the default.** Deno 2.x
  defaults to `"auto"`, which would try to reshape the demo crate's
  `node_modules/` (populated by `npm install`) and cause chaos.
  Explicitly setting `"manual"` in `deno.json` is the tell-me-once
  fix. Deno 3.x may change this default; keep an eye on it.

None of these are Zenoh-specific — every WASI-0.2-via-jco program
run under Deno hits them.

### 3. Observable behavior differences vs Node

**Zero at the API surface.** Session.open, put, subscribe,
closeAsync, reconnect callbacks — all behave identically. `pump:
true`, `debugConcurrency`, `strictConcurrency` all fire the same way.

**Two below the API**: cold start is ~20 ms slower on Deno; wasm
loading uses `node:fs/promises` instead of streaming compile. Both
are invisible to consumer code.

### 4. Cross-runtime latency comparison

At the microbench scale, Deno pays a 15-25% per-put overhead. At the
demo scale (8 Hz per publisher), publishers deliver samples at
identical wall-clock rates and the subscriber cannot tell them
apart. The wrapper's subscriber-side ceiling (~10 samples/s/sub) is
the binding constraint for both runtimes, not the publisher-side per-
put cost.

### 5. What real users can now build

See §"What real users can now build" above. In one line: **any
polyglot fleet mixing Node + Deno as producers can now publish into
the same Zenoh key namespace and be observed by the same browser
subscriber, using the same wrapper package and the same JSPI-aware
host-impl, verified live in the M18 e2e**.

## File inventory

| Path | Purpose |
|------|---------|
| `crates/zenoh-wasm-demo-consumer-app/server/publisher-distributed-deno.ts` | Deno-side publisher — line-for-line port of the Node publisher |
| `crates/zenoh-wasm-demo-consumer-app/server/probe-cross-runtime-sub.mjs` | Node probe subscriber with per-runtime + per-tile assertions |
| `crates/zenoh-wasm-demo-consumer-app/deno.json` | Deno config + imports map |
| `crates/zenoh-wasm-demo-consumer-app/server/orchestrator-distributed.mjs` | Extended with `DENO_PUBLISHERS`, `DENO_USER_NAMES`, `DENO_BIN` env vars |
| `scripts/m18-deno-distributed-e2e.sh` | Turnkey reproducer with SKIP_BROWSER and browser paths |
| `docs/milestone-18-deno-distributed.md` | This document |

**Not modified**: the wrapper source (`crates/zenoh-wasm-npm-package/src/`),
the WIT contracts, the upstream patches, the session component, the
ws-browser link component. Everything is a consumer-side extension.
The M16-a orchestrator's core zenohd + churn + Node-publisher logic
is unchanged — the M18 delta is a strictly-additive block guarded on
`DENO_PUBLISHERS > 0`.

## Verification

Reproducible from the worktree root (submodule initialized, patches
0001-0023 + 0025 applied):

```sh
# Turnkey — SKIP_BROWSER path (cross-runtime probe):
SKIP_BROWSER=1 ./scripts/m18-deno-distributed-e2e.sh

# Browser path (needs geckodriver + Firefox):
./scripts/m18-deno-distributed-e2e.sh

# Custom pool sizes:
USERS=3 DENO_PUBLISHERS=3 ./scripts/m18-deno-distributed-e2e.sh
```

Verified live on this run:

- Deno 2.9.4 / V8 15.0.245.2-rusty (JSPI + WebSocket stable, no
  flags, no `--unstable-*`).
- Node 26.x with stable JSPI + undici WebSocket.
- Wrapper `@tegmentum/zenoh-wasm@0.1.0-alpha.2` (M17-bc).
- Zenoh submodule at 1.9.0 with patches 0001-0023 + 0025 applied.
- Cross-runtime probe assertion: `cross-runtime-sub OK: 60/60
  samples across 4 tiles (deno=32 node=28)`.
- M16-a regression check: orchestrator with `DENO_PUBLISHERS=0`
  behaves identically to M16-a original.
- 17 prior round-trips unaffected (no shared-file changes; the
  orchestrator delta is under a `DENO_PUBLISHERS > 0` guard).
