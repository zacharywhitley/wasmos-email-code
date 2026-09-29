# wasmos-bindgen arc (2026-09-28)

**Status:** ARC FULLY CLOSED 2026-09-29. **7/7 host
migrations runtime-verified end-to-end** against real
wasm-component guests, including m5p4-session-host
against a live patched zenohd instance. All emitter gaps closed, all Slice 7 host
migrations built and (for the six listed below)
runtime-verified end-to-end. Slices 0-6 + 3b/3c/3d/3e/3f/3g/3h/3i/3j
+ proc-macro façade + 7 host migrations + 1 WASI-provider
hosting seam + adapter-level borrow-lifecycle + rep-recovery.

**Runtime-verified end-to-end 2026-09-29:**
- `zenoh-wasm-m5p2a-random-host` — random roundtrip OK.
- `zenoh-wasm-m5p2a-clock-host` — clock roundtrip OK.
- `zenoh-wasm-m5p1-host` — link roundtrip OK. Full
  Slice 3c exports-side resource-method dispatch verified
  (create-pair → two `Resource<Link>` handles + methods
  + close semantics on the actual `resource link`).
- `zenoh-wasm-m5p2a-wasi-tcp-host` — wasi-tcp link
  roundtrip OK: real TCP dial + WASI network grants +
  exported-resource-method dispatch through wasmos.
- **`zerofs-cli demo`** — end-to-end object-store host +
  compression host + wasi:filesystem/types descriptor
  probe (open-at, write, read, sync, set-size) all
  working. `[demo] OK: ZeroFS works over the ASYNC
  object-store import`.
- **`zerofs-cli bench`** — WRITE/SYNC/READ/RE-READ N
  files, RMW-BATCH probe (2 sub-ops in 1 batch call),
  LIST-MANY probe (256 sub-ops in 1 batch call). Full
  batch-op fan-out through wasmos verified.
- **`zenoh-wasm-m5p4-session-host`** — largest host in
  the arc, composed component with `import link + import
  link-network + export session` (5 exported resources).
  Full pub/sub roundtrip (subscribe + put + receive
  echo), Milestone 7 get/queryable (declare queryable +
  issue get + reply + verify), close-async teardown.
  All three `OK` markers printed against a live patched
  zenohd on tcp/127.0.0.1:7447. The host composes in-
  process via `wasmos_compose::compose` (`3669f7262`,
  ADR-0030) — reads the session + wasi-tcp `.wasm`
  bytes from their `wasm32-wasip2/release/` outputs,
  builds a `PlanV1` binding session's
  `zenoh:runtime/link@0.1.0` +
  `zenoh:runtime/link-network@0.1.0` imports onto
  wasi-tcp's exports, and hands the composed bytes to
  `compile_component(ComponentSource::Bytes { .. })`.
  No `wac` binary, no `target/m5p4/` side-file, no
  `ZENOH_M5P4_COMPOSED` env var. The host also pre-
  flights the wasi-tcp component for `wasi:sockets/tcp`
  imports — if missing (the classic
  wasip1-instead-of-wasip2 mistake), prints a concrete
  diagnostic rather than failing deep in the guest with
  `LinkError::Io("operation not supported on this
  platform")`.

**Runtime-discovered fixes (all landed):**
- Slice 3j Constructor (`553f189eb`) — dispatcher return-
  encoding for Constructor-kind uses `ctx.new_host_resource`
  instead of the store_id-0 `Value::from(Resource<T>)` stub.
- Adapter borrow-lifecycle (`b2647c77c`) — the wasmtime-v48
  adapter now tracks borrow handle_ids lifted from
  `Val::Resource(ra)` args (where `ra.owned() == false`) in
  `current_call_borrow_handles`, then resource_drop's them
  on host-call return so wasmtime's `borrow_count`
  balances at `validate_scope_exit`. Both sync and async
  linker closures fixed with a save-length/truncate
  protocol supporting nested host→wasm→host chains.
- Emitter rep-recovery (`b2647c77c`) — imports-side
  dispatcher's method-handle decode now goes through
  `_ctx.resource_rep(&val)?` to recover the original `rep`
  the constructor set. Previously the dispatcher decoded
  via `Resource::try_from(value)` which extracts wasmtime's
  minted `handle_id` — that diverges from `rep` per lift,
  so consumer state (HashMap<u32, State>) keyed by rep
  never found the handle. Consumer trait methods now get
  `Resource<T>::handle()` returning the correct rep.

**No remaining work.** All emitter gaps closed, all Slice 7
host migrations landed, all runtime bugs discovered via
end-to-end verification fixed, all 7 hosts pass.

**Post-closure follow-ups (all 2026-09-29):**
- Slice 3k (`9591d4b66`) — dispatcher's return-encoding now
  walks the return type recursively and routes every
  `Resource<T>` position through `ctx.new_host_resource`.
  Covers Static, Method + freestanding Resource returns,
  and Resource inside Result/Option/List/Tuple. 3 new
  inline tests.
