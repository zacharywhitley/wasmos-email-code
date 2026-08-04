# wasmos

Portable, backend-neutral runtime layer for WebAssembly components.
`wasmos:runtime` is a WIT contract that a control-plane component
targets; per-backend adapters translate it onto wasmtime, WAMR, or a
JS/V8 host. The Rust host embedder is the `wasmos-runtime` library at
the repo root.

- **`wasmos:runtime@0.1.0`** — portable, backend-agnostic runtime API.
  The runtime layer targets this.
- **`wasmos:admission@0.1.0`** — guest-exported admission decision
  contract. Pure policy; no ability to instantiate.
- **`wasmos:manifest@0.1.0`** — manifest format shared across seed /
  runner tooling.
- **`host:wasmtime@0.10.0`** (+ `wit-latest/host:wasmtime@0.11.0`) —
  wasmtime driver interface, 22 interfaces mirroring wasmtime 46.0.1.
- **`host:js@0.1.0`** — V8 / browser / Workers driver interface. Peer
  of `host:wasmtime` on the JS side.
- **`host:bootstrap@0.1.0`**, **`host:caps@0.1.0`**,
  **`host:grants@0.1.0`**, **`host:control-plane@0.1.0`** — handoff,
  cap-taxonomy, per-interface grants, and actor lifecycle surfaces.
- **`compose:dynlink@0.1.0`** + **`sys:compose`** — WASM-side and
  composition-time composition primitives.

## Adapters and consumers

Adapters translate the portable `wasmos:runtime` frontend onto one
specific backend. Three adapters ship in `crates/`:

