# wasmos-runtime

A layered runtime-management story for WebAssembly components.

- **`tegmentum:runtime@0.1.0`** — portable, backend-agnostic runtime API. The **runtime layer** targets this (see Layer Roles below).
- **`tegmentum:admission@0.1.0`** — guest-exported admission decision contract. The **admission controller** exports this. Pure policy; no ability to instantiate.
- **`host:wasmtime@0.10.0`** — wasmtime-specific driver. 22 interfaces backed by wasmtime 46.0.1. The current-and-only backend.
- **`host:bootstrap@0.1.0`** + **`host:caps@0.1.0`** — handoff + cap-taxonomy surfaces the native embedder provides.
- **`host:control-plane@0.1.0`** — actor-shaped guest-export contract (`lifecycle` + `inspect`).
- **`adapter-wasmtime.wasm`** — signed WASM adapter. Imports `host:wasmtime`; exports `tegmentum:runtime`. Rust source, ~66K compiled.

Composition works today: `wac plug adapter-wasmtime.wasm portable-control-plane.wasm -o composed.wasm`. Composed component runs on the CLI with `--cap component`.

## The pitch

Every WASM-embedding product has a **control plane**: the code that
decides which guest to load, what capabilities to grant it, when to
interrupt it, how much memory + fuel it gets. Today that control plane
is Rust (or C++, or Go) code linked into a native binary — bespoke per
product, versioned with the binary, hard to audit as a policy artifact.

`tegmentum:runtime` is a portable, backend-agnostic runtime API for
control planes. `host:wasmtime` is the backend driver interface that
sits beneath it. Both are versioned WIT contracts. The control plane
targets `tegmentum:runtime`; the adapter translates.

Same shape, two form factors:

**Form 1 — Rust library.** Consumers link `wasmos-runtime` and drive
wasmtime through the same capability primitives every other consumer
uses. Standardized `caps::wasi_p2()` / `caps::gc()` / `add_to_linker()`
across projects; one vocabulary, one test surface, one audit target.
This is where adoption starts and where most consumers stay.

**Form 2 — WASM control plane.** The same policy code, compiled to a
WASM component, running under a tiny native embedder. The control
plane's identity is now `blake3(control-plane.wasm)` — a signed,
versioned, independently deployable policy artifact. Same host:wasmtime
imports as the Rust case; different runtime host.

Both are real. Form 1 is what WebMachine's `webmachine-execd` uses
today. Form 2 is where you go when policy auditability, cross-project
reuse, or separating "policy release" from "native binary release"
starts to matter.

## Five packages, three layers

The full picture is FIVE WIT packages arranged in three layers. Each
package has its own job, direction, and version cadence:

**Frontend (portable):**
| Package | Purpose | Direction | Lifecycle |
|---|---|---|---|
| `tegmentum:runtime` | Portable runtime API — create runtime, load component, instantiate with caps, invoke | Adapter → Control plane | Stable — this is the product-facing contract |

**Handoff + control (backend-agnostic):**
| Package | Purpose | Direction | Lifecycle |
|---|---|---|---|
| `host:bootstrap` | One-shot startup handoff (artifacts + args) | Host → Guest imports | Stable — growth here is a smell |
| `host:caps` | Cap taxonomy query (granted / has / require) | Host → Guest imports | Slow — evolves with the cap taxonomy |
| `host:control-plane` | Actor-style exports (lifecycle + inspect) | Guest → Host exports | Slow — the actor contract is what stays put |

**Backend (wasmtime-specific):**
| Package | Purpose | Direction | Lifecycle |
|---|---|---|---|
| `host:wasmtime` | Runtime driver — 22 interfaces mirroring wasmtime primitives | Host → Adapter imports | Evolves as wasmtime does |

Control planes should target `tegmentum:runtime`. `host:wasmtime` is
the driver interface; consume it directly only when you need
wasmtime-specific primitives (specific fuel semantics, cranelift
settings) that don't have portable analogues.

The split is deliberate. A change to the wasmtime runtime surface
doesn't force a bump on the handoff contract. A new query on the cap
interface doesn't touch the control-plane's export shape. Consumers
pin each package independently.

## The three-layer composition

The reference stack shipped in this repo:

