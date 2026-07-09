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

The library is built as both `rlib` and `dylib` — see [Linking wasmtime]
(#linking-wasmtime) below for how to choose.

## Versioning

The WIT package is at `host:wasmtime@0.8.0`. The middle digit tracks
breaking changes to the WIT surface — additions to enums, resource
signature changes, interface reorganizations. A stable 1.0 is deferred
pending upstream wasmtime stability across a few releases and a second
real embedder.

### Compatibility with wasmtime

The WIT surface and the underlying wasmtime crate version are tracked
independently. A wasmtime patch bump doesn't automatically become a WIT
bump; a WIT change doesn't necessarily follow a wasmtime change.

| host:wasmtime | tracks wasmtime | notes |
|---|---|---|
| **0.8.x** (current) | 46.0.1 | Adds `runtime-info` interface. |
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

`wasmtime-wit-impl` depends on the `wasmtime` Rust crate. It does NOT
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
`libwasmtime_wit_impl.dylib`. Two constraints:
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
rebuilding the bootstrapper. But `wasmtime-wit-impl` currently targets
the Rust API of the wasmtime crate. A `wasmtime-wit-impl-c` retargeting
the C API is real work — a possibility for consumers who need runtime
version swap (e.g. a version-manager style bootstrapper), not
something this repo ships.

The right pick depends on the embedder:

| Use case | Pick |
|---|---|
| Native embedder shipping one binary | Static |
| Bootstrapper + separately-managed runtime, same toolchain | Rust dylib |
| Version-manager style (swap runtime at runtime) | C API + dlopen (future work) |

## License

MIT OR Apache-2.0.
