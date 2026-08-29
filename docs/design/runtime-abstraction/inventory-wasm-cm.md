# Phase 0 inventory — `wasm-cm`

- **Repo:** `~/git/wasm-cm`
- **Scan date:** 2026-08-26
- **Scope:** `.rs` files (excluded `.claude/worktrees/`, `target/`)
- **Raw matches:** 459 lines mention `wasmtime::` across 48 files
- **`wasmtime_wasi::*` / `wasmtime_wasi_http::*`:** none used (single doc-comment mention at `hosts/rust-cm/src/lib.rs:79`)

## Cargo.toml pins

All nine entries are `wasmtime = { version = "48.0.0", default-features = false, features = [...] }` (no `wasmtime-wasi*` deps anywhere in the tree).

| file | line | features |
|---|---|---|
| `adapters/wasmtime-core/Cargo.toml` | 26 | `cranelift, runtime, std, gc, gc-drc` |
| `crates/wasmcm-adapter-gen/Cargo.toml` | 21 | `cranelift, runtime, std` |
| `crates/wasmcm-transpile/Cargo.toml` | 19 | `cranelift, runtime, std, gc, gc-drc` |
| `hosts/rust/Cargo.toml` | 12 | `cranelift, runtime, std, gc, gc-drc` |
| `hosts/rust-cm/Cargo.toml` | 12 | `cranelift, runtime, std, gc, gc-drc, component-model` |
| `hosts/wasmtime-core/Cargo.toml` | 20 | `cranelift, runtime, std, gc, gc-drc` |
| `hosts/wasmtime-native/Cargo.toml` | 16 | `cranelift, runtime, std, gc, gc-drc, component-model` |
| `hosts/wasmcm-tools-guest/Cargo.toml` | 20 | `cranelift, runtime, std, gc, gc-drc, component-model` |
| `tests/differential/Cargo.toml` | 36 | `cranelift, runtime, std, component-model, gc, gc-drc` |

`crates/wasmcm-runtime-api/Cargo.toml:17` explicitly documents "portable crate stays lean (no wasmtime dep pulled through)" — the abstraction crate already deliberately avoids the dependency.

## `wasmtime::component::bindgen!` blocks

Exactly **one** invocation across the whole repo:

| file | line | world | path |
|---|---|---|---|
| `hosts/rust-cm/src/lib.rs` | 61 | `wasmcm-host-full` | `wit` |

Every CM `add_to_linker` / `HasData` / `drop` impl in the tree is downstream of this single site. Two additional matches (`hosts/rust-cm/src/lib.rs:56`, `hosts/rust-cm/src/embedder.rs:11`) are doc-comment references to the macro.

## Category rollup

| category | rows | note |
|---|---:|---|
| core-modules | ~90 | `Module`, `Func`, `Instance`, `Memory`, `Table`, `Global`, `Caller`, `Extern*`, `Mutability`, `AsContext*` |
| **error** | ~65 | largest single leak surface — `wasmtime::Result`/`Error` in host method returns |
| linking | ~55 | `Linker::new`, `add_to_linker`, `Func::new`/`Func::wrap` trampolines |
| instantiation | ~35 | `Store::new`, `Linker::instantiate`, `Instance::new` |
| types | ~35 | `Val`, `ValType`, `FuncType`, `TypedFunc`, `V128`, `HeapType`, `RefType`, `ExternRef`, `Rooted` |
| engine | ~30 | `Engine`, `Config`, feature knobs |
| compilation | ~24 | `Module::new`/`from_binary`, `Component::from_binary` |
| resources | ~14 | `component::{Resource, ResourceTable}` + 9 `drop` impls |
| component-model (pure) | ~9 | `component::HasData`, other CM-only imports |
| bindgen-macro | 1 | one bindgen! + 2 doc-only mentions |
| **wasi / async / fuel / epochs / memory-limits / serialization / caching / debugging / profiling** | **0** | not exercised anywhere |
| other (doc comments) | ~18 | rustdoc references, no runtime coupling |
| **Total** | **~459** | |

Zero advanced-runtime feature usage. The actual API surface is narrow: `Engine/Config`, `Store`, `Module` (core) + `Component` (CM), `Linker` (core + CM), `Func::{new, wrap}`, `Instance`, `Memory/Table/Global`, `Caller`, `Val/ValType/FuncType/ExternType`, `Extern`, `Mutability`, `TypedFunc`, `Trap`, `Error`, `Result`, `component::{Resource, ResourceTable, HasData}`, and one `bindgen!`. **That is the entire surface any replacement abstraction has to satisfy for wasm-cm.**

## Files with heaviest usage (top 10)