| Adapter | Backend | Host | Status |
|---|---|---|---|
| `adapter-wasmtime` | wasmtime | Rust — `wasmos-runtime` in this repo | Shipped |
| `adapter-wamr` | WAMR | Rust — `crates/host-wamr` | Stub adapter + host bindings |
| `adapter-js` | V8 / browser / workerd | JS — [`@tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shipped |

The JS side is consumed by the wit-js-bindgen browser scaffold:

- [`@tegmentum/wasmos-browser`](https://github.com/tegmentum/wit-js-bindgen/tree/main/examples/wasmos-browser)
  — the current wit-js-bindgen browser scaffold. Runs the wasm-cm
  runtime-guest under any Web-standard host (browsers, Deno). See
  [`wasm-continuity/examples/deploy-deno`](https://github.com/tegmentum/wasm-continuity/tree/main/examples/deploy-deno)
  for a live consumer.
- The Cloudflare Workers deploy shape lives at
  [`wasm-continuity/examples/deploy-cloudflare-workers`](https://github.com/tegmentum/wasm-continuity/tree/main/examples/deploy-cloudflare-workers)
  — workerd disallows dynamic `WebAssembly.Module(bytes)`, so the
  Workers lane consumes a pre-decomposed component via
  `wasmcm-decompose` rather than the browser scaffold directly.

The scaffold imports `@tegmentum/wasmos-host-js` for the shared
`host:js` implementation (resource classes, cap gating, marshalling,
WASI plumbing).

*(The separate `@tegmentum/wasmbrowsers` and `@tegmentum/wasmworkers`
loader repos are deprecated — their responsibilities collapsed into
the wit-js-bindgen scaffold above and the per-deploy examples in
`wasm-continuity/examples/`.)*

## Architecture

The end-to-end shape from a portable guest to the JS-hosted runtime,
including the composition step. The same picture on the Rust side
replaces `adapter-js` with `adapter-wasmtime` and the JS-host box
with the `wasmos-runtime` Rust library.

```mermaid
flowchart TB
  subgraph GUEST["Guest side (WASM)"]
    LOADER["guest-demo-loader<br/>(portable control plane)"]
    ADAPTER["adapter-js.wasm<br/>imports host:js<br/>exports wasmos:runtime"]
    COMPOSED["portable_composed_js.wasm<br/>wac plug output"]
    LOADER -- "imports wasmos:runtime" --> ADAPTER
    ADAPTER -.->|"wac plug"| COMPOSED
  end

  subgraph HOST["JS host (browser or workerd)"]
    HOSTJS["@tegmentum/wasmos-host-js<br/>host:js impl + caps + marshal + wasi-plumbing"]
    LOADERS["@tegmentum/wasmos-browser (wit-js-bindgen scaffold)<br/>+ wasm-continuity deploy examples (Workers, Deno)"]
    POLYFILL["@tegmentum/wasi-polyfill<br/>WASI 0.2"]
    V8["V8 isolate<br/>(browser / workerd)"]
    LOADERS -- "consumes" --> HOSTJS
    HOSTJS -- "wasi:*" --> POLYFILL
    LOADERS -- "instantiates on" --> V8
  end

  COMPOSED -- "loaded by" --> LOADERS
```

Peer stacks:

- **wasmtime backend** — `adapter-wasmtime.wasm` imports
  `host:wasmtime`; the native embedder is `wasmos-runtime` (Rust
  library, wasmtime 46.0.1 pinned).
- **WAMR backend** — `adapter-wamr.wasm` imports `host:wamr`; the
  native embedder is `crates/host-wamr` (WAMR bindings). Stub today,
  fills in as demand appears.

## Workspace layout

```
wit/                        host:wasmtime primary + deps/*
  deps/wasmos-runtime/      wasmos:runtime@0.1.0 (portable frontend)
  deps/wasmos-admission/    wasmos:admission@0.1.0 (guest-exported policy)
  deps/wasmos-manifest/     wasmos:manifest@0.1.0
  deps/host-js/             host:js@0.1.0
  deps/host-wamr/           host:wamr WIT (colocated at wit/host-wamr/)
  deps/bootstrap/           host:bootstrap
  deps/caps/                host:caps
  deps/grants/              host:grants
  deps/control-plane/       host:control-plane (lifecycle + inspect)
  deps/compose-dynlink/     compose:dynlink
  deps/sys-compose/         sys:compose
  deps/wasi-random/         vendored wasi:random subset
wit-latest/                 Mirror kept for compatibility testing
src/lib.rs                  wasmos-runtime — Rust host embedder
                            (~3000 LOC; `apply_named_cap` is the
                            authoritative cap-name registry)
tests/                      lib tests
crates/
  adapter-wasmtime/         Rust source → WASM adapter (66K)
  adapter-wamr/             WAMR-backed adapter
  adapter-js/               V8 / browser / workerd adapter
  host-wamr/                Native Rust host for host:wamr
  compose-dynlink/          Composition adapter
  controller-allow-all/     Reference admission controller (allow every workload)
examples/
  guest-demo/               Batch-mode proof-of-concept guest
  guest-demo-actor/         Actor-mode reference guest (lifecycle + inspect)
  guest-demo-portable/      Portable guest (imports wasmos:runtime ONLY)
  guest-demo-portable-run/  Runtime-layer demo: fetches workload via host:bootstrap
  guest-demo-loader/        Control-plane guest that loads a nested component
  guest-demo-nested/        Nested-component target used by the loader demo
  guest-demo-admission/     Reference admission controller
  guest-demo-compose-consumer/
  guest-demo-compose-dynlink/
  guest-nested-endpoint-provider/
docs/
  overview.md               Top-level org overview across all four repos
  design-space.md           Where this project sits (docker × wasmOS design space)
```

Everything under this workspace is `crates/*` + `examples/*` plus the
root `wasmos-runtime` library — no other member crates exist. The
loader loose ends (`wasmos-daemon`, `wasmos-client`, `manifest-runner`,
`wasmosctl`, `wasmtime-cli`) that show up in older commits have been
removed; the historical daemon-and-CLI shape is preserved for
reference in `docs/design-space.md`.

## The pitch

Every WASM-embedding product has a **control plane**: the code that
decides which guest to load, what capabilities to grant it, when to
interrupt it, how much memory + fuel it gets. Today that control
plane is Rust (or C++, or Go) code linked into a native binary —
bespoke per product, versioned with the binary, hard to audit as a
policy artifact.

`wasmos:runtime` is a portable, backend-agnostic runtime API for
control planes. `host:wasmtime` / `host:js` / `host:wamr` are the
per-backend driver interfaces that sit beneath it. Both layers are
versioned WIT contracts. The control plane targets `wasmos:runtime`;
the adapter translates.

Same shape, two form factors:

**Form 1 — Rust library.** Consumers link `wasmos-runtime` and drive
wasmtime through the same capability primitives every other consumer
uses. Standardized `caps::wasi_p2()` / `caps::gc()` /
`add_to_linker()` across projects; one vocabulary, one test surface,
one audit target. This is where adoption starts and where most
consumers stay.

**Form 2 — WASM control plane.** The same policy code, compiled to a
WASM component, running under a tiny native embedder — or in a JS
host, via `adapter-js` + `@tegmentum/wasmos-host-js`. The control
plane's identity is now `blake3(control-plane.wasm)`: a signed,
versioned, independently deployable policy artifact. Same
`wasmos:runtime` imports regardless of the backend below.

## Five packages, three layers

The full picture is FIVE WIT packages arranged in three layers. Each
package has its own job, direction, and version cadence:

**Frontend (portable):**
| Package | Purpose | Direction | Lifecycle |
|---|---|---|---|
| `wasmos:runtime` | Portable runtime API — create runtime, load component, instantiate with caps, invoke | Adapter → Control plane | Stable — this is the product-facing contract |

**Handoff + control (backend-agnostic):**
| Package | Purpose | Direction | Lifecycle |
|---|---|---|---|
| `host:bootstrap` | One-shot startup handoff (artifacts + args) | Host → Guest imports | Stable — growth here is a smell |
| `host:caps` | Cap taxonomy query (granted / has / require) | Host → Guest imports | Slow — evolves with the cap taxonomy |
| `host:grants` | Structured per-interface capability grants | Host → Guest imports | Slow — semantically stable, populated by admission |
| `host:control-plane` | Actor-style exports (lifecycle + inspect) | Guest → Host exports | Slow — the actor contract is what stays put |

**Backend (backend-specific):**
| Package | Purpose | Direction | Lifecycle |
|---|---|---|---|
| `host:wasmtime` | wasmtime driver — 22 interfaces mirroring wasmtime primitives | Host → Adapter imports | Evolves as wasmtime does |
| `host:js` | V8 / browser / workerd driver — 5 interfaces (engine, store, component, types, features) | Host → Adapter imports | Evolves with jco + the JS host surface |
| `host:wamr` | WAMR driver — 7 interfaces (module, instance, native-symbols, aot, wasi, runtime, types) | Host → Adapter imports | Evolves as WAMR does |

Control planes should target `wasmos:runtime`. The `host:*` driver
interfaces are for adapters and native embedders; consume them
directly only when you need backend-specific primitives that don't
have portable analogues.

The split is deliberate. A change to the wasmtime runtime surface
doesn't force a bump on the handoff contract. A new query on the cap
interface doesn't touch the control-plane's export shape. Consumers
pin each package independently.

## The three-layer composition

The reference stack shipped in this repo:

```
guest-demo-portable.wasm  (19K)  ← imports only wasmos:runtime
        │
        │ wac plug composes with
        ▼
adapter-wasmtime.wasm     (66K)  ← exports wasmos:runtime,
        │                          imports host:wasmtime
        │
        │ native embedder satisfies host:wasmtime via
        ▼
wasmos-runtime         (Rust) ← the driver library
        │
        ▼
native wasmtime           (46.0.1)
```

Swap `adapter_wasmtime.wasm` for `adapter_js.wasm` and the same guest
runs unchanged, this time on `@tegmentum/wasmos-host-js` in a browser
or Cloudflare Worker isolate.

## Backends

`wasmos:runtime` is backend-neutral by design. This repo ships three
adapters today; more can plug in without touching the portable API.

| Backend | Status | Adapter | Native / JS host |
|---|---|---|---|
| **wasmtime** | Shipped | `crates/adapter-wasmtime` | `wasmos-runtime` (root Rust lib) |
| **WAMR** | Stub adapter | `crates/adapter-wamr` | `crates/host-wamr` |
| **V8 / browser / workerd** | Shipped | `crates/adapter-js` | `@tegmentum/wasmos-host-js` |
| WasmEdge | Future | `host:wasmedge` (not yet defined) | — |
| Firecracker | Future | `host:firecracker` (not yet defined) | — |

Each backend ships:

1. A `host:<backend>` WIT — the driver interface for that runtime.
2. An `adapter-<backend>.wasm` — Rust source compiled to a WASM
   component that translates `wasmos:runtime` calls to
   `host:<backend>` calls.
3. A host that implements `host:<backend>` — native Rust for
   wasmtime / WAMR, TS/JS for the browser and workerd cases.

Multiple adapters per backend are legitimate — e.g., a `strict`
variant that vetoes certain cap combos, or an `audit` variant that
logs every call. Content-addressed by `blake3(adapter.wasm)`;
swappable at deploy time.

### Why host:wasmtime stays monolithic (design note)

A tempting refactor is to extract a "portable core" from
`host:wasmtime` — the engine/store/module/instance/linker/component/
gc-heap interfaces that LOOK backend-neutral — and move them to a
shared `runtime:core` package that every backend imports. **Don't.**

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

The right abstraction is the FRONTEND (`wasmos:runtime`), not a
shared driver interface. Adapters translate between the portable
frontend and each backend's ACTUAL shape. `host:wasmtime` stays
wasmtime-shaped end-to-end; `host:wamr` is WAMR-shaped end-to-end;
`host:js` is jco-and-V8-shaped end-to-end. Consistency of
interpretation happens at the adapter layer, not the driver layer.

## Two guest shapes

Guests target one of two worlds depending on their operating mode:

**Batch (`world runtime-host`)** — component runs `wasi:cli/run.run`
once and exits. No ongoing interaction with the embedder. This is
the simple case; use it when the control plane is a one-shot
processor.

**Actor (`world control-plane-actor`)** — component exports
`lifecycle` (`init` / `handle` / `shutdown`) plus optionally
`inspect`. The embedder calls `init`, dispatches messages to
`handle`, and can call `inspect` endpoints during the actor's
lifetime. Same imports as batch mode; different exports.

## Use cases

The control-plane pattern applies anywhere a native binary embeds
wasmtime (or a browser / workerd embeds a JS host) to run untrusted
or plugin-supplied WASM. Some concrete shapes:

**Machine / cell orchestrators.** WebMachine's `webmachine-execd` is
the reference: a daemon that reads content-addressed machine specs
and runs each machine as a wasmtime cell with the capabilities its
spec admitted. Same shape works for K8s WASM runtime classes
(SpinKube, wasmCloud), serverless platforms, and Firecracker-style
sandbox alternatives.

**Database extension loaders.** DuckDB / SQLite / Postgres WASM
extension platforms load user-supplied extension components. The
extension's own contract is domain-specific; the LOADER enforcing
per-extension capability scopes is what `wasmos:runtime` is for.

**Coding agent sandboxes.** LLM agents generating and running code.
Docker is heavy; Python subprocesses are unsandboxed; QuickJS is too
weak. WASM with per-snippet fuel + memory + WASI caps gives
deterministic replay and single-digit-ms cold start.

**Notebook cell schedulers.** Marimo / Jupyter / Deepnote. Each cell
gets its own capability profile ("this cell can read dataset X but
not the network").

**Policy engines** (OPA, Cedar, Kyverno). Policies compiled to WASM;
each policy runs with restricted read-scope over the input.

**CI/CD step runners** (Dagger, Nixery-style pipelines). Each step
is a WASM component with declared caps.

**Figma-style plugin platforms.** Design tool plugins as WASM
components with typed, versioned host surfaces.

**Browser / edge workloads.** Same portable control plane, same
capability vocabulary, running under any Web-standard JS host
(browsers, Deno) via `@tegmentum/wasmos-browser` (the wit-js-bindgen
scaffold), or on Cloudflare Workers via the pre-decomposed shape at
`wasm-continuity/examples/deploy-cloudflare-workers` — no separate
"browser-flavored" runtime API. Adapter swap + JS host is all it
takes.

The common shape: **the native (or JS) embedder shrinks to trivial
(create runtime + hand it the control plane), and everything
policy-shaped lives in one auditable place.**

## Quick start

Build the workspace and run the tests:

```bash
cargo build --workspace
cargo test --workspace
```

Build the demo guest:

```bash
cargo install cargo-component
(cd examples/guest-demo && cargo component build --release)
```

For the JS-side end-to-end demos:

- [`@tegmentum/wasmos-browser` scaffold](https://github.com/tegmentum/wit-js-bindgen/tree/main/examples/wasmos-browser)
  — the wit-js-bindgen browser runtime-guest boot path, consumable
  from any Web-standard host.
- [Deno deploy demo](https://github.com/tegmentum/wasm-continuity/tree/main/examples/deploy-deno)
  — long-running `Deno.serve` consuming the scaffold above, with
  envelope-to-file persistence surviving a `pkill` + restart.
- [Cloudflare Workers deploy demo](https://github.com/tegmentum/wasm-continuity/tree/main/examples/deploy-cloudflare-workers)
  — workerd-flavoured shape via `wasmcm-decompose` (the workerd
  isolate disallows dynamic Wasm compile, so components ship
  pre-decomposed).

Each demo takes a local checkout of this repo as its upstream, runs
`cargo-component` + `wac plug` to build the composed component, and
launches a local dev server.

## The capability model

Nothing is granted by default beyond what the guest needs to compile
and run a pure-computational core-wasm module. Every richer
capability (WASI, nested components, disk cache, host logger,
wasm-gc, threads) must be opted in.

Native embedders map these onto Rust:

```rust
use wasmos_runtime::{HostState, add_to_linker, caps};

let mut linker: Linker<HostState> = Linker::new(&engine);
add_to_linker(&mut linker, |s| s)?;      // bootstrap
caps::wasi_p2(&mut linker)?;              // grant one
caps::gc(&mut linker, |s| s)?;            // grant another
// ... instantiate + call as usual.
```

The authoritative cap-name registry post-reorg lives in
`src/lib.rs :: apply_named_cap`. JS-side backends mirror the accepted
subset in `@tegmentum/wasmos-host-js`'s `caps.ts` (`ACCEPTED_CAPS`).

## Interfaces

Twenty-two on the wasmtime side, grouped by role:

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

Five on the JS side (`host:js`): `engine`, `store`, `component`,
`types`, `features`. Seven on the WAMR side (`host:wamr`): `module`,
`instance`, `native-symbols`, `aot`, `wasi`, `runtime`, `types`.

## Layer roles

Three distinct roles in the composed stack. Different capability
profiles, different trust levels, different WIT contracts.

| Role | Imports | Exports | Trust |
|---|---|---|---|
| **Workload** | Whatever it needs to do its job | Its own domain API | Untrusted (or whatever the deployment says) |
| **Runtime layer** | `wasmos:runtime` | Delegated by executor | Trusted with instantiation |
| **Admission controller** | Nothing runtime-related | `wasmos:admission` | Trusted with policy, NOT with instantiation |

**Workload**: the thing being run. Just a WASM component. Doesn't
see the runtime primitives. Its cap set is decided upstream and
enforced by the executor.

**Runtime layer**: the thing that actually runs workloads. Has
`wasmos:runtime` (or equivalent). Analogue of native code that calls
`wasmtime::*` today. When it's a WASM component (not native), it
runs as a guest to the layer above, but plays the host role for its
workloads. `guest-demo-portable-run` in this repo is an example — it
imports `wasmos:runtime/run` + `host:bootstrap`, uses bootstrap to
FETCH its workload by name, then hands the bytes to `run.exec`. The
runtime layer never embeds workload code in its own binary.

**Admission controller**: pure policy. Receives workload requests,
returns allow/deny decisions with cap narrowing. Cannot instantiate
anything itself — it doesn't import `wasmos:runtime`. See
`examples/guest-demo-admission` for the reference implementation
and `crates/controller-allow-all` for the trivial default.

### Why admission and runtime are separate

If the admission controller COULD instantiate workloads directly,
it'd be a runtime layer. Combining the roles collapses the trust
boundary: a compromised controller could load and run arbitrary
code with any caps it chose.

Keeping them separate:

- Compromised admission controller can only DENY workloads or narrow
  their caps — never widen scope, never grant capabilities to
  arbitrary loaded code. Sandbox holds.
- Runtime layer is a smaller, more auditable trusted surface. Its
  job is "instantiate what admission approved." Simpler to reason
  about.

### Executor obligations

The executor (the layer that consults the admission controller AND
instantiates workloads) enforces properties the controller cannot
enforce on itself. See `wit/deps/wasmos-admission/control.wit` for
the full list — headline items:

- **Cap subsetting**: `allow(caps)` returned by the controller MUST
  be intersected with `request.requested-caps` before use. A
  malicious controller cannot widen scope.
- **Outer bound**: cap grants MUST also be intersected with what the
  executor itself was granted.
- **Metadata is untrusted**: `workload-request.metadata` is
  open-form. Whoever populates it is trusted only to that extent.
- **Deny messages leak**: log verbosely internally, return terse
  messages to submitters.

## Design notes

### The recursion is the point

The control plane is itself a wasm guest. It uses driver-interface
imports to drive **another** wasm instance (or the same one, at a
different level) that runs the domain guests. Turtles all the way
down, at least one turtle deep. The pattern composes: the control
plane component itself is running under driver imports — so its OWN
behavior can be constrained by an outer policy layer.
Capability-shrinking at each level, as far as you want to go.

### Domain WIT ≠ control-plane WIT

These are orthogonal surfaces solving different problems:

- **Domain WIT** — what the domain guest imports/exports. For a
  SQLite extension it's `sqlite-extension`; for a DuckDB extension
  it's `duckdb-extension`; for a WASI command it's
  `wasi:cli/command`. The domain contract describes what the guest
  computes.
- **Control-plane WIT** — what the control plane uses to manage the
  runtime. That's `wasmos:runtime` on the portable side, `host:*` on
  the driver side. This contract describes how guests are configured
  and constrained.

### Fit criteria

The pattern applies where all four hold:

1. **Guest code is user- or plugin-supplied.** You're a policy
   enforcer, not the guest author.
2. **Isolation isn't optional.** There's a real reason to distrust
   the guest — untrusted extensions, multi-tenant workload,
   malicious LLM output.
3. **Multiple guests concurrently.** One-off tools don't need this
   layer.
4. **Startup latency budget < 100ms.** Rules out Docker/Firecracker;
   makes WASM competitive.

Where all four hold, the control-plane pattern is a natural fit.
Where one is missing (usually #2 or #3), it's over-engineering — use
wasmtime directly.

### When NOT to use this

- **Single-user tools that embed wasmtime.** Compilers, offline
  interpreters, one-guest-at-a-time CLIs. The abstraction cost
  outweighs any benefit.
- **Projects with no plugin or user-supplied code path.**
- **Anything where startup latency dominates.**
- **Guest components that COMPUTE rather than ORCHESTRATE.**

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

## Versioning

The WIT surface and each backend's underlying crate version are
tracked independently. A wasmtime patch bump doesn't automatically
become a WIT bump; a WIT change doesn't necessarily follow a
wasmtime change.

| host:wasmtime | tracks wasmtime | notes |
|---|---|---|
| **0.10.x** (current) | 46.0.1 | New `wasmos:runtime@0.1.0` portable frontend. `adapter-wasmtime.wasm` + `guest-demo-portable` demo the three-layer stack. |
| 0.9.x | 46.0.1 | Adds `host:bootstrap`, `host:caps`, `host:control-plane` (lifecycle + inspect). |
| 0.8.x | 46.0.1 | Adds `runtime-info` interface. |
| 0.7.x | 46.0.1 | ValType covers full wasm-gc heap hierarchy. |
| 0.6.x | 46.0.1 | Typed refs. |
| 0.5.x | 46.0.1 | gc-arrays + async tokio CLI. |
| 0.4.x | 46.0.1 | Cooperative interrupt + gc-struct allocation. |
| 0.3.x | 45.0.1 | Container component-vals, module split. |
| 0.2.x | 45.0.1 | Real wasi p2, cli caps, fuel/memory limits. |
| 0.1.x | 45.0.1 | Initial phase-1 through phase-3 grind. |

Guests that want to check at runtime — rather than trust the
compile-time WIT version — should import
`host:wasmtime/runtime-info`:

```rust
use bindings::host::wasmtime::runtime_info;

let wt = runtime_info::wasmtime_version();   // "46.0.1"
let wit = runtime_info::wit_version();       // "0.10.0"
```

Registered in the bootstrap surface — no capability grant needed.

## See also

- **[`docs/overview.md`](docs/overview.md)** — top-level org overview
  across all four repos.
- **[`docs/design-space.md`](docs/design-space.md)** — where this
  project sits in the docker × wasmOS design space, and the trust /
  storage forks.
- **[`wit/README.md`](wit/README.md)** — WIT package groupings and
  layout notes.

## The tegmentum wasm ecosystem

Ten repos, one concern each:

| Repo | Concern |
|------|---------|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | Portable `wasmos:runtime` WIT contract + native adapters (wasmtime, wamr, js) + example guests |
| [`tegmentum/wasm-cm`](https://github.com/tegmentum/wasm-cm) | Component Model implementation, portable, runs as wasm above a small core-engine ABI |
| [`tegmentum/wit-js-bindgen`](https://github.com/tegmentum/wit-js-bindgen) | WIT → JavaScript/TypeScript bindings generator, aligned with wasm-cm's canonical ABI |
| [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit) | WIT contracts for cross-browser Web platform capabilities (fetch, crypto, time, console, …) |
| [`tegmentum/wasmjs`](https://github.com/tegmentum/wasmjs) | Ergonomic JS API — three layers (WebAssembly-mirror + `launch()` + fluent builder) composing the whole stack |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | Shared JS host runtime — `host:js` implementation, cap system, wasi-plumbing |
| ~~`tegmentum/wasmbrowsers`~~ | *Deprecated — superseded by the wit-js-bindgen browser scaffold [`@tegmentum/wasmos-browser`](https://github.com/tegmentum/wit-js-bindgen/tree/main/examples/wasmos-browser).* |
| ~~`tegmentum/wasmworkers`~~ | *Deprecated — the Cloudflare Workers deploy shape lives at [`wasm-continuity/examples/deploy-cloudflare-workers`](https://github.com/tegmentum/wasm-continuity/tree/main/examples/deploy-cloudflare-workers) (workerd requires a pre-decomposed component).* |
| [`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) | Portable Rust WASI 0.2 — wasm-cm's ADR-001 pattern applied to WASI; adapters for Endive (Java) and browser (JS) |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## WIT conventions

Shared style rules for the tegmentum WIT families live at
[browser-wit/docs/wit-conventions.md](https://github.com/tegmentum/browser-wit/blob/main/docs/wit-conventions.md).

## License

MIT OR Apache-2.0.
