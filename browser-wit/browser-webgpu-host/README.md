# browser-webgpu-host

Standalone [wasmtime](https://github.com/bytecodealliance/wasmtime)
host that provides the `browser:webgpu@0.8.0` interfaces defined in
[`../webgpu.wit`](../webgpu.wit), backed by native GPU adapters
through the [`wgpu`](https://github.com/gfx-rs/wgpu) crate.

Purpose: give WebAssembly components that were compiled against
`browser:webgpu@0.8.0` a way to run outside a browser — on native
Linux/macOS/Windows via wasmtime + wgpu — with the *same* WIT
contract they satisfy in the browser lane. That symmetry is what
makes the WIT surface a portable one: a component authored once
runs unchanged against either host.

## Status

Scaffold — the crate compiles, the wit-bindgen macro expands, the
resource handle table maps to `wgpu` handles, and every WIT method
has a stub. **No method is implemented yet.** Per-method
implementation lands in a follow-up milestone.

## Layout

```
browser-webgpu-host/
├── Cargo.toml
├── README.md
├── TOOLCHAIN.md          Pinned toolchain versions + rationale
├── src/
│   ├── lib.rs            Public API — HostState, run() entry
│   ├── main.rs           Standalone binary — wasi:cli/run consumer
│   ├── bindings.rs       wasmtime::component::bindgen! expansion
│   ├── handle_table.rs   wgpu Instance/Adapter/Device/… table
│   └── impls/            Per-interface host trait implementations
│       └── mod.rs
└── tests/
    └── smoke.rs
```

## Sibling references

- WIT contract: [`../webgpu.wit`](../webgpu.wit) —
  `browser:webgpu@0.8.0`
- Sibling browser-lane implementation (JS): the cognition project
  ships a hand-written JS satisfier of the same WIT against the
  browser's own WebGPU. This crate is the *native* counterpart of
  that satisfier — different backend, identical contract.
- `wgpu` API docs: <https://docs.rs/wgpu/26.0.1>

## Build

```sh
cargo build -p browser-webgpu-host
```

## Run

```sh
cargo run -p browser-webgpu-host -- <path/to/component.wasm>
```

## Bench-profiling / warm-cache mode (`--repeat N`)

The standalone binary supports a `--repeat N` flag that invokes the
guest's `wasi:cli/run.run()` export `N` times in one host process,
caching the setup pool that is otherwise paid per subprocess:

- **Cached across iterations** — `Engine`, `Component` (parsed once
  from disk), `Linker` (WASI + browser:webgpu wiring). These are
  process-immutable after construction; there is no correctness
  reason to rebuild them per invocation.
- **Fresh per iteration** — `Store`, `HostState` (which owns the
  `wgpu::Instance` and the WASI resource table), `Instance` (via
  `sync::Command::instantiate`). Keeping these fresh preserves
  per-invocation isolation semantics — no state leaks between guest
  calls, same shape a subprocess-per-invocation caller sees.

When `--repeat > 1`, the host emits `TIMING:` lines on stderr for
per-phase measurement (the guest's stdout is untouched so existing
bench scripts that grep `INFERENCE_MS=` keep working):

```
TIMING: phase=component_from_file ms=<f>       # once
TIMING: phase=linker_setup ms=<f>              # once
TIMING: iter=<i> state_ms=<f> instantiate_ms=<f> run_ms=<f> iter_wall_ms=<f>
```

### Measured cost breakdown — MobileNetV2 through the ORT-wasm chain

Reference workload from cognition's M17 lane
(`~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`,
21 MB component, 14 MB `.ort` model, 25-kernel browser-webgpu EP).
Measured 2026-08-09 on arm64-apple-darwin, wasmtime 47.0.2, wgpu
26.0.1, Metal backend:

| Phase | Cost | Amortization |
|---|---:|---|
| `Component::from_file` (21 MB parse+validate) | ~620 ms | once per process |
| `Linker::new + add_to_linker` | 0.12 ms | once per process |
| `Store::new + HostState::new` | 0.05-0.09 ms | per iteration |
| `Command::instantiate` (fresh Instance) | 0.12-0.17 ms | per iteration |
| Guest `wasi:cli/run.run()` body (dominant) | 258-279 ms | per iteration |

Naive subprocess-per-invocation wall (existing bench): **1037 ms
median**. Warm `--repeat` iter wall (steady state): **264 ms median**.
Ratio: **3.93× faster** for multi-inference user stories.

The wasmtime component-model per-invocation cost is ~0.3 ms — three
orders of magnitude below Session.Run — so the 264 ms warm residual
is 99.9 % guest work (Session.Run itself + per-invocation ORT env /
wgpu device init inside the fresh `HostState`). Further gains would
require the guest driver to hold its ORT session alive across
`run()` calls; see cognition's `docs/perf-ort-vs-tvm.md` for the
full workload-level treatment.

## Cold-start mitigation: `--cache-dir PATH`

`Component::from_file` on a 15-25 MB composed inference wasm parses
+ validates the whole component and cranelift-compiles every core
module inside it. That cost sits between ~613 ms (quiet load-avg)
and ~940 ms (heavy load-avg) on arm64-apple-darwin, and it is paid
once per subprocess — so a subprocess-per-invocation bench pays it
on every iteration, no matter how many `--repeat`s the second and
subsequent processes cache internally.

wasmtime 47 ships a built-in content-addressed code cache. When the
caller opts in, `Component::from_file` transparently becomes a
`load_code_bytes` + deserialize on a cache hit — the cranelift
compile is skipped entirely. Enable it in either of two ways:

```sh
# Explicit path
browser-webgpu-host --cache-dir /tmp/bwh-cache <wasm> ...

# wasmtime's project-dirs default (~/Library/Caches/... on macOS,
# ~/.cache/... on Linux)
browser-webgpu-host --cache-dir default <wasm> ...

# Env-var equivalent — flag wins if both set
BROWSER_WEBGPU_HOST_CACHE_DIR=/tmp/bwh-cache browser-webgpu-host <wasm> ...
BROWSER_WEBGPU_HOST_CACHE_DIR=default          browser-webgpu-host <wasm> ...

# Empty env value = disabled (shell scripts can conditionally
# disable without `unset`ing).
BROWSER_WEBGPU_HOST_CACHE_DIR= browser-webgpu-host <wasm> ...
```

Off by default; leaving the flag / env unset preserves byte-for-byte
the pre-mitigation behavior.

### Measured impact — 15 MB ORT-wasm component, arm64-apple-darwin

```
TIMING: phase=component_from_file ms=887.083   # baseline (no cache)
TIMING: phase=component_from_file ms=1001.251  # cold: parse + compile + serialize to cache
TIMING: phase=component_from_file ms=64.143    # warm: cache hit -> deserialize
TIMING: phase=component_from_file ms=65.111    # warm sanity
```

**13.8x speedup on cache hit** (887 -> 64 ms). Load-avg was elevated
(~11-19) during this measurement; under the quiet load-avg that
gives the ~613 ms baseline documented above, the warm-cache number
lands proportionally at ~40-50 ms.

### Cache invalidation

The cache key is wasmtime's own `HashedEngineCompileEnv`: it
includes the SHA of the input wasm plus a hash of every wasmtime
compile setting (Cranelift opt level, feature flags, target ISA,
wasmtime version string). A wasmtime upgrade, a `Config` change, or
any change to the wasm bytes therefore invalidates entries
automatically — there is no path where a stale artifact compiled
by an older wasmtime silently reloads. See `wasmtime` source
`src/compile/runtime.rs` for the exact hashing surface.

### When to use

- **Repeated bench iterations in cold-subprocess mode** — biggest
  win. Point the flag at a temp directory that persists across the
  bench script's iteration loop; iter 2..N run with a warm cache.
- **Interactive dev loops** — pointing `--cache-dir default` at
  wasmtime's project-dirs location makes every re-run reuse the
  cache automatically, so long as the wasm hasn't changed.
- **CI regression benches** — do NOT enable when the intent is to
  measure the cold parse/compile cost; the cache would defeat the
  measurement.

The binary loads a wasm component that imports
`browser:webgpu/gpu@0.8.0` (typically composed alongside a
`wasi:cli/run` export), constructs a wgpu-backed host, links the
imports, and runs it to completion.

## Async model

`browser:webgpu@0.8.0` declares every function synchronous —
`future<T>` return types are avoided by design so the same WIT
surface can be satisfied by both a browser and a native host
without splitting the guest ABI. Underneath the synchronous
signature, however, four WebGPU operations are inherently
asynchronous: `request-adapter`, `request-device`,
`on-submitted-work-done`, and `map-async`. This host reconciles
those two facts with a **block-on-completion** model on the host
side.

**Choice.** Every call that would return a `Promise` in the
JavaScript WebGPU API runs to completion synchronously on the
caller thread before the host returns. Implementation shape:

- `request-adapter` / `request-device`: `pollster::block_on(...)`
  around `wgpu::Instance::request_adapter` and
  `wgpu::Adapter::request_device`. These futures complete in a
  bounded time on any live wgpu backend.
- `on-submitted-work-done`: `queue.on_submitted_work_done(cb)` is
  fired-and-driven via `device.poll(PollType::Wait)`; the host
  parks on the callback and returns `success` once wgpu signals.
- `map-async`: `buffer.slice(..).map_async(mode, cb)` is paired
  with an `mpsc::channel`; the host calls
  `instance.poll_all(true)` to drive the device queue, then
  `rx.recv()` to block until the callback fires. Same shape as
  the compute smoke test in `tests/compute_smoke.rs`.

**Why this works for the standalone host.** wasmtime hosts a
wasm component in a native thread the host controls; blocking
that thread on a wgpu future is invisible to the guest — from
inside the wasm, the WIT call is a plain sync function that
takes a while. There is no cooperative scheduler to starve. The
JSPI-suspend browser lane is the mirror image of this: JS awaits
the same underlying `Promise` and unwinds the wasm stack via
JSPI, so from the guest's point of view *both* lanes look
identical (a sync WIT call that eventually returns).

**Why this decision was safe.** The choice was locked in at
M15.5 (see `docs/milestone-15-api-mapping.md §5.5` in the
cognition repo) and the M18.5 compute-path implementation
confirmed the wgpu API surface actually supports it — the
compute smoke test round-trips a real GPU submission using
exactly this pattern.

**Follow-up (not needed today).** If a future wgpu backend
starts requiring futures that cannot complete without the host
also driving a real event loop (unlikely on native but possible
on some browser-adjacent backends), the escape hatch is to
switch this host to `wasmtime::Config::async_support(true)`,
regenerate the WIT with `future<T>` return types on the four
async operations, and adopt an async runtime (tokio) for the
host trait bodies. That change would break WIT compatibility
with the browser lane, so it is a last resort — the browser
lane's JSPI approach lets the sync-typed WIT keep working
against real async GPU work today.