| rank | file | hits |
|---:|---|---:|
| 1 | `crates/wasmcm-adapter-gen/tests/roundtrip.rs` | 78 |
| 2 | `hosts/rust-cm/src/lib.rs` | 67 |
| 3 | `tests/differential/src/wast.rs` | 46 |
| 4 | `adapters/wasmtime-core/src/engine.rs` | 39 |
| 5 | `hosts/rust-cm/src/component_runtime.rs` | 19 |
| 6 | `hosts/wasmtime-native/src/lib.rs` | 17 |
| 6 | `hosts/rust-cm/src/resources.rs` | 17 |
| 8 | `hosts/rust/src/primitives/transport.rs` | 16 |
| 9 | `hosts/rust/src/primitives/callback.rs` | 15 |
| 10 | `adapters/wasmtime-core/src/handle.rs` | 12 |

## wasmtime-as-engine vs wasmtime-as-type-shim (per crate)

### As an execution engine (compile + instantiate + link)

| crate | features | role |
|---|---|---|
| `adapters/wasmtime-core` | `cranelift, runtime, std, gc, gc-drc` | ADR-002 adapter — implements `HostEngine` on top of wasmtime's core-Wasm API (`Module::new`, `Store`, `Linker`, `Func::new` trampolines, `Instance`). No `component-model` feature. Reference engine driver. |
| `hosts/rust` (`wasmcm-host`) | same | Core-Wasm host — builds `Engine`, `Store<HostState>`, `Linker<HostState>`, installs primitives via `Func::new / Caller`. Loads runtime-guest as a core module, `TypedFunc` calls. Pure engine consumer. |
| `hosts/rust-cm` (`wasmcm-cm-host`) | +`component-model` | CM host — builds `Engine`, `Store`, `Linker` (core + component), owns the sole `bindgen!` site. Also drives the dispatcher registry with `Func::new`. Full engine driver + bindgen owner. |
| `hosts/wasmtime-core` | (no CM) | Thin core-Wasm wrapper — exposes `Engine`+`Instance` via `HostedLinker`. Documented as "raw-core substrate". |
| `hosts/wasmtime-native` | +`component-model` | Native CM baseline — `Component::from_binary` + `Linker::instantiate` + `component::Val` marshalling. The "reference native path" wasmos exists to *replace*. |
| `crates/wasmcm-adapter-gen` | (no CM, no gc) | Test-scope only — 78 hits all inside `tests/roundtrip.rs`. Not runtime code. |
| `crates/wasmcm-transpile` | +`gc, gc-drc` (no CM) | Test-scope only — hits confined to `tests/smoke.rs`. |

### As a type shim (interop with rust-cm bindgen output)

| crate | note |
|---|---|
| `hosts/wasmcm-tools-guest` | `tests/parity.rs` uses `Config/Engine/Store/Linker/Val` + `component::{Instance, Func}` as a CM oracle. Test-scope engine dep. |
| `tests/differential` | Whole crate exists to diff wasmtime's native CM against the wasmcm portable path (`Cargo.toml:14` explicitly). `src/wast.rs` drives the core-Wasm oracle; `src/oracle.rs` drives the CM oracle. Engine dep as a diff target, not a consumer. |

### Doc-only mentions (no dep at all)

| crate | evidence |
|---|---|
| `crates/wasmcm-runtime-api` | Doc mentions of `wasmtime::component::*`, `wasmtime::Component`. Cargo.toml says "no wasmtime dep pulled through". |
| `crates/wasmcm-selector` | Doc-only mentions. |
| `crates/wasmcm-runtime-guest` | Doc-only mentions. |
| `hosts/wamr-cm` | One doc comment (`resources.rs:246`); no wasmtime dep. |

## Distinctions the ADR should flag

1. **Single bindgen! site.** `hosts/rust-cm/src/lib.rs:61` is the only `wasmtime::component::bindgen!` in the whole tree. Every CM `add_to_linker` / `HasData` / `drop` impl in the repo is downstream of it. That one file is the entire wasm-cm CM-bindgen surface.
2. **`hosts/wasmtime-native` is the canonical "replace-me" target.** It is the smallest, most direct wasmtime CM consumer (17 hits, all in `src/lib.rs`) — a clean before/after benchmark for whatever the LTS adapter emits.
3. **`adapters/wasmtime-core` and its handle/dispatcher siblings ARE the intended wasmtime-backed adapter.** Their ~50 hits are the "wasmtime-driver" implementation of `HostEngine` — the goal is not to remove them but to move them behind the wasmos runtime API.
4. **`hosts/rust` is a pure core-Wasm consumer** (no CM feature). Its ~50 hits are the "core-Wasm hosting" pattern — the wasmos runtime API must not force a CM-only abstraction; the core-Wasm surface has to survive.
5. **`wasmtime::Result` / `wasmtime::Error` is the biggest single leak — ~65 rows.** Every `install_*` primitive and every host method in `rust-cm/src/component_runtime.rs` returns `wasmtime::Result<...>`. The runtime API needs a first-party `Result`/`Error` alias (or `anyhow::Result` shim) that adapters can translate to.
6. **No advanced-runtime features are used anywhere.** No fuel, no epochs, no `StoreLimits`, no async, no WASI, no `serialize`/`precompile`, no cache, no profiling. wasm-cm's actual API needs are the narrow set listed in the category rollup — the runtime API surface required to satisfy this repo can be small.
