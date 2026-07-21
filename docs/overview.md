# wasmos — org overview

## Elevator pitch

**wasmos** is a portable, backend-neutral runtime layer for
WebAssembly components. The unit of interest is the *control plane* —
the code that decides which guest to load, what capabilities to grant
it, how much memory and fuel it gets, when to interrupt it.

Today, every WASM-embedding product invents its own control plane in
Rust / C++ / Go, linked into a native binary, versioned with that
binary, and hard to audit as a policy artifact. wasmos turns that
control plane into a **versioned WIT contract**
(`wasmos:runtime@0.1.0`) plus per-backend adapters that translate it
onto specific runtimes (wasmtime, WAMR, V8, and — eventually —
WasmEdge, Firecracker, and browser Web Workers).

The value proposition is not a novel capability. It's a *standard
interface* for something every WASM-embedding project already builds
ad-hoc.

## The four repos

Four Git repositories, one architectural story. Each has a specific
role and can be developed on its own cadence.

| Repo | Package name | Role |
|---|---|---|
| [`tegmentum/wasmos`](https://github.com/tegmentum/wasmos) | `wasmos-runtime` (Rust) | WIT contracts, Rust host embedder, all three adapters, WAMR host bindings, demo guests |
| [`tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js) | `@tegmentum/wasmos-host-js` (npm — GitHub-installed) | Shared JS implementation of `host:js@0.1.0` — resource classes, cap gating, component-val marshalling, WASI plumbing |
| [`tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers) | `@tegmentum/wasmbrowsers` | Browser loader (chromium / firefox / webkit), Playwright cross-browser tested |
| [`tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers) | `@tegmentum/wasmworkers` | Cloudflare Workers loader (workerd), `vitest-pool-workers` tested |

Sibling but not vendored:

- [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill)
  — `@tegmentum/wasi-polyfill`. WASI 0.2 for JS runtimes. Consumed by
  `wasmos-host-js` as its `wasi:*` provider.

### How they relate

```mermaid
flowchart TB
  subgraph WASMOS["tegmentum/wasmos"]
    WIT["WIT contracts<br/>wasmos:runtime, wasmos:admission,<br/>wasmos:manifest, host:wasmtime,<br/>host:wamr, host:js, host:bootstrap,<br/>host:caps, host:grants, host:control-plane"]
    RUNTIME["wasmos-runtime<br/>(Rust lib — src/lib.rs)"]
    ADAPTERS["crates/adapter-*<br/>(wasmtime · wamr · js)"]
    HOSTWAMR["crates/host-wamr"]
    EXAMPLES["examples/guest-demo-*"]
  end

  subgraph HOSTJS["tegmentum/wasmos-host-js"]
    HJS["@tegmentum/wasmos-host-js<br/>host:js impl (TS)"]
  end

  subgraph BROWSERS["tegmentum/wasmbrowsers"]
    BR["@tegmentum/wasmbrowsers<br/>browser loader"]
  end

  subgraph WORKERS["tegmentum/wasmworkers"]
    WK["@tegmentum/wasmworkers<br/>workerd loader"]
  end

  ADAPTERS -- "adapter-js.wasm imports host:js" --> HJS
  HOSTWAMR -- "implements host:wamr" --> ADAPTERS
  RUNTIME -- "implements host:wasmtime" --> ADAPTERS
  HJS -- "shared impl" --> BR
  HJS -- "shared impl" --> WK

  POLYFILL[["@tegmentum/wasi-polyfill<br/>(sibling repo)"]]
  HJS -- "wasi:*" --> POLYFILL
```

The Rust side (`wasmos-runtime` + `adapter-wasmtime` + `adapter-wamr`
+ `host-wamr`) all lives in one workspace because the crates share
`bindgen!`-generated types and it's simpler than three repositories.
The JS side splits into three repos because the browser and workerd
targets have divergent bundling / transpilation stories that would
otherwise pollute each other's dependency trees. `wasmos-host-js`
exists to hold what genuinely is shared.

## The three adapter backends

Each adapter is a `cdylib` WASM component compiled with
`cargo component`. It exports `wasmos:runtime` and imports one
backend-specific driver interface.

### `adapter-wasmtime`

- **Backend:** wasmtime 46.0.1 (Rust)
- **Driver WIT:** `host:wasmtime@0.10.0` (22 interfaces)
- **Native host:** `wasmos-runtime` — the Rust library at the repo
  root. `src/lib.rs :: apply_named_cap` is the authoritative
  cap-name registry.
- **Deploy shape:** native binary linked against `wasmos-runtime`
  (static, or as a dylib for split-binary bootstrappers).
- **Status:** shipped. Composes via `wac plug` with any
  `wasmos:runtime`-consuming guest.

### `adapter-wamr`

- **Backend:** WAMR (Rust bindings via `crates/host-wamr`)
- **Driver WIT:** `host:wamr` (7 interfaces — module, instance,
  native-symbols, aot, wasi, runtime, types)
- **Native host:** `crates/host-wamr` — WAMR bindings; opt-in via
  the workspace `wamr` feature.
- **Deploy shape:** native binary linking `wasmos-runtime` +
  `host-wamr`.
- **Status:** stub adapter with honest not-yet errors for
  component-model operations. Proves the frontend/backend split;
  fills in as demand arises.

### `adapter-js`

- **Backend:** V8 (browser, workerd, Node — any modern JS runtime)
- **Driver WIT:** `host:js@0.1.0` (5 interfaces — engine, store,
  component, types, features)
- **JS host:** [`@tegmentum/wasmos-host-js`](https://github.com/tegmentum/wasmos-host-js)
  provides the shared `host:js` implementation; consumed by
  `wasmbrowsers` and `wasmworkers`.
- **WASI provider:** [`@tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill).
- **Deploy shape:** composed component transpiled by jco at build
  time, bundled into either the browser page (`wasmbrowsers`) or the
  Cloudflare Worker (`wasmworkers`).
- **Status:** shipped. Nested-component instantiation works in both
  browsers and workerd; nested guests with WASI imports and runtime
  jco are the two remaining wiring points.

The wasmtime backend is the reference: everything else measures
consistency against how wasmtime interprets the portable frontend.

## Where to start

- **See it run in a browser.** Follow
  [`wasmbrowsers` README](https://github.com/tegmentum/wasmbrowsers#quick-start).
  Under a minute from `npm install` to a `run() → 42` demo.
- **See it run on Cloudflare Workers.** Follow
  [`wasmworkers` README](https://github.com/tegmentum/wasmworkers#getting-started).
- **Read a portable control plane.**
  [`examples/guest-demo-portable`](../examples/guest-demo-portable/src/lib.rs)
  is 40-ish lines and imports `wasmos:runtime` only. No wasmtime
  references in its type graph.
- **Read a portable control plane that LOADS another component.**
  [`examples/guest-demo-loader`](../examples/guest-demo-loader/src/lib.rs)
  fetches nested bytes and invokes `add(20, 22) → 42` through the
  portable API. This is the shape most control planes take in
  practice.
- **Read the reference admission controller.**
  [`examples/guest-demo-admission`](../examples/guest-demo-admission/src/lib.rs)
  exports `wasmos:admission` and imports nothing runtime-related —
  pure policy.
- **Read the design context.** [`docs/design-space.md`](design-space.md)
  places wasmos in the docker × wasmOS design space and calls out the
  trust-anchor and storage-substrate forks.

## Contribution model

- **Conventional Commits.** Format described at
  <https://www.conventionalcommits.org/en/v1.0.0/>. Short type prefix
  (`feat`, `fix`, `docs`, `refactor`, `chore`, `test`, `ci`),
  imperative subject, optional scope.
- **Small commits per logical unit.** Match the tone of recent
  history — WIP and rebase locally rather than piling multi-concern
  commits.
- **No emoji in commits or code.** No mention of AI assistants
  (Claude, Copilot, etc.) in commits or PR descriptions.
- **License scope.** Contributions are dual-licensed under MIT and
  Apache-2.0 (see individual repo LICENSEs for details on which repo
  ships which). The JS-side repos are MIT-only; the Rust workspace is
  MIT OR Apache-2.0.
- **WIT changes are ecosystem changes.** Any change to a `wasmos:*`
  or `host:*` package's public surface needs coordinated updates in
  the adapters that import it, the reference guests that consume it,
  and any hosts that implement it. Bump the WIT package version;
  don't reshape silently.
- **Cross-repo CI.** The wasmos workspace ships a nightly cross-repo
  triangle CI job that consumes the latest `wasmbrowsers` +
  `wasmworkers` + `wasmos-host-js` against `wasmos` `main` — treat
  its output as the "does everyone still agree?" signal.

## License

- **`wasmos`** (this repo) — MIT OR Apache-2.0
- **`wasmos-host-js`** — MIT
- **`wasmbrowsers`** — MIT
- **`wasmworkers`** — MIT
- **`wasi-polyfill`** — see the [wasi-polyfill LICENSE](https://github.com/tegmentum/wasi-polyfill/blob/main/LICENSE)