```
guest-demo-portable.wasm  (19K)  ← imports only tegmentum:runtime
        │
        │ wac plug composes with
        ▼
adapter-wasmtime.wasm     (66K)  ← exports tegmentum:runtime,
        │                          imports host:wasmtime
        │
        │ native embedder satisfies host:wasmtime via
        ▼
wasmos-runtime         (Rust) ← the driver library
        │
        ▼
native wasmtime           (46.0.1)
```

Try it end-to-end:

```bash
# Build all three artifacts.
cargo build --release -p wasmtime-cli
(cd crates/adapter-wasmtime        && cargo component build --release)
(cd examples/guest-demo-portable   && cargo component build --release)

# Compose portable guest + wasmtime adapter.
cd target/wasm32-unknown-unknown/release
wac plug --plug adapter_wasmtime.wasm guest_demo_portable.wasm \
         -o portable_composed.wasm

# Run — same CLI, same host:wasmtime backend, one --cap grant.
../../../target/debug/wasmtime-cli --cap component portable_composed.wasm
# → run() -> s32 = 42
```

The portable guest has ZERO wasmtime references in its type graph. Swap
`adapter_wasmtime.wasm` for a hypothetical `adapter_wamr.wasm` and the
same guest runs unchanged.

## Backends

`tegmentum:runtime` is backend-neutral by design. This repo ships one
backend today; more can plug in without touching the portable API.

| Backend | Status | Import surface |
|---|---|---|
| **wasmtime** | Shipped in this repo | `host:wasmtime` |
| WAMR | Future | `host:wamr` (not yet defined) |
| WasmEdge | Future | `host:wasmedge` (not yet defined) |
| Browser Web Worker | Future | `host:browser-worker` (not yet defined) |
| Firecracker | Future | `host:firecracker` (not yet defined) |

Each backend ships:
1. A `host:<backend>` WIT — the driver interface for that runtime.
2. An `adapter-<backend>.wasm` — Rust source compiled to a WASM
   component that translates `tegmentum:runtime` calls to
   `host:<backend>` calls.

Multiple adapters per backend are legitimate — e.g., a `strict` variant
that vetoes certain cap combos, or an `audit` variant that logs every
call. Content-addressed by `blake3(adapter.wasm)`; swappable at deploy
time.

### Why host:wasmtime stays monolithic (design note)

A tempting refactor is to extract a "portable core" from `host:wasmtime`
— the engine/store/module/instance/linker/component/gc-heap interfaces
that LOOK backend-neutral — and move them to a shared `runtime:core`
package that every backend imports. **Don't.**

The concepts look portable at the surface but bake in wasmtime's
ontology at the substrate:

- **`engine` / `store`** — the ownership + isolation model is
  wasmtime's specific choice. Browser Realms aren't quite Stores.
  Actor-model runtimes don't have Stores at all.
- **`module` / `instance`** — wasmtime's two-step compile-then-
  instantiate. WAMR loads-and-instantiates in one call. A single-step
  runtime forced through this shape has to fake an intermediate.
- **`linker`** — wasmtime's import-resolution abstraction. Not
  universal — static-linking flavors and JS Realm imports use
  different mechanisms.
- **`component`** — assumes component-model support. wasmi and most
  minimal embeddings don't have it.
- **`gc-heap`** — assumes wasm-gc. Most non-wasmtime backends don't
  ship it yet.
- **Value types** — even `types.val-type` bakes in a specific subset
  of the WASM spec; a hardware WASM accelerator without floats
  finds `f32`/`f64` awkward.

If we extracted these as "core," every future backend would either
have to fake wasmtime's shape (imposed complexity) or reject the
"core" interface (making it not-core after all).

The right abstraction is the FRONTEND (`tegmentum:runtime`), not a
shared driver interface. Adapters translate between the portable
frontend and each backend's ACTUAL shape. `host:wasmtime` stays
wasmtime-shaped end-to-end; `host:wamr` will be WAMR-shaped end-to-end;
consistency of interpretation happens at the adapter layer, not the
driver layer.

Growth within `host:wasmtime` — new wasmtime features, new
capabilities — stays inside `host:wasmtime`. It won't get spread
across multiple packages in the name of "future portability."

## Two guest shapes

Guests target one of two worlds depending on their operating mode:

**Batch (`world runtime-host`)** — component runs `wasi:cli/run.run`
once and exits. No ongoing interaction with the embedder. This is the
simple case; use it when the control plane is a one-shot processor.