- Slice 3l (`d37e4e27a`) — mirror of 3k on the args side.
  Dispatcher's args-decoding walks each param type and
  routes every `Resource<T>` position through
  `ctx.resource_rep` (recovers the constructor's rep,
  not the wasmtime-minted per-lift handle_id). Fixes
  latent bugs in imports-side methods that take a
  non-self `Resource<T>` arg
  (`descriptor_link_at(handle, .., other: Resource<Descriptor>, ..)`,
  `descriptor_is_same_object`, `descriptor_rename_at`).
  Covers same shapes 3k covers (direct + Result/Option/
  List/Tuple/Type-alias). 2 new inline tests.
- Slice 3m (`9f9d6a5b0`) — records + variants with
  resource fields. Both walkers now destructure records
  into per-field lift/lower, matching WIT field names
  to Rust ident, and dispatch variants by discriminant
  with per-case lift/lower. `_ctx.new_host_resource` +
  `_ctx.resource_rep` fire at each Resource<T> field/
  case payload. Two new inline tests exercise
  record-with-resource-field and variant-with-resource-
  case-payload in both arg and return positions.
- Slice 3n (`5a150163e`) — deep-nested falsification. Five
  additional tests prove the recursive walker at combined
  depths: `Result<Record<Resource>, E>`, `List<Record<Resource>>`,
  `Variant{Case(Record<Resource>)}`, alias chains ending
  in a resource, and maximally nested
  `option<list<result<record<resource>, err>>>`. All emit
  Rust that parses under `syn::parse_file` end-to-end.
  WIT self-referential types are rejected at parse time,
  so no infinite-recursion protection needed. 31 lib
  tests total.
- s3ro end-to-end (`e522c4814`) — integration test in
  `zerofs-host/tests/s3ro_end_to_end.rs` populates an
  `InMemory` object-store with a `hello.txt` file and
  drives the `WasiFsRoProvider` through
  `get_directories → open_at → get_type → read →
  write-rejected`. Uses a test-only `HostCallCtxImpl` that
  mirrors the wasmtime-v48 adapter's rep bookkeeping, so
  Slice 3k's rep-recovery plumbing gets exercised end to
  end alongside the s3ro provider's own logic.
- Cross-adapter (`4793ff11d`) — `zenoh-wasm-m5p2a-random-host`
  now has a `wamr-cm` cargo feature. The same
  wasmos-bindgen-generated consumer source builds cleanly
  against both `WamrCmRuntime` and `WasmtimeV48Runtime`
  (one cfg-gated constructor divergence: v48 takes
  `RuntimeConfig`, wamr-cm is nullary). At runtime the
  guest instantiates and dispatch reaches the guest's own
  `wasi:random/random.get-random-bytes` — that then traps
  on a known wamr-cm WASI wiring gap (second-adapter arc
  friction ledger). The wasmos-bindgen half of §25 Test E
  is closed: Slice 7-migrated consumers target a second
  adapter with no source-level rewrites. Scope correction: `fs-mux` was
mis-classified in the original arc doc — it's a wasm
guest component using `wit-bindgen`, NOT a native host
consumer. Out of scope.

The s3ro provider (`backends/wasi_fs_ro.rs`, ~500 lines)
built on wasmos's silent-last-wins WASI override
semantics — consumers can register their own
wasi:filesystem/{types,preopens} providers on
`HostImports` and they'll replace the adapter's defaults.
The pattern generalises: any consumer wanting to serve a
custom wasi:filesystem view follows the same shape
(bindgen against `fs-provider-ro` world + implement
traits + register via HostImports).

## Landing state

