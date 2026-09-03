# bench/

Throughput and latency comparison across the three ways to serve
`wasmos-app-axum.wasm`:

| Server                | What it does                                                     |
| --------------------- | ---------------------------------------------------------------- |
| `wasmtime serve`      | Reference host from the wasmtime project.                        |
| `wasmos http serve`   | Fresh `wasmtime::Store` per request. No cross-request state.     |
| `wasmos http gateway` | Warm `wasmtime::Store` per session. Cookie/`X-Session-Id`-keyed. |

Two workloads:

- **`/hello`** — stateless. Isolates raw request-dispatch cost.
- **`/counter`** — reads/writes a per-instance static counter. All requests
  send the same `Cookie: wasmos_session=bench`, so the **gateway** lane
  routes them into a single warm store while the **serve** and **wasmtime**
  lanes start fresh every request. This is where session dispatch pays off.

## Running

Prerequisites — the script fails fast if these are missing:

```
cargo build --release -p wasmos-cli
cargo build --release --target wasm32-wasip2 -p wasmos-app-axum
```

Then:

```
node bench/bench.mjs
```

No npm install, no dependencies. Only built-in Node modules are used.

### Load generator

`bench.mjs` tries `wrk`, `oha`, `hey`, and `bombardier` in that order and
uses the first one it finds. If none are installed it falls back to a
built-in Node driver that fires N concurrent keep-alive workers for a
fixed duration and computes percentiles from every observed latency
sample.

The report footer prints which generator was used.

### `wasmtime` is optional

If `wasmtime` is not on `PATH`, its lane is skipped with a note in the
report footer — the wasmos lanes still run.

## Tuning knobs (env vars)

| Var                    | Default | Meaning                             |
| ---------------------- | ------- | ----------------------------------- |
| `BENCH_DURATION_MS`    | 10000   | Steady-state duration per workload. |
| `BENCH_WARMUP`         | 200     | Warmup requests per workload.       |
| `BENCH_HELLO_C`        | 50      | Concurrency for `/hello`.           |
| `BENCH_COUNTER_C`      | 20      | Concurrency for `/counter`.         |

## What the numbers mean

- **rps** — successful responses per second (2xx/3xx).
- **p50 / p95 / p99** — request latency percentiles in **milliseconds**,
  measured from just before `.request()` write to just after `end`.
  Percentiles are computed from the driver's own samples in the Node lane,
  and from the load generator's own histogram in the `wrk`/`oha`/`hey`/
  `bombardier` lanes.

### Reading the table

- `/hello` isolates the per-request overhead. `wasmtime serve` and
  `wasmos http serve` should be close; both build a fresh store per
  request. `wasmos http gateway` should win because it reuses one store
  across the whole benchmark.
- `/counter` is where the design point of `gateway` shows up. Because all
  requests share one cookie, the gateway maps them to one warm store and
  the counter accumulates — no re-instantiation cost. The `serve` lanes
  can't hold that state, so every request pays the store-build tax again.

If the two workloads look identical across all three servers, something
is wrong — most likely the cookie isn't reaching the gateway, or one lane
picked up a stale port.

## Caveats

- Numbers are noisy on a laptop. Close other CPU-heavy work, run twice,
  eyeball the delta.
- Percentile granularity in the Node driver is bounded by sample count;
  for very short durations `p99` can jitter. Raise `BENCH_DURATION_MS`.
- `hey` does not print total request count in its default output, so the
  `total` field is `NaN` when `hey` is the generator. RPS and percentiles
  are unaffected.
- All lanes are bound to `127.0.0.1` on ephemeral ports the script picks
  itself, so runs don't collide.
