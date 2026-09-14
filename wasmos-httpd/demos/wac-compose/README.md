# WAC compose demo — one composed `wasi:http/proxy` from N components

Static, build-time composition of multiple WebAssembly components into
one `wasi:http/proxy` artifact using [WAC][wac] (WebAssembly
Compositions). The composed `.wasm` runs on any `wasi:http` host —
`wasmos http serve`, `wasmtime serve`, Cloudflare, a browser
Service Worker with a `wasi:http` shim — with **zero host-side
changes**. Router logic is another (tiny) component that imports
handlers from the leaves.

This is a **spike + documentation**, not a `wasmos` subcommand. It
demonstrates the pattern round-5's Option-3 investigation named as
the path forward for multi-component composition, and documents the
one WIT-level limitation that shapes the design.

[wac]: https://github.com/bytecodealliance/wac

## What it composes

```
                          composed.wasm
                       ┌───────────────────┐
   wasi:http/proxy ──▶ │      router       │  ── /greeter/* ─▶ greeter (leaf)
       (host)          │  (path dispatch)  │  ── /status*   ─▶ status  (leaf)
                       │                   │  ── else       ─▶ 404
                       └───────────────────┘
```

Three components go in:

| Component                    | WIT world                                                 | Exports                                     | Imports                        |
| ---------------------------- | --------------------------------------------------------- | ------------------------------------------- | ------------------------------ |
| `wac-compose-greeter` (leaf) | `wasmos:compose/greeter-leaf`                             | `wasmos:compose/greeter-handler`            | `wasi:http/types`, `wasi:io/*` |
| `wac-compose-status` (leaf)  | `wasmos:compose/status-leaf`                              | `wasmos:compose/status-handler`             | `wasi:http/types`, `wasi:io/*` |
| `wac-compose-router`         | `wasmos:compose/router` (`include wasi:http/proxy@0.2.12`) | `wasi:http/incoming-handler@0.2.12`         | both custom handlers + wasi:*  |

`wac compose` wires the two leaf exports into the router's two
custom-handler imports and emits `dist/composed.wasm`, whose world
matches `wasi:http/proxy`.

## Prerequisites

- `rustup target add wasm32-wasip2` (auto-installed by `build.sh`)
- `wac` CLI 0.7+ — install with `cargo install wac-cli` if missing
- `wasmos` CLI from this repo (`cargo build --release -p wasmos-cli`
  at the repo root) if you want to serve the composed artifact

## Build

```bash
cd demos/wac-compose
./build.sh
```

Produces `dist/composed.wasm` (~230 KB in this tree).

## Run and verify

```bash
# From the repo root, or with the absolute path to composed.wasm:
../../target/release/wasmos http serve dist/composed.wasm \
  --listen 127.0.0.1:8096

# In another shell:
curl http://127.0.0.1:8096/greeter         # → "hello from greeter"
curl http://127.0.0.1:8096/greeter/hi      # → "hello from greeter"
curl http://127.0.0.1:8096/status          # → "ok"
curl http://127.0.0.1:8096/status/whatever # → "ok"
curl -i http://127.0.0.1:8096/nope         # → 404 "no route for /nope..."
```

Confirm the composed artifact really is a `wasi:http/proxy`:

```bash
wasm-tools component wit dist/composed.wasm | head -20
# world root {
#   import wasi:io/poll@0.2.12;
#   ...
#   export wasi:http/incoming-handler@0.2.12;
# }
```

The custom `wasmos:compose/*` interfaces are gone — they're internal
to the composed component, satisfied by the leaves at compose time.

## The composition itself (`compose.wac`)

```wac
package wasmos:composed@0.1.0;

let greeter = new wasmos:greeter { ... };
let status  = new wasmos:status  { ... };

let composed = new wasmos:router {
  greeter-handler: greeter.greeter-handler,
  status-handler:  status.status-handler,
  ...
};

export composed...;
```

`--dep <pkg>=<path>` on the CLI maps each package name to a concrete
built `.wasm`; see `build.sh` for the invocation.

## The limitation you'll hit if you skip the custom interfaces

**Two stock `wasi:http/proxy` components cannot be composed by a
naive router.** WIT interfaces are identified by their full package
path, so a router world cannot import
`wasi:http/incoming-handler@0.2.12` twice — the second import
collides with the first, and no such router world compiles.

Reproducing with two copies of `wasmos-app-axum` as leaves:

```bash
wac plug \
  --plug ../../target/wasm32-wasip2/release/wasmos-app-axum.wasm \
  --plug ../../target/wasm32-wasip2/release/wasmos-app-axum.wasm \
  ../../target/wasm32-wasip2/release/wasmos-app-axum.wasm \
  -o /tmp/naive.wasm
# error: the socket component had no matching imports for the plugs
# that were provided
```

The workaround — implemented here — is:

1. Declare two custom interfaces (`greeter-handler`, `status-handler`)
   with the exact function shape of `wasi:http/incoming-handler`.
2. Build each leaf against a world that exports its custom interface,
   not the standard one.
3. The router imports both custom interfaces and re-exports the
   standard `wasi:http/incoming-handler`.

Trade-off: leaves are no longer independently runnable as
`wasi:http/proxy` components on their own — they only make sense
inside a composition that provides a router. If you want the leaves
to *also* be standalone-runnable proxies, wrap them in a
custom-interface adapter component per leaf (that adapter imports
`wasi:http/incoming-handler` from the original proxy and re-exports
the custom interface). That's out of scope for this spike.

See `naive-attempt.wac` for the full deadend-with-recipe.

## Layout

```
demos/wac-compose/
├── README.md            ← this file
├── build.sh             ← one-command build (leaves + router + wac compose)
├── compose.wac          ← the working composition
├── naive-attempt.wac    ← documented failed attempt (round-5 limitation)
├── Cargo.toml           ← standalone workspace (does NOT touch root workspace)
├── crates/
│   ├── greeter/         ← leaf: wasmos:compose/greeter-handler
│   ├── status/          ← leaf: wasmos:compose/status-handler
│   └── router/          ← router: imports both, exports wasi:http/incoming-handler
├── wit/
│   ├── compose.wit      ← all three custom worlds + two custom handler interfaces
│   └── deps/            ← wasi:{http,io,clocks,random,cli,filesystem,sockets} v0.2.12
└── dist/                ← build.sh output (composed.wasm)
```

## Why this is worth having

- Router logic lives outside the leaves — a new leaf is a new
  component, not a code change to the router.
- Each leaf ships its own dependencies and its own bug surface.
  Static composition trims dead code at the boundary the same way
  linking does for native code.
- Composed output is a normal `wasi:http/proxy` — the wasmos host
  needs zero changes to serve it; any conformant `wasi:http` runtime
  can serve it too.
- The path from a small demo like this to a real dispatch mesh is
  additive: add more leaves, extend `compose.wac`, extend the router.
  No re-plumbing of the host.
