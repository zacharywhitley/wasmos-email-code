# wasi-rs

**A portable, WASI 0.2 (+ 0.3 in progress) implementation as Rust Wasm
— with a ~30-op Java shim as the only host-native surface.**

`wasi-rs` is a companion project to
[wasm-cm](https://github.com/tegmentum/wasm-cm). It answers the
question "how does an application running through WasmCM on Endive
satisfy its `wasi:*@0.2` imports without breaking Endive's zero-native
promise?"

The answer is a *sandwich*.

## The sandwich

```
              +------------------------------------------------+
              |  application component (Rust / C / Zig / Go)   |
              |  imports wasi:cli, wasi:clocks, wasi:filesystem|
              |  wasi:io, wasi:random, ...                     |
              +------------------------+-----------------------+
                                       |  wasi:* @0.2
                                       v
              +------------------------------------------------+
              |  wasi-p2-* Rust crates (this repository)       |
              |  compiled to wasm32-unknown-unknown            |
              |  implement wasi:* semantics in guest Wasm      |
              +------------------------+-----------------------+
                                       |  wasip2:host/primitives
                                       |  (~30 leaf ops in
                                       |   wit/host-primitives.wit)
                                       v
              +------------------------------------------------+
              |  Java Endive shim (adapters/endive)            |
              |  implements host-primitives against JVM stdlib |
              |  no native code, no JNI                        |
              +------------------------+-----------------------+
                                       |  Endive core-Wasm API
                                       v
              +------------------------------------------------+
              |  Endive JVM core-Wasm runtime                  |
              +------------------------+-----------------------+
                                       v
              +------------------------------------------------+
              |  the JVM                                       |
              +------------------------------------------------+
```

**Two things are true simultaneously:**

1. All the WASI *semantics* (descriptors, streams, poll, wasi:cli, the
   error taxonomy, resource lifetimes, `fs-read` retry loops) live in
   the Rust crates above the boundary. When they're wrong, they're
   wrong for every host at once and fixed for every host at once.
2. The host only has to implement ~30 opaque leaves: "read n bytes
   from stdin," "give me the current UTC nanoseconds," "open this
   path," "count environment variables." None of them know what WASI
   is.

If that sounds familiar, it should. It is exactly the WasmCM thesis
(ADR-001, ADR-002) applied to WASI instead of to the Component Model
itself.

## Relationship to wasm-cm

| Concern                          | wasm-cm                      | wasi-rs                       |
| -------------------------------- | ---------------------------- | -------------------------------- |
| Portable-Wasm layer implements   | Component Model              | WASI 0.2                         |
| Bottom-boundary WIT              | `wasmcm:host/core-engine`    | `wasip2:host/primitives`         |
| Reference host implementation    | `adapters/endive`            | `adapters/endive`                |
| Boundary discipline ADR          | `docs/decisions/ADR-002-...` | `docs/architecture.md` (mirror)  |
| First-class engine target        | Endive                       | Endive                           |
| Cross-language ambition          | Any core-Wasm runtime        | Any core-Wasm runtime            |

`wasi-rs` does **not** depend on `wasm-cm` at build time. In an
end-to-end deployment they compose: an application component is
loaded by WasmCM, whose canonical-ABI-lowered core-Wasm imports of
`wasi:*` resolve to the exports of the `wasi-p2-*` modules built out
of this repository, which in turn import `wasip2:host/primitives`
resolved by this repository's Endive shim.

## Relationship to `packages/wasi-plugins/`

Post-consolidation wasmos ships two WASI Preview 2 implementations
that sit on **different sides** of the boundary — they are peers, not
duplicates:

| Layer          | Where                        | Language | Consumer                                                                              |
| -------------- | ---------------------------- | -------- | ------------------------------------------------------------------------------------- |
| Guest-side     | `wasi-rs/crates/wasi-p2-*`   | Rust     | wasm application components importing `wasi:*` — compiled to wasm32 and linked in.    |
| JS host-side   | `packages/wasi-plugins/`     | JS/TS    | The `packages/runtime-guest-bridge/` scaffolding when a wasm-cm runtime-guest runs in a browser / Node host and needs a JS-native `wasi:*` implementation to satisfy its imports. |

Same WASI 0.2 surface, two directions of the sandwich. The Rust guest
implementations are portable Wasm that can run anywhere; the JS
implementations exist for hosts that cannot supply their own
`wasi:*@0.2` (browsers, workers, Deno) and instead answer the
runtime-guest driver's byte-frame protocol from JS.

## Repository layout

```
wasi-rs/
  Cargo.toml               workspace root
  rust-toolchain.toml      pinned stable + rustfmt + clippy + wasm target
  justfile                 build recipes
  docs/architecture.md     the sandwich in depth
  wit/
    host-primitives.wit    the ~30-leaf bottom-boundary WIT
    wasi/                  vendored WASI 0.2.3 WIT snapshot
  crates/
    wasi-p2-common/        shared types + extern "C" host-primitives bindings
    wasi-p2-cli/           wasi:cli/environment + wasi:cli/exit
    wasi-p2-clocks/        wasi:clocks/monotonic-clock + wall-clock
    wasi-p2-random/        wasi:random/random
    wasi-p2-io/            (stub for the follow-on work)
    wasi-p2-filesystem/    (stub for the follow-on work)
  adapters/endive/         Java Maven module: host-primitives on the JVM
  examples/hello-wasi/     smallest useful component that touches the sandwich
```

## Build

Prerequisites: a stable Rust toolchain with the
`wasm32-unknown-unknown` target (installed automatically by the pinned
`rust-toolchain.toml`), Java 11+, Maven 3.8+, and — optionally —
[`just`](https://github.com/casey/just).

```sh
# Cross-compile every wasi-p2-* crate to wasm32.
just build-wasm            # or: cargo build --workspace --target wasm32-unknown-unknown --release

# Java shim: compile.
just mvn-compile           # or: (cd adapters/endive && mvn -q compile)

# End-to-end shape-proof: builds the wasm, runs the Java smoke test
# that loads wasi-p2-clocks.wasm on top of Endive and asserts monotonic
# time advances between two calls.
just e2e
```

The Java test suite is designed to be *safe* on a fresh checkout: if
`target/wasm32-unknown-unknown/release/wasi_p2_clocks.wasm` isn't
present, the end-to-end test is skipped, not failed.

## Status

Scaffold. `wasi-p2-clocks` is a full, working end-to-end proof; the
other wasi-p2-* crates in this repository have interface files, a
`Cargo.toml`, and either a real (cli, random) or a stub (io,
filesystem) implementation. See
[`docs/architecture.md`](docs/architecture.md) for what belongs
where and why.

### wasip3 WITs (Phase 2 of the wasip3 support plan)

`wit/wasip3/` vendors WASI 0.3 WIT sources alongside `wit/wasi/`
(WASI 0.2). Six families vendored: `cli`, `clocks`, `filesystem`,
`http`, `random`, `sockets`. Pinned to upstream
[`WebAssembly/WASI@640801790e197bac5f35cdc84ee592cf9a0eafd3`](https://github.com/WebAssembly/WASI/tree/640801790e197bac5f35cdc84ee592cf9a0eafd3/proposals)
(2026-07-21).

wit-js-bindgen accepts each family's world (`imports` for
cli/clocks/filesystem/random/sockets, `service` for http). Cross-package
deps are wired via symlinks under each family's `deps/` (cli depends
on clocks/filesystem/random/sockets; filesystem/sockets/http depend
on clocks; http additionally on cli/random). `wasi-p3-*` Rust crates
are Phase 3 (not yet landed).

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
| [`tegmentum/wasmbrowsers`](https://github.com/tegmentum/wasmbrowsers) | WasmOS on browsers — deploy target, Playwright cross-browser tests |
| [`tegmentum/wasmworkers`](https://github.com/tegmentum/wasmworkers) | WasmOS on Cloudflare Workers — deploy target, workerd tests |
| [`tegmentum/wasi-rs`](https://github.com/tegmentum/wasi-rs) | **This repo** — portable Rust WASI 0.2; wasm-cm's ADR-001 pattern applied to WASI |
| [`tegmentum/wasi-polyfill`](https://github.com/tegmentum/wasi-polyfill) | WASI 0.2 surface for JS runtimes (migrating to modular wasm components) |

## WIT conventions

Shared style rules for the tegmentum WIT families live at
[browser-wit/docs/wit-conventions.md](https://github.com/tegmentum/browser-wit/blob/main/docs/wit-conventions.md).

## Licence

Apache-2.0 (see [`LICENSE`](LICENSE)).