**Actor (`world control-plane-actor`)** — component exports
`lifecycle` (`init` / `handle` / `shutdown`) plus optionally
`inspect`. The embedder calls `init`, dispatches messages to
`handle`, and can call `inspect` endpoints during the actor's
lifetime. Same imports as batch mode; different exports.

Try it:

```bash
# Batch mode — the guest-demo component computes 20+22 and exits.
wasmtime-cli target/wasm32-unknown-unknown/release/guest_demo.wasm

# Actor mode — deliver messages to the reference actor guest.
wasmtime-cli --actor \
  --message "hello" \
  --message "world" \
  --inspect \
  target/wasm32-unknown-unknown/release/guest_demo_actor.wasm
```

## Use cases

The control-plane pattern applies anywhere a native binary embeds
wasmtime to run untrusted or plugin-supplied WASM. Some concrete
shapes:

**Machine / cell orchestrators.** WebMachine's `webmachine-execd` is
the reference: a daemon that reads content-addressed machine specs and
runs each machine as a wasmtime cell with the capabilities its spec
admitted. `apply_profile(CapabilityProfile)` maps declared caps →
`caps::*` grants. Same shape works for K8s WASM runtime classes
(SpinKube, wasmCloud), serverless platforms, and Firecracker-style
sandbox alternatives.

**Database extension loaders.** DuckDB / SQLite / Postgres WASM
extension platforms (ducklink, sqlink, PGRX-lite) load user-supplied
extension components. The extension's own contract is domain-specific
(the `sqlite-extension` WIT, `duckdb-extension` WIT). The LOADER
enforcing per-extension capability scopes is what host:wasmtime is
for — one control plane, uniform policy, could serve multiple domain
contracts.

**Version-manager bootstrappers.** WVM (wasmtime version manager) and
WSVM (wasi-sdk manager) run their own logic as WASM components under a
dlopened wasmtime. Today they subprocess-spawn `wasmtime run app.wasm`;
tomorrow the bootstrapper embeds `wasmos-runtime` linked against a
separately-distributed wasmtime dylib, and instantiation is
in-process.

**Coding agent sandboxes.** LLM agents generating and running code
(Claude Code, Cursor Agent, E2B, Cline). Docker is heavy; Python
subprocesses are unsandboxed; QuickJS is too weak. WASM with per-
snippet fuel + memory + WASI caps gives deterministic replay (bug
reproduction!) and single-digit-ms cold start. Agent's tool executor
IS the control plane.