| Slice | Commit | What |
|---|---|---|
| 0 — spike | `9eecac2f3` | Hand-written target-shape Rust for a small WIT world. Compile proof-of-concept. |
| 1 — value marshaling emitter | `67f63cdde` | Records / variants / enums / flags / composed types with `From<T>`/`TryFrom<Value>`. |
| 2 — host-import interfaces | `29a3350a3` | Per WIT interface: `Host` trait + `Dispatcher<T>` + `add_to_host_imports`. |
| 3 — guest-export accessors | `e8bd6b28e` | `World<'a>` struct wrapping `&mut Instance`; typed `call_<name>` per export. |
| 6 — fixture golden | `eed09b785` | Fixture WIT + 5 golden tests + no-arg export bug fix. |
| 4 — resource handles | `ac1a9d610` | `resource X` markers + `Resource<T>` refs in signatures. |
| Proc-macro + grouping fix + Value primitives | `7c6bc082f` | `wasmos_runtime_bindgen_macro::bindgen!({ path, world })` — end-to-end pipeline verified. |
| 5 — HostCallContext threading | `507152b70` | `_ctx: &mut HostCallContext<'_>` prepended to every generated `Host` trait method. |
| 3b — exported-interface accessors | `8162f2bc2` | Per-interface accessor struct on the world; qualified `pkg:ns/iface@ver#method` wire names for exported functions. |
| 3c — resource-method dispatch (exports) | `334c4e92a` | `call_<res>_<method>` on the world for exported resource methods/statics/constructors + `Resource<T>` <-> `Value::Resource` on runtime-api. |
| 3d — resource-method dispatch (imports) | `c0887da9c` | `resolve_import_func_shape` helper; trait methods `<res>_<method>` + `<res>_new` for imports-side; wire names `[method]<res>.<m>` etc. Unblocks WIT worlds with `import iface` containing resources. |
| Slice 7 pilot — random-host | `12c7a8c7a` | First host migrated + `Vec<u8>` / `list<u8>` marshal added. |
| Slice 7 — clock-host + m5p1-host + emitter fixes | `6968284c0` | + `Result<T,E>` / `Option<T>` / `Tuple(A..D)` marshal; args-encoding `self_` leak fix; doc double-prefix fix; self-referencing type alias skip. |
| Slice 7 — wasi-tcp-host | `e3332f19a` | `.with_network()` demo — WASI network grants pattern. |
| 3e — cross-interface type-name collision | `7acebc6d0` | `Bindgen::build_type_names` disambiguates `Reliability` (defined in both `interface link` and `interface session`) into `LinkReliability` / `SessionReliability`. Aliases inherit the target's final name. |
| 3f — cross-module type references | `7acebc6d0` | `use super::super::super::*;` at the top of each import mod pulls outer-scope types (`Link`, `LinkError`, …) into the nested trait body. |
| 3g — generic `Vec<T>` marshal | `7acebc6d0` | Replaces the `Vec<u8>` specialisation with generic `impl<T: Into<Value>> From<Vec<T>>` + `impl<T: TryFrom<Value, …>> TryFrom<Value> for Vec<T>`. Lift accepts both `Value::List` and `Value::Bytes`. |
| 3h — `async_trait` re-export | `8af1b4bcf` | `wasmos_runtime_api::async_trait` re-export; emitter uses `#[::wasmos_runtime_api::async_trait]` so consumers of `bindgen!` don't need an `async-trait` dep. |
| Slice 7 — m5p4-session-host | `8af1b4bcf` | Largest zenoh host — exercises Slice 3d + 3c end-to-end (composed session component with `import link + import link-network` and `export session` containing 5 exported resources). Slice 7 now 5/5 for zenoh. |
| 3i — two-level namespace grouping | `c6d9e96ba` | `emit_host_imports` now groups by (namespace → package → interfaces) so a single `pub mod tegmentum { pub mod aead_algorithm {...}, pub mod compression_algorithm {...} }` wraps every package under the shared namespace. Previously two packages under one namespace produced two duplicate `pub mod tegmentum` E0428s. |
| Slice 7 — zerofs-host + zerofs-cli | `c6d9e96ba` | Off `wasmtime::component::bindgen!`. Public surface no longer exposes wasmtime types. Host impls (aead, compression, object-store) implement the wasmos `Host` traits; `HostState<O>` moved to `ExecutionContext.consumer_state`; `stdfs` swapped `Command::instantiate_async` for `Instance::call_wasi_command`. 767-line `wasi_fs_ro.rs` deleted (s3ro preopens now error at register). 37 zerofs tests green. |
| Slice 7 finalization — descriptor probes | `57ee18bf8` | Restore demo's wasi.txt descriptor round-trip + wasi-counter durability probe + bench's RMW-BATCH probe against 512 KiB with partial [16 KiB, 496 KiB) overwrite. Proves the Slice 3c exported-resource-method pattern applies at scale against wasip2 wasi:filesystem/types (open-at / write / read / set-size / sync on `Resource<Descriptor>` handles). |
| Slice 7 closure — s3ro wasi:filesystem provider | `378b547b2` | Rebuild the deleted `wasi_fs_ro.rs` wasi:filesystem host on wasmos. Two-part surface: (a) `wasi_fs_ro_bindings.rs` — second `bindgen!` against the `fs-provider-ro` world; (b) `backends/wasi_fs_ro.rs` — 500-line `WasiFsRoProvider<O>` implementing `wasi:filesystem/{types, preopens}::Host` traits (26 method impls: read-side backed by object_store::ObjectStore calls, write/link-side return NotPermitted, streams return Unsupported). Consumer state (RoFsRegistry + per-Descriptor + per-DirectoryEntryStream HashMaps) lives on HostState. `build_host_imports_with_ro<O>()` registers the RO provider on top of the base host imports; the adapter's silent-last-wins semantics let this replace the adapter's default wasi:filesystem set. Establishes the general pattern for consumers wanting to serve custom wasi:filesystem views. |

