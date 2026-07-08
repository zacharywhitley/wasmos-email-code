# wasmtime-wit

A WIT interface that lets a WebAssembly guest drive wasmtime itself — the
guest compiles modules, builds stores, links imports, instantiates, and
calls exports. All from inside a sandbox.

This is `host:wasmtime@0.7.0` — 22 interfaces, capability-scoped, backed
by wasmtime 46.0.1.

## Why

Native embedders already have wasmtime's Rust API. The point of the WIT
surface is that the code driving the runtime is itself a WASM component
running under wasmtime — so it inherits every guarantee wasmtime gives
you: memory-safe, deterministic under fuel, cooperatively schedulable,
capability-restricted.

You end up with a runtime-in-a-runtime. The outer wasmtime hosts a
"controller" component that decides what to load, what to link, when to
yield, when to trap. The controller cannot escape its sandbox. Its
guests cannot escape theirs.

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
use wasmtime_wit_impl::{HostState, add_to_linker, caps};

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

## Layout

```
wit/                     22 WIT interfaces + world.wit
src/lib.rs               ~2100 LOC host implementation
tests/phase1.rs          28 lib tests
wasmtime-cli/            Async tokio-current-thread runner
  src/main.rs            The reference embedder
  tests/smoke.rs         10 CLI smoke tests
guest-demo/              cargo-component proof-of-concept guest
```

## Versioning

The WIT package is at `host:wasmtime@0.7.0`. The middle digit tracks
breaking changes to the WIT surface — additions to enums, resource
signature changes, interface reorganizations. A stable 1.0 is deferred
pending upstream wasmtime stability across a few releases and a second
real embedder.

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

## License

MIT OR Apache-2.0.