**Notebook cell schedulers.** Marimo / Jupyter / Deepnote. Each cell
gets its own capability profile ("this cell can read dataset X but
not the network"). The scheduler enforcing that IS the control plane.

**Policy engines** (OPA, Cedar, Kyverno). Policies compiled to WASM;
each policy runs with restricted read-scope over the input. The policy
runner is the control plane.

**CI/CD step runners** (Dagger, Nixery-style pipelines). Each step is
a WASM component with declared caps. The pipeline scheduler enforcing
those caps IS the control plane.

**Figma-style plugin platforms.** Design tool plugins as WASM
components with typed, versioned host surfaces. The plugin host IS
the control plane.

The common shape: **the native embedder shrinks to trivial (create
wasmtime + hand it the control plane), and everything policy-shaped
lives in one auditable place.**

## Quick start

Build the CLI and run a component:

```bash
cargo build --release -p wasmtime-cli

# A guest that computes 20 + 22 in an inner wasmtime and returns 42.
./target/release/wasmtime-cli target/wasm32-unknown-unknown/release/guest_demo.wasm
# → run() -> u32 = 42
```

The `guest-demo/` crate is a `cargo component build` example. Its
`src/lib.rs` is 40 lines and shows the whole "compile a WAT module,
instantiate it, call an export" flow through the WIT surface.

## The capability model

Nothing is granted by default beyond what the guest needs to compile
and run a pure-computational core-wasm module. Every richer capability
(WASI, nested components, disk cache, host logger, wasm-gc, threads)
must be opted in.

```bash
# Bootstrap only — types, trap, config, engine, store, module, module-wat,
# refs, instance, linker.
wasmtime-cli guest.wasm

# Grant preview-2 WASI and let the guest read a directory:
wasmtime-cli --cap wasi-p2 --preopen /tmp/data=/data --inherit-stdio guest.wasm

# Grant everything (equivalent to native trust):
wasmtime-cli --full-trust guest.wasm
```

Individual caps: `wasi`, `component`, `cache`, `logging`, `compiler`,
`profiling`, `debug`, `gc`, `threads`, `wasi-p2`, `wasi-p2-pure`,
`module-compile`. `wasi-p2-pure` is preview-2 without filesystem or
sockets.

Native embedders map these onto Rust:

```rust
use wasmos_runtime::{HostState, add_to_linker, caps};

let mut linker: Linker<HostState> = Linker::new(&engine);
add_to_linker(&mut linker, |s| s)?;      // bootstrap
caps::wasi_p2(&mut linker)?;              // grant one
caps::gc(&mut linker, |s| s)?;            // grant another
// ... instantiate + call as usual.
```

## Interfaces

Twenty-two, grouped by role:

| Group | Interfaces |
|---|---|
| Values & errors | `types` (val-type / mutability / error), `refs` (val + wasm-func + extern-ref + any-ref), `trap` (trap codes + backtrace frames) |
| Engine & config | `config`, `engine`, `store` |
| Modules | `module`, `module-compile`, `module-wat` |
| Execution | `instance`, `linker`, `interrupt` (epoch + fuel yield) |
| Components | `component` (nested component-model runtime) |
| WASI | `wasi` (preview-1 ctx builder; preview-2 is a native-embedder cap) |
| Extras | `cache`, `logging`, `compiler`, `profiling`, `debug` |
| Wasm-GC | `gc` (config toggles + collector), `gc-heap` (struct-ref + array-ref allocation) |
| Threads | `threads` (shared memory) |

## Concurrency

The host state is `Send`. An embedder wanting to run many guests
concurrently can use `#[tokio::main(flavor = "multi_thread")]`, share
one `Engine` + one compiled `Component` across workers, and give each
worker its own `Store<HostState>` + `Linker`. The `refs`, `component`,
`linker`, and `instance` interfaces are async on the host side —
`func.call`, `linker.instantiate`, `instance.instantiate` all yield
through `.await`, so a fuel-yielding guest suspends its worker cleanly
rather than blocking the whole scheduler.

See `tests/phase1.rs::phase12_2_multi_thread_concurrent_stores` for the
worked example: 8 concurrent stores on 4 workers.

## Layer roles

Three distinct roles in the composed stack. Different capability
profiles, different trust levels, different WIT contracts. Rooted in
the observation that a module doesn't usually see its controlling
mechanism — moving that mechanism from native code to WASM doesn't
change the shape.

| Role | Imports | Exports | Trust |
|---|---|---|---|
| **Workload** | Whatever it needs to do its job | Its own domain API | Untrusted (or whatever the deployment says) |
| **Runtime layer** | `tegmentum:runtime` | Delegated by executor | Trusted with instantiation |
| **Admission controller** | Nothing runtime-related | `tegmentum:admission` | Trusted with policy, NOT with instantiation |

**Workload**: the thing being run. Just a WASM component. Doesn't see
the runtime primitives. Its cap set is decided upstream and enforced
by the executor.

**Runtime layer**: the thing that actually runs workloads. Has
`tegmentum:runtime` (or equivalent). Analogue of native code that
calls `wasmtime::*` today. When it's a WASM component (not native), it
runs as a guest to the layer above, but plays the host role for its
workloads. `guest-demo-portable-run` in this repo is an example — it
imports `tegmentum:runtime/run` + `host:bootstrap`, uses bootstrap to
FETCH its workload by name, then hands the bytes to `run.exec`. The
runtime layer never embeds workload code in its own binary.

**Workload separation.** In the demo, the workload lives in
`examples/guest-demo-portable-run/workload.wasm` — a physically separate
content-addressed artifact fed to the runtime layer via
`--artifact workload=…`. The runtime layer's audit doesn't have to
cover the workload's code; the workload's audit doesn't have to cover
the runtime layer's. Composition wires them; admission (upstream)
governs whether they should run together.

**Admission controller**: pure policy. Receives workload requests,
returns allow/deny decisions with cap narrowing. Cannot instantiate
anything itself — it doesn't import `tegmentum:runtime`. This is what
`guest-demo-admission` demonstrates.

### Why admission and runtime are separate

If the admission controller COULD instantiate workloads directly, it'd
be a runtime layer. Combining the roles collapses the trust boundary:
a compromised controller could load and run arbitrary code with any
caps it chose.

Keeping them separate:
- Compromised admission controller can only DENY workloads or narrow
  their caps — never widen scope, never grant capabilities to arbitrary
  loaded code. Sandbox holds.
- Runtime layer is a smaller, more auditable trusted surface. Its job
  is "instantiate what admission approved." Simpler to reason about.

### Executor obligations

The executor (the layer that consults the admission controller AND
instantiates workloads) enforces properties the controller cannot
enforce on itself. See `wit/deps/tegmentum-admission/control.wit` for
the full list — headline items:

- **Cap subsetting**: `allow(caps)` returned by the controller MUST be
  intersected with `request.requested-caps` before use. A malicious
  controller cannot widen scope.
- **Outer bound**: cap grants MUST also be intersected with what the
  executor itself was granted. A controller cannot grant caps the
  executor doesn't have.
- **Metadata is untrusted**: `workload-request.metadata` is open-form.
  Whoever populates it is trusted only to that extent.
- **Deny messages leak**: log verbosely internally, return terse
  messages to submitters.

### Nesting is deferred

Chained/nested admission controllers are DELIBERATELY not endorsed by
the current WIT. See the control.wit docstring — the security
semantics need real design (unanimous parallel, signed decisions, or
monotone-narrowing pipeline are all candidates, each with tradeoffs).
MVP is one controller per executor.

## Design notes

Insights worth capturing for anyone evaluating whether this pattern
fits their project.

### The recursion is the point

The control plane is itself a wasmtime guest. It uses `host:wasmtime`
imports to drive **another** wasmtime instance (or the same one, at
a different level) that runs the domain guests. Wasmtime turtles all
the way down, at least one turtle deep:

```
[ Native embedder ]  ── loads ──▶  [ Control plane WASM ]
                                          │
                                          │ instantiates
                                          ▼
                                   [ Domain guest N ]
                                     uses domain WIT
```

The pattern composes. The control plane component itself is running
under `host:wasmtime` imports — so its OWN behavior can be constrained
by an outer policy layer. "Control plane, you're allowed to compile
modules but not create stores with >2GB memory." Capability-shrinking
at each level, as far as you want to go.

### Domain WIT ≠ control-plane WIT

These are orthogonal surfaces solving different problems:

- **Domain WIT** — what the domain guest imports/exports. For a SQLite
  extension it's `sqlite-extension`; for a DuckDB extension it's
  `duckdb-extension`; for a WASI command it's `wasi:cli/command`. The
  domain contract describes what the guest computes.
- **Control-plane WIT** — what the control plane uses to manage the
  runtime. That's `host:wasmtime`. This contract describes how guests
  are configured and constrained.

A SQLite extension is a leaf component that computes a scalar value.
It doesn't need `host:wasmtime`. Its LOADER needs `host:wasmtime` —
different code, different job.

### Fit criteria

The pattern applies where all four hold:

1. **Guest code is user- or plugin-supplied.** You're a policy
   enforcer, not the guest author.
2. **Isolation isn't optional.** There's a real reason to distrust the
   guest — untrusted extensions, multi-tenant workload, malicious LLM
   output, etc.
3. **Multiple guests concurrently.** One-off tools don't need this
   layer.
4. **Startup latency budget < 100ms.** Rules out Docker/Firecracker;
   makes WASM competitive.

Where all four hold, the control-plane pattern is a natural fit. Where
one is missing (usually #2 or #3), it's over-engineering — use
wasmtime directly.

### When NOT to use this

- **Single-user tools that embed wasmtime.** Compilers, offline
  interpreters, one-guest-at-a-time CLIs. The abstraction cost
  outweighs any benefit.
- **Projects with no plugin or user-supplied code path.** If the WASM
  you run is always your own trusted code, capability-scoping is
  redundant.
- **Anything where startup latency dominates.** The control-plane
  indirection is fast (~ms) but not free.
- **Guest components that COMPUTE rather than ORCHESTRATE.** A SQL
  extension implementing `sum(list<i32>) -> i64` should target its
  domain WIT (`sqlite-extension`, `duckdb-extension`), not
  `host:wasmtime`. host:wasmtime is for the layer above.

### The Rust case matters on its own

Form 1 (Rust library) isn't just "waiting to become Form 2." It buys
real things day one:

- **One capability vocabulary across projects.** WebMachine, ducklink,
  and a hypothetical Tegmentum coding-agent sandbox all use the same
  `caps::wasi_p2` / `caps::gc` / `add_to_linker()` primitives. Divergent
  bespoke implementations become the same code.
- **A versioned, semver'd contract.** Bumping the underlying wasmtime
  crate can happen behind `host:wasmtime@X.Y` without every consumer
  having to relearn what changed.
- **Testable at the trait boundary.** Your control plane's tests hit
  `HostState::whatever` methods directly — the same code paths guests
  would hit if you later went WASM. Test scaffolding maps 1:1 to a
  future WASM control plane; it's not throwaway.
- **Consistent semantics.** Bug fixes and hardening propagate. Every
  consumer gets them, uniformly.
- **Optionality kept open.** Migration to a WASM control plane later
  is a repackaging task, not a rewrite. The policy logic in Rust today
  is the policy logic you'd compile to WASM tomorrow.

### Why "control plane" instead of "just use wasmtime directly"?

Same reason Kubernetes was a win: not "here's a novel scheduler" but
"here's a stable API for what you were doing anyway."

Every WASM-embedding product already has a runtime-management layer.
Today it's ad-hoc Rust per project. Under this pattern it's one
versioned contract that every consumer implements the same way,
optionally portable to a signed WASM artifact when you need
independent-of-native deployability.

The value proposition isn't "novel capability." It's "standard
interface for a thing you already build."

## Layout

```
wit/                        22 host:wasmtime interfaces + world.wit
  deps/bootstrap/           host:bootstrap package
  deps/caps/                host:caps package
  deps/control-plane/       host:control-plane package (lifecycle + inspect)
  deps/tegmentum-runtime/   tegmentum:runtime package (portable frontend)
  deps/tegmentum-admission/ tegmentum:admission package (guest-exported policy)
src/lib.rs                  ~2100 LOC host implementation + actor bindings
tests/phase1.rs             31 lib tests
wasmtime-cli/               Async tokio-current-thread runner
  src/main.rs               The reference embedder (batch + actor modes)
  tests/smoke.rs            14 CLI smoke tests
examples/
  guest-demo/               Batch-mode proof-of-concept guest (imports host:wasmtime)
  guest-demo-actor/         Actor-mode reference guest (lifecycle + inspect)
  guest-demo-portable/      Portable guest (imports tegmentum:runtime ONLY)
  guest-demo-portable-run/  Runtime-layer demo: fetches workload from host:bootstrap, exec's via tegmentum:runtime/run
    workload.wat / .wasm    The separately-content-addressed workload — fed to the layer above via --artifact
  guest-demo-admission/     Reference admission controller (exports tegmentum:admission, no runtime imports)
  (and 6 more compose / seed / nested / embedder-info variants)
crates/
  adapter-wasmtime/         Rust source → 66K WASM adapter component
  adapter-wamr/             WAMR backend adapter
  adapter-js/               JS / V8 (wasi-polyfill) backend adapter
  host-wamr/                Native Rust host for host:wamr
  controller-allow-all/     Reference admission controller (allow every workload)
  compose-dynlink-adapter/  Composition adapter
```

The library is built as both `rlib` and `dylib` — see [Linking wasmtime]
(#linking-wasmtime) below for how to choose.

## Versioning

The WIT package is at `host:wasmtime@0.10.0`, with three companion
packages at their own versions (see [Five packages, three layers](#five-packages-three-layers)).
The middle digit tracks breaking changes to the WIT surface —
additions to enums, resource signature changes, interface
reorganizations. A stable 1.0 is deferred pending upstream wasmtime
stability across a few releases and a second real embedder.

### Compatibility with wasmtime

The WIT surface and the underlying wasmtime crate version are tracked
independently. A wasmtime patch bump doesn't automatically become a WIT
bump; a WIT change doesn't necessarily follow a wasmtime change.

| host:wasmtime | tracks wasmtime | notes |
|---|---|---|
| **0.10.x** (current) | 46.0.1 | New `tegmentum:runtime@0.1.0` portable frontend. `adapter-wasmtime.wasm` + `guest-demo-portable` demo the three-layer stack. |
| 0.9.x | 46.0.1 | Adds `host:bootstrap`, `host:caps`, `host:control-plane` (lifecycle + inspect). New `control-plane-actor` world. |
| 0.8.x | 46.0.1 | Adds `runtime-info` interface. |
| 0.7.x | 46.0.1 | ValType covers full wasm-gc heap hierarchy. |
| 0.6.x | 46.0.1 | Typed refs (val carries wasm-func/extern-ref/any-ref). |
| 0.5.x | 46.0.1 | gc-arrays + async tokio CLI. |
| 0.4.x | 46.0.1 | Cooperative interrupt + gc-struct allocation. |
| 0.3.x | 45.0.1 | Container component-vals, module split. |
| 0.2.x | 45.0.1 | Real wasi p2, cli caps, fuel/memory limits. |
| 0.1.x | 45.0.1 | Initial phase-1 through phase-3 grind. |

Guests that want to check at runtime — rather than trust the compile-
time WIT version — should import `host:wasmtime/runtime-info`:

```rust
use bindings::host::wasmtime::runtime_info;

let wt = runtime_info::wasmtime_version();   // "46.0.1"
let wit = runtime_info::wit_version();       // "0.8.0"
```

Registered in the bootstrap surface — no capability grant needed.

## Building

```bash
cargo build --workspace
cargo test --workspace          # 28 lib + 10 CLI tests

# Rebuild the demo guest (needs cargo-component):
cargo install cargo-component
cd guest-demo && cargo component build --release
```

Requires Rust stable. wasmtime 46.0.1 pinned; `cargo update -p wasmtime`
will drift the surface and needs the impl to follow.

## Linking wasmtime

`wasmos-runtime` depends on the `wasmtime` Rust crate. It does NOT
force static linking — the link mode is a downstream build-config
choice. Three real options, in increasing order of decoupling:

**1. Static (default, simplest).** `cargo build` produces a self-
contained binary with wasmtime linked in. Any embedder that just wants
the WIT surface without operational overhead should pick this. Cost:
~30-50MB binary size in release, versioning is fixed at build time.

**2. Rust dylib (small binary, same-toolchain constraint).** This crate
declares `crate-type = ["rlib", "dylib"]`. A downstream binary built
with `RUSTFLAGS="-C prefer-dynamic"` links the dylib instead of the
rlib. Gives you a small bootstrapper + a separately-distributed
`libwasmos_runtime.dylib`. Two constraints:
- Rust's `dylib` uses an unstable ABI. The bootstrapper and the dylib
  MUST be built with the same rustc version. Fine when both are
  produced by the same release; not viable for "swap in a different
  wasmtime version at runtime."
- The wasmtime crate itself defaults to rlib. To get wasmtime out of
  the dylib as well (so multiple binaries share one libwasmtime), the
  downstream needs to override the wasmtime crate's `crate-type`
  through `[patch.crates-io]` or a wrapper crate. Not something this
  library ships.

**3. C API + dlopen (fully version-swappable, but rewrites this impl).**
Upstream ships `wasmtime-c-api` as a `cdylib` — a stable C ABI
consumable via `dlopen`. A bootstrapper could find `libwasmtime.dylib`
at runtime, load whichever version it wants, and drive it through the
C API. That would let you truly swap wasmtime versions without
rebuilding the bootstrapper.

But `wasmos-runtime` currently targets the Rust API of the wasmtime
crate. A `wasmos-runtime-c` retargeting the C API is real work
— honest sizing: weeks not days, most of it in replacing the
`wasmtime::component::bindgen!` macro (which has no C API equivalent)
with hand-written host-import trampolines that walk the WIT AST and
call `wasmtime_component_linker_define_func`. Async support is a
question mark — the C API is largely sync-oriented, so an initial
port would probably `block_on` host imports, degrading Phase 11-12's
async work.

**When to build it:** when a real consumer needs runtime-version swap.
Speculative construction is over-engineering.

**Consider first:** for version-manager style bootstrappers
specifically (WVM, WSVM), the simpler answer might be a targeted
`wvm-bootstrapper-lite` that dlopens `libwasmtime` C API directly and
runs a `wasi:cli/command` — without reproducing the whole
`host:wasmtime` WIT surface. wvm-app doesn't need to DRIVE wasmtime;
it just needs to be RUN. ~200 LOC of C-API FFI, not ~2100 of retargeted
impl. Two tools for two problems.

The right pick depends on the embedder:

| Use case | Pick |
|---|---|
| Native embedder shipping one binary | Static |
| Bootstrapper + separately-managed runtime, same toolchain | Rust dylib |
| Version-manager style (swap runtime at runtime) | C API + dlopen (future work) |

## License

MIT OR Apache-2.0.