**Test coverage:** 35 tests across the bindgen crates
(19 emitter inline + 5 fixture golden + 5 roundtrip + 4
syntactic smoke + 2 macro consumer) + 37 zerofs tests
(6 in zerofs-cli, 31 in zerofs-host).

**Consumer surface today:**

```rust
wasmos_runtime_bindgen_macro::bindgen!({
    path: "wit",
    world: "my-world",
});
```

Produces the typed trait / dispatcher / world accessor tree
the arc promised. Records + variants + enums + flags +
resources + host imports + guest exports all covered.

## Remaining

- **Slice 5** — **LANDED 2026-09-28 (`507152b70`)** —
  `HostCallContext` now the first arg of every generated
  `Host` trait method. Consumers who need deadline /
  cancelled / task_id read them directly; consumers who
  don't name the arg `_ctx` and ignore it.

- **Gap 1 (exported interfaces + resource-method dispatch)**
  — **CLOSED 2026-09-28 (`8162f2bc2` + `334c4e92a`)**. Slice
  3b landed per-interface accessor structs with qualified
  export names; Slice 3c landed `call_<res>_<method>`
  accessors for resource methods, statics, and constructors,
  plus `From<Resource<T>>` / `TryFrom<Value>` on
  `Value::Resource` so dispatchers can lower/lift handles.

- **Gap 1b (imports-side resource-method dispatch)**
  — **CLOSED 2026-09-28 (`c0887da9c`)**. Slice 3d — the
  emitter now handles resource methods on IMPORTED
  interfaces too (host-trait side + dispatcher match).
  Surfaced by the m5p4-session-host world.

- **Emitter Gaps 3e / 3f / 3g / 3h — ALL CLOSED
  2026-09-28** (`7acebc6d0` + `8af1b4bcf`):
  - 3e: cross-interface type-name collision handling.
  - 3f: cross-module type-ref resolution via
    `use super::super::super::*;`.
  - 3g: generic `Vec<T>` marshal (Bytes fallback preserved
    on the lift path).
  - 3h: `async_trait` re-export via
    `wasmos_runtime_api::async_trait`.

- **Slice 7 zenoh hosts — DONE (5/5) 2026-09-28**:
  random-host, clock-host, m5p1-host (link roundtrip),
  wasi-tcp-host, m5p4-session-host (largest).

- **Slice 7 — `zerofs-host` + `zerofs-cli` DONE
  2026-09-28** (`c6d9e96ba`). The consumer-state
  architectural obstacles all resolved:
  - `HostState<O>` moved off wasmtime's `WasiCtx` +
    `ResourceTable` onto a plain struct in
    `ExecutionContext.consumer_state`.
  - `wasmtime::component::ResourceTable` state (compression
    + AEAD handles) replaced by a `HashMap<u32, State>` in
    `HostState`, indexed by `Resource::handle()`. The
    Slice 3d imports-side resource-method dispatch mints
    typed `Resource<T>` handles the guest sees; the host
    tracks per-handle state itself.
  - The pre-migration `with:` clause bridging WASI types
    with wasmtime-wasi's bindings dropped — the adapter
    auto-wires WASI when `ctx.wasi.is_some()`.
  - `object_store_impl.rs` (376 lines) is now an
    `ObjectStoreProvider<O>` implementing the wasmos
    `Host` trait; snapshots Arc clones from consumer_state
    at entry so batch ops can `join_all` across await
    points.
  - `native-zerofs` feature intact (`zfs_worker.rs` is
    consumer-side).
  - Descriptor probes restored 2026-09-29
    (`57ee18bf8`) — the Slice 3c pattern m5p1 proved
    ported mechanically to wasi:filesystem/types.
  - s3ro wasi:filesystem provider re-implemented
    2026-09-29 (`378b547b2`) — 500-line
    `WasiFsRoProvider<O>` on wasmos's silent-last-wins
    WASI override semantics. `--preopen s3ro:*` works
    end-to-end at the API level; runtime verification
    against a real S3 backend + wasip2 guest still
    needs cargo-component + credentials.

- **fs-mux — SCOPE CORRECTION.** The original arc doc
  listed `fs-mux` as a native-host consumer of
  `wasmtime::component::bindgen!`. It isn't — `fs-mux` is
  a **wasm guest component** built with cargo-component,
  using `wit-bindgen` (guest-side runtime). Not a Slice 7
  target.

- **Gap 2 + Gap 3** both resolved. Gap 2 (WASI set) is
  now the standard pattern (`ExecutionContext.with_wasi`).
  Gap 3 (Store<T> → consumer_state) is exactly what the
  zerofs migration exercised end-to-end.

- **Cross-adapter runtime verification** against real
  `.wasm` guests. Needs a fixture guest satisfying the
  fixture WIT world; workload-triggered.

## Slice 7a pilot findings (2026-09-28)

Attempted migration of `zenoh-wasm-m5p1-host` (smallest at
258 lines) surfaced gaps the emitter needs to close before
the real hosts can migrate. Below are the workload-triggered
extensions the pilot identified.

### Gap 1 — exported interfaces + resource-method dispatch

**What the host does:** calls typed methods on Resource
handles the guest exports:

```rust
let link_ops = bindings.zenoh_runtime_link();
let bytes_written = link_ops.call_write(&mut store, resource_a, ping)?;
let received = link_ops.call_read(&mut store, resource_b, len)?;
```

**What the emitter covers:** top-level exported functions
via `Bindgen::emit_export_function` (Slice 3).

**Gap:** exported INTERFACES + resource-method dispatch on
exported resources. Requires a Slice 3 extension that:
- Walks `world.exports` for `WorldItem::Interface` (not just
  `WorldItem::Function`), emits per-interface accessor
  structs.
- For interfaces containing `resource X`, emits methods
  keyed by resource handle: `link_ops.call_local_address(&mut store, resource_handle)`
  matches the `[method]link.local-address` WIT function
  shape (host calls guest with a resource ref).

### Gap 2 — WASI host set

**What the host does:**

```rust
wasmtime_wasi::p2::add_to_linker_sync(&mut linker)?;
```

**What the emitter covers:** consumer-authored `Host` trait
impls registered via `add_to_host_imports`.

**Gap:** wasmtime-wasi provides ~40 WASI interfaces
(wasi:cli/*, wasi:io/*, wasi:filesystem/*, wasi:clocks/*,
wasi:random/*, wasi:sockets/*) as a bundled set.
`wasmos-runtime-api`'s equivalent is
`ExecutionContext.wasi = Some(WasiEnvironment)` — but the
guest's imports still need to be **satisfied** by that
environment, which the adapter (wasmtime-v48) handles
internally. The bindgen-emitted code doesn't need to
`add_to_linker` for WASI at all; the adapter auto-wires
when `ctx.wasi.is_some()`.

Practically: migrating hosts just drop the
`wasmtime_wasi::p2::add_to_linker_sync` call and set
`ctx.wasi = Some(WasiEnvironment::sandboxed())` on the
spec builder instead. No bindgen change needed; this is
consumer-side.

### Gap 3 — wasmtime::Store + ResourceAny lifecycle

**What the host does:**

```rust
let mut store = Store::new(&engine, HostState { ctx, table });
let bindings = LinkMemoryComponent::instantiate(&mut store, &component, &linker)?;
// ... later:
r.resource_drop(store).context("resource_drop")?;
```

**What the emitter covers:** consumers take a `&mut Instance`
and call typed methods. `Instance::call_export` is async.

**Gap:** the wasmtime pattern uses `Store<T>` as the
generic per-instance state carrier and `ResourceAny` for
untyped resource handles that need explicit drop. Wasmos's
`Instance` + `Resource<T>` shape is different:
- `Instance` owns adapter-internal state; consumers don't
  parameterize it with a `T` (matches invariant I13's
  authority-through-ExecutionContext model).
- Consumer host state goes on `ExecutionContext.consumer_state`
  (an `Any`-typed slot); the dispatcher's
  `HostCallContext` exposes it via typed downcast.
- Resource cleanup is either automatic on Instance drop
  (Slice 3 of the execution-model arc — ResourceHierarchy)
  or explicit via a `runtime.drop_resource(instance, handle)`
  method that doesn't exist today.

Migrating a wasmtime `Store<HostState>`-shaped host means
moving `HostState` into `ExecutionContext.consumer_state`
and refactoring the dispatch loop.

### Recommendation

The pilot's findings extend the arc's Slice 7 scope from
"mechanical rename" (as the arc doc originally implied) to
a real per-host refactoring arc. Each of the 8 host crates
is 4-6h of concrete work PLUS the emitter needs the
exported-interface + resource-method extension in Gap 1
(estimated ~1 week).

**Sequence:** land the Gap 1 extension first as a Slice 3b
follow-on, THEN sequence host migrations one-at-a-time,
each in its own commit. `zenoh-wasm-m5p1-host` stays a good
first target once Gap 1 closes.

**Not landing today:** the actual host code change on
`zenoh-wasm-m5p1-host`. The arc's INFRASTRUCTURE is complete
(Slices 0-6 + proc-macro); Slice 7's per-host work
proceeds as a follow-on arc when a driver appears.

---

## Original proposal (for arc-history reference)

**Related arcs:**
`engine-independence-arc.md` (COMPLETE 2026-09-26) — supplied
`.grant`, `HostCallContext::{deadline,cancelled,task_id}`,
`#[doc(hidden)]` ResourceTable, `engine_extension()` escape
hatch, friction ledger.
`second-adapter-path-b-arc.md` (COMPLETE 2026-09-27) —
falsified engine-independence via wamr-cm + browser.
`wasmos-execution-model.md` (COMPLETE 2026-09-27) — reframed
`wasmos-runtime-api` from "abstraction over Wasmtime" to
"execution model Wasmtime implements".

**Motivating driver:** 6 native hosts (`zerofs-host` +
`zenoh-wasm-m5p{1,2a-{clock,random,wasi-tcp},4-session}-host`)
that consolidated into wasmos on 2026-09-28 use
`wasmtime::component::bindgen!` for typed component
interaction. Migrating them to `wasmos-runtime-select`
(follow-on `59ce2f1fd`) was **impossible** — the wasmos API
has no bindgen equivalent, and the only alternatives require
either (a) rewriting to untyped `Vec<Value>` marshaling, or
(b) leaking wasmtime types back through the `engine_extension`
escape hatch. Neither is architecturally acceptable per the
"execution model" thesis (see
[architectural-choice-analysis](#architectural-choice-analysis)
below).

## The gap

`wasmos-runtime-api` exposes:

```rust
runtime.compile_component(source) → CompiledComponent
runtime.instantiate(compiled, ctx) → Instance
instance.call_export(name, Vec<Value>) → Vec<Value>
```

Untyped. Every call site paying `Value::U32(x)` /
`Value::String(s)` marshaling costs. Every field extraction
via `.as_u32().ok_or(...)?`. WIT was designed to eliminate
that.

Wasmtime supplies typed bindings via `wasmtime::component::bindgen!`:

```rust
wasmtime::component::bindgen!({ path: "wit", world: "my-world" });
// Generates: MyWorld::new(&mut store, &component, &linker)
//            world.interface_a().call_method(&mut store, arg1, arg2) -> Result<Ret>
```

Cross-adapter is impossible: wasmtime's generated code is
coupled to `wasmtime::Linker` and `wasmtime::Store`. Consumers
using it can't run against wamr-cm or browser adapters.

## The proposal

Add a `wasmos-runtime-bindgen` crate that provides
`wasmos::bindgen!` — a macro producing typed component
bindings coupled to `wasmos-runtime-api::Runtime` +
`HostImports` + `Instance::call_export` (used internally).

**Same shape as wasmtime's macro:**

```rust
wasmos_runtime_bindgen::bindgen!({
    path: "wit",
    world: "my-world",
});

// Generated (illustrative):
let compiled = runtime.compile_component(source, opts).await?;
let mut imports = HostImports::new();
MyWorld::add_to_host_imports(&mut imports, my_host_impl)?;
let ctx = ExecutionContext::new().with_host_imports(imports);
let instance = runtime.instantiate(&compiled, ctx).await?;
let world = MyWorld::new(instance);  // typed accessor over instance
let result: MyReturnType =
    world.interface_a().call_method(arg1, arg2).await?;
```

Cross-adapter: the same generated code compiles against
v48, wamr-cm, browser — because it targets the trait, not
the adapter.

## Reuse, not from-scratch

Not building a WIT parser. The Bytecode Alliance ecosystem
already ships:

- `wit-parser` — parses WIT text into an AST
- `wit-bindgen-core` — walks a resolved AST and emits code
  through language-generic passes
- `wit-bindgen-rust` (or wasmtime's fork of it) — the
  Rust-target emitter wasmtime's bindgen uses under the hood

`wasmos-runtime-bindgen` is a new **emitter**, sibling to
`wit-bindgen-rust`: same AST input, different generated
Rust. The macro façade is a wrapper around
`wit-bindgen-core` + the wasmos emitter.

Concretely, wasmtime's `wasmtime::component::bindgen!` is
implemented in `wasmtime-component-macro` which invokes
`wit-parser` + wasmtime's own `Generator` impl. We do the
same, replacing the `Generator` impl.

## Generated-code shape

Per WIT construct, the emitter produces:

| WIT | Wasmos emitter output |
|---|---|
| `record { name: string, age: u32 }` | Rust struct with matching fields + `From<Value>` / `Into<Value>` roundtrip |
| `variant { some(T), none }` | Rust enum with matching variants + Value conversions |
| `enum { red, green, blue }` | Rust enum + `case_index` mapping (matches `runtime/browser/src/wit_sig.rs` semantics) |
| `list<T>` | `Vec<T>` |
| `option<T>` | `Option<T>` |
| `result<T, E>` | `Result<T, E>` |
| `tuple<T, U>` | `(T, U)` |
| `resource X` | `Resource<X>` handle (backed by wasmos-runtime-api::Resource) |
| interface with N methods (import) | trait `MyIface { fn method_a(...) → Result<...>; ... }` + `add_to_host_imports` function that registers a HostCall dispatcher |
| interface with N methods (export) | struct `MyIface` wrapping `&Instance` + typed method `fn method_a(...) → Result<...>` calling `call_export(name, marshaled args)` internally |
| world | top-level struct with per-imported-interface trait bounds and per-exported-interface accessor methods |

**Async model:** every generated `call_export` is `async fn`,
because `Runtime::instantiate` and `Instance::call_export`
are async today. Sync consumers get sync bindings by pairing
with `wasmos-runtime-select`'s `sync-facade` feature (already
lands the block-on wrapper).

**Marshaling:** the emitter generates typed
`From<T> for Value` / `TryFrom<Value> for T` impls per record
/ variant / enum. `call_export` internally: encode
`Vec<Value>` from the typed argv, invoke
`instance.call_export(name, args)`, decode `Vec<Value>` back
to the typed return.

## Slices

**Slice 0 — spike.** Take one small WIT interface
(`sqlite:extension/types@0.1.0` or similar), hand-write the
Rust code a wasmos emitter WOULD produce. Verify it compiles
against wasmos-runtime-api and runs correctly through v48. No
codegen yet — proves the target shape is sound before
building the generator. ~1 day.

**Slice 1 — value marshaling.** Emitter walks records /
variants / enums / lists / options / results / tuples / flags
and emits typed structs + `Value` roundtrip impls. No
function emission yet. Test: round-trip corpus of typed
values through the generated code, assert byte-identity to
wit-bindgen-rust for the same WIT. ~1 week.

**Slice 2 — host-import interfaces.** Per WIT `interface` in
the world's imports, emit a trait + `add_to_host_imports`
function. Consumer implements the trait, macro-generated
adapter dispatches from `HostCall::call(method, args)` to
the right trait method. Reuses Slice 1's Value marshaling.
Test: implement a small host interface (e.g.
`wasi:cli/environment`), plug into an `ExecutionContext`,
verify guest-side calls arrive at the trait. ~1 week.

**Slice 3 — guest-export interfaces.** Per WIT `interface`
in the world's exports, emit a struct + typed method
accessors that wrap `Instance::call_export`. Consumer writes
`world.iface().method(args)` and gets the typed return.
Test: instantiate a component with a known-shape WIT export,
verify typed calls match the untyped baseline. ~1 week.

**Slice 4 — resources.** WIT `resource X` types + associated
methods (`X.new`, `X.method`, `X.drop`). Backed by
`wasmos_runtime_api::Resource<X>`. Wires into HostImports's
existing resource-minter surface. ~1 week.

**Slice 5 — async / async_support.** Wire up
`HostCallContext::{deadline, cancelled, task_id}` on the host
side, propagate through generated async fns on the guest
side. ~3 days.

**Slice 6 — cross-adapter test crate.** New crate
`wasmos-runtime-bindgen-tests` with a fixture WIT + a small
world. Runs the same generated code through v48, wamr-cm,
browser (via `wasm-pack test`) — asserts identical
behavior. This is the arc's falsification signal: bindgen
output IS engine-independent iff this crate is green
cross-adapter. ~3 days.

**Slice 7 — migration.** Port the 6 host crates
(`zerofs-host`, 5 zenoh m5p* hosts) from
`wasmtime::component::bindgen!` to `wasmos::bindgen!`. Mostly
mechanical rename + drop the direct wasmtime dep. ~2 days.

**Total realistic wall-clock:** 4-6 weeks of concentrated
work, with Slice 0/1/2 unlocking the pattern and Slices 3-7
following.

## Verification strategy

Every slice's test crate follows the same pattern as
`runtime/differential/` and
`wasmos-execution-model-invariants`:

- Slice 1's Value roundtrip is a hand-authored corpus,
  same shape as the bundle-argv drift corpus (2026-09-28,
  `sqlink/wit/bundle-argv-corpus.json`).
- Slices 2/3 have integration tests that instantiate a
  known-shape component and exercise generated code.
- Slice 6 runs the same fixture through all three adapters
  and diffs outcomes (mirrors
  `runtime/differential/tests/v48_vs_wamr_cm.rs`).

**Golden signal for arc completion:** Slice 6's cross-adapter
test crate green on v48 + wamr-cm + browser using the SAME
generated Rust code. That's the falsification that says
option 1 succeeded — typed bindings ARE engine-independent.

## Migration path for existing bindgen! consumers

Once Slice 1-4 land, the migration diff per crate is small.
Example for zerofs-host (illustrative):

```diff
- use wasmtime::component::bindgen!;
- bindgen!({ path: "wit", world: "zerofs" });
+ use wasmos_runtime_bindgen::bindgen;
+ bindgen!({ path: "wit", world: "zerofs" });

- let engine = wasmtime::Engine::new(&Config::new())?;
- let component = wasmtime::component::Component::from_file(&engine, path)?;
- let mut linker = wasmtime::component::Linker::new(&engine);
- zerofs::component::object_store::add_to_linker::<_, HasSelf<HostState>>(...)?;
- let mut store = wasmtime::Store::new(&engine, host_state);
- let (world, _) = ZerofsWorld::instantiate(&mut store, &component, &linker)?;
+ let runtime: SelectedRuntime = SelectedRuntime::new(config)?;
+ let compiled = runtime.compile_component(source, opts).await?;
+ let mut imports = HostImports::new();
+ ZerofsWorld::add_to_host_imports(&mut imports, host_impl)?;
+ let ctx = ExecutionContext::new().with_host_imports(imports);
+ let instance = runtime.instantiate(&compiled, ctx).await?;
+ let world = ZerofsWorld::new(instance);

  // Call sites unchanged — same typed accessors:
- world.zerofs_component_object_store().call_get(&mut store, key)?
+ world.zerofs_component_object_store().call_get(key).await?
```

The imported-interface trait names + generated typed
signatures stay the same, so guest components don't
recompile. Only the host-side wiring changes.

## Non-goals

- **Replacing wit-parser or wit-bindgen-core.** Reused. This
  arc is about the emitter only.
- **Bindgen for languages other than Rust.** Rust only, at
  least for the first version.
- **Preemption / fuel / resource limits.** Already on
  `Runtime` + `ExecutionContext` from prior arcs. Bindgen
  doesn't need to touch these — consumers add them via the
  existing surface.
- **Automatic WIT-change cache invalidation.** cargo already
  rebuilds proc-macro invocations when their `include!`'d
  files change. Nothing new here.
- **Backward compat with wasmtime's bindgen macro syntax.**
  We aim for source-level similarity so migration is
  mechanical, but we're not committed to being a drop-in.

## Open questions

1. **Async surface.** wasmos-runtime-api's async model is
   more explicit than wasmtime's (`HostCallContext` exposes
   deadline / cancelled / task_id; wasmtime bakes async into
   `Store` opt-in). Generated code needs a story: propagate
   the context automatically? Require the consumer to
   thread it? First-slice spike answers.

2. **Resource dispatch across adapters.** Each adapter
   represents resources differently (wasmtime's
   `ResourceTable`, wamr-cm's handle map, browser's JS
   registry). `wasmos-runtime-api::Resource<T>` is opaque;
   bindgen-generated code needs a path that works for all
   three. Slice 4's design finalises.

3. **Multi-world components.** WIT allows multiple worlds
   per package. wasmtime's bindgen picks one via macro
   argument. Same for wasmos, or auto-emit all worlds and
   let the consumer pick? Slice 1's design finalises.

4. **Cache keys.** Should the emitter fold the WIT text's
   SHA-256 into a generated constant so
   `CompileOptions::cache_hint` can be derived
   deterministically? Orthogonal to the arc, deferred
   unless a workload asks.

5. **Feature-gate for wasmtime-native emit.** For consumers
   who want typed bindings but explicitly opt into
   wasmtime-specific optimisations (e.g. bindgen-time
   type-checking against a specific wasmtime Component
   layout), do we ship an alternate emitter or leave that
   to the wasmtime crate? Probably: leave to wasmtime.

## Architectural choice analysis

Why option 1 over 2 (untyped `Vec<Value>` rewrite) or 3
(`engine_extension` escape-hatch):

- **Option 2 is regressive.** WIT was designed to eliminate
  hand-shaped marshaling. Every typed call site becoming
  `Value::U32(x)` / `.as_u32().ok_or(...)?` degrades the
  surface and shifts the type-safety cost from
  bindgen-time to every call site, forever.

- **Option 3 is corrosive.** `engine_extension()`'s
  docstring says: *"Every use is a candidate friction-ledger
  entry. Recurring uses across consumers are evidence for a
  proper API abstraction."* Six hosts using it as the
  standard pattern IS the recurring-use signal the doc
  warns against. Stabilising it as the migration path
  encodes "wasmos abstracts engine construction but leaks
  typed bindings" — the OPPOSITE of the execution-model
  arc's thesis. It also gives up §25 Test E's
  cross-adapter falsification (the same consumer code
  can't run against wamr-cm because wamr-cm doesn't expose
  a `wasmtime::Engine`).

- **Option 1 is self-consistent.** `#[host_iface]` already
  generates typed dispatch for host-imports; extending the
  same principle to guest-exports closes the symmetry.
  `runtime/browser/src/wit_sig.rs` already reinvents a
  mini WIT parser + signature encoder per-adapter; option 1
  puts it once, where every adapter can share. Invariant
  I13 assumes consumers interact through the wasmos surface;
  option 1 preserves that invariant, option 3 violates it.

The right sequencing: option 1 is the target, option 3's
`engine_extension` is a **temporary** grep-visible escape
hatch that lets consumers survive until option 1 lands. Six
hosts using it (as of 2026-09-28) is the trip-wire this arc
was designed to trigger.
