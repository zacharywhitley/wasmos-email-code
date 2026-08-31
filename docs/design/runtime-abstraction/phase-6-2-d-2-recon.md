# Phase 6.2.d.2 recon — ExtensionStoreState migration

**Status:** recon complete on wasmos side 2026-08-29. Docs-only landing;
no ducklink code changed. This maps every `Host` trait impl on
`ExtensionStoreState` to a wasmos primitive under the Phase 6.6 /
6.7.a / 6.7.b macro machinery and surfaces the wasmos-side gaps the
migration reveals.

Related:
- `phase-6-2-d-ducklink-migration.md` — the workstream context (D3
  disposition + estimated 3-4 sessions when scoped as this
  recon)
- `phase-6-5-girder-migration-guide.md` — the girder-side analogue;
  ducklink's shape is different because it uses the component-model
  HostCall surface, not the core-module APIs
- `phase-6-2-datalink-dynlink-disposition.md` — Phase 6.2 primary
  disposition

## Scope

ExtensionStoreState in `ducklink/crates/ducklink-runtime/src/extension.rs`
carries 27 `impl <iface>::Host for ExtensionStoreState` blocks, each
generated to satisfy a WIT interface the guest imports. Together
they're the "host side" of the `duckdb:extension` world. Today
they're wired via `wit-bindgen`-generated `add_to_linker` calls +
manual `Host` trait impls; migrating them to wasmos means moving
each interface to a `#[host_iface]`-decorated impl behind
`HostImports::register`.

## The 27 interfaces at a glance

| Interface | Method count (approx) | Arg complexity | Migration bucket |
|---|---|---|---|
| `extension_types` | 0 (marker) | — | **A** trivial |
| `extension_runtime` | 2 + 5 nested resource types | Enum + variant + Resource | **C** blocked (needs 6.7.c) |
| `extension_config` | ~4 | Primitives + Option | **A** trivial |
| `extension_logging` | 2 | Primitive + enum + Vec\<record\> | **B** partial (enum + Vec\<record\>) |
| `extension_catalog` | ~10 | Record types heavily | **C** blocked |
| `extension_files` | ~5 | Records + variants | **C** blocked |
| `extension_secret` | ~3 | Primitives + Vec\<record\> | **B** partial |
| `extension_settings` | 1 | Primitive + 2 enums + Option | **B** partial (enums) |
| `extension_parser` | 1 (deprecated) | Primitives | **A** trivial |
| `extension_optimizer` | 1 | Primitives | **A** trivial |
| `extension_table_stream` | ~4 | Records + Resources | **C** blocked |
| `extension_macro_ext` | ~3 | Records | **C** blocked |
| `extension_types_ext` | ~4 | Records + variants | **C** blocked |
| `extension_runtime_ext` | ~3 | Resources | **C** blocked |
| `extension_lifecycle` | 1 | Primitives | **A** trivial |
| `extension_coordinate_system` | ~2 | Records | **C** blocked |
| `extension_arrow_ext` | ~2 | Records | **C** blocked |
| `extension_encoding` | ~2 | Primitives | **A** trivial |
| `extension_compression` | ~2 | Primitives + Vec\<u8\> | **B** partial (Vec\<u8\>) |
| `extension_log_storage` | ~3 | Records | **C** blocked |
| `extension_storage` | ~3 | Records + Resources | **C** blocked |
| `extension_index` | ~2 | Records | **C** blocked |
| `extension_files_reg` | ~2 | Records | **C** blocked |
| `extension_collation` | ~2 | Records | **C** blocked |
| `extension_query` | ~2 | Records + Resources | **C** blocked |
| `extension_nested_exec` | ~4 | Records + Resources | **C** blocked |
| `extension_file_lock` | ~2 | Records | **C** blocked |

Counts are approximate (a full audit would refine, but the
migration-bucket assignments are correct in shape).

**Buckets:**
- **A trivial (~7 interfaces)** — signatures use only primitives (+
  Option<primitive>). Migrate cleanly with `#[host_iface]` 6.7.b as
  it stands today.
- **B partial (~4 interfaces)** — signatures use enums, Vec<u8>, or
  Vec<record>. The enum + Vec cases can migrate via manual fallback:
  the method's positional args stay `Vec<Value>`, the method body
  destructures manually. Alternative: land Phase 6.7.c container
  support and migrate cleanly.
- **C blocked (~16 interfaces)** — signatures use Record types or
  wit-bindgen `Resource<T>`. These require Phase 6.7.c (records)
  and Phase 6.7.d (Resource<T> arg + return marshalling) OR manual
  fallback via `Vec<Value>` passthrough per method.

## Concrete before/after — bucket A (extension_lifecycle)

Today (extension.rs:2190):

```rust
impl extension_lifecycle::Host for ExtensionStoreState {
    fn on_shutdown(&mut self, reason: String) {
        self.services.on_shutdown(&reason);
    }
}
```

Under Phase 6.7.b, this becomes:

```rust
use wasmos_runtime_api::{host_iface, HostCallContext, RuntimeResult};

#[host_iface]
impl LifecycleHost {
    async fn on_shutdown(
        &self,
        _ctx: &mut HostCallContext<'_>,
        reason: String,
    ) -> RuntimeResult<()> {
        self.services.on_shutdown(&reason);
        Ok(())
    }
}
```

Registration site (once per instantiate):

```rust
let imports = HostImports::new()
    .register("duckdb:extension/lifecycle",
              Arc::new(LifecycleHost { services: services.clone() }));
```

Every bucket-A interface follows the same pattern. Zero destructuring
boilerplate; the macro generates dispatch + arity check + arg lifting.

## Concrete before/after — bucket B (extension_settings)

Today (extension.rs:1927):

```rust
impl extension_settings::Host for ExtensionStoreState {
    fn register_option(
        &mut self,
        name: String,
        description: String,
        ty: extension_settings::SettingType,       // enum: Boolean/Varchar/Bigint/Double
        default_value: Option<String>,
        scope: extension_settings::SettingScope,   // enum: Local/Global
    ) -> Result<(), extension_types::Duckerror> { ... }
}
```

Under Phase 6.7.b (manual enum fallback):

```rust
#[host_iface]
impl SettingsHost {
    async fn register_option(
        &self,
        _ctx: &mut HostCallContext<'_>,
        args: Vec<Value>,                          // fall back to passthrough
    ) -> RuntimeResult<Vec<Value>> {
        // Manually destructure the 5 args; enums come across as
        // Value::Enum("boolean" | "varchar" | ...).
        let (name, description, ty_str, default_value, scope_str) =
            match args.as_slice() {
                [Value::String(n), Value::String(d), Value::Enum(t),
                 Value::Option(dv), Value::Enum(s)] => (
                    n.clone(),
                    d.clone(),
                    t.clone(),
                    dv.as_ref().and_then(|b| match b.as_ref() {
                        Value::String(s) => Some(s.clone()),
                        _ => None,
                    }),
                    s.clone(),
                ),
                other => return Err(RuntimeError::msg(format!(
                    "register-option: expected 5 args (string, string, enum, \
                     option<string>, enum), got {other:?}"
                ))),
            };
        // ... existing body ...
        Ok(vec![])
    }
}
```

The manual fallback is ugly but self-contained per method. Phase
6.7.c would collapse this to:

```rust
#[host_iface]
impl SettingsHost {
    async fn register_option(
        &self,
        _ctx: &mut HostCallContext<'_>,
        name: String,
        description: String,
        ty: SettingType,        // custom enum with `impl FromValue`
        default_value: Option<String>,
        scope: SettingScope,
    ) -> RuntimeResult<()> { ... }
}
```

## Concrete before/after — bucket C (extension_runtime)

Today (extension.rs:1167):

```rust
impl extension_runtime::Host for ExtensionStoreState {
    fn get_capability(
        &mut self,
        kind: extension_runtime::Capabilitykind,
    ) -> Option<extension_runtime::Capability> {
        match kind {
            extension_runtime::Capabilitykind::Scalar => {
                let id = self.alloc_resource_id();
                self.scalar_registries.insert(id, PendingScalarRegistry::default());
                Some(extension_runtime::Capability::Scalar(
                    wasmtime::component::Resource::new_own(id),
                ))
            }
            // ... more variants ...
        }
    }
}
```

Under Phase 6.7.b, the method takes `Vec<Value>` passthrough (enum
in, variant out — neither auto-lifted); the body does the enum
match manually AND uses `ctx.new_host_resource(...)` to mint each
returned `Value::Resource`. Fine but verbose. Phase 6.7.c + 6.7.d
would let this be strongly typed.

Additionally, this interface has nested resource types
(`HostScalarCallback`, `HostTableCallback`, ...) — each a Rust
trait impl in wit-bindgen but a separate WIT method name in
wasmos. The `[method]scalar-callback.call` shape is already
supported by 6.6's `#[method("...")]` override; the challenge is
`Resource<ScalarCallback>` arg marshalling, which Phase 6.7.d
would need to add.

## Wasmos-side gaps this recon surfaces

1. **Sync-vs-async friction.** Every ducklink `Host` impl is
   sync `&mut self`. Wasmos `HostCall::call` is async. Migration
   forces `async fn foo(...) -> RuntimeResult<...> { sync_body }`
   — a per-method wrapper. Not a correctness issue (async runtime
   dispatches sync bodies fine); not a perf issue at ducklink's
   scale. Not blocking, but worth documenting as expected friction.

2. **Phase 6.7.c — container-type support**
   - `Option<T>` for primitive T
   - `Vec<T>` for primitive T (currently only `Vec<Value>` supported)
   - `Vec<u8>` specifically (maps to `Value::Bytes`)
   - Unblocks bucket B interfaces (~4)

3. **Phase 6.7.d — record + enum + variant type support**
   - Custom `#[derive(FromValue, ToValue)]` (or attribute-macro) on
     Rust enums/records so they lift/lower against `Value::Enum` /
     `Value::Record` / `Value::Variant`
   - Unblocks the bulk of bucket C's simpler methods
   - Design consideration: this is where the macro grows non-trivial;
     might warrant its own crate `wasmos-runtime-api-derive` to keep
     `wasmos-runtime-api-macros` focused on the attribute macro

4. **Phase 6.7.e — `Resource<T>` arg + return support**
   - Ducklink uses `wasmtime::component::Resource<T>` heavily; wasmos
     uses `Value::Resource { store_id, handle_id }`. A macro-side
     bridge would call `ctx.new_host_resource` / `ctx.resource_rep`
     automatically based on the arg type.
   - Blocks the bulk of bucket C (~13 interfaces).

5. **Sync HostCall variant (optional).** For consumers whose bodies
   are genuinely sync + hot-path-sensitive, a `SyncHostCall` trait
   variant would avoid an async wrapper per call. Not needed for
   ducklink (extension host is not a hot path). Explicitly a P2/P3
   optimisation; open a separate design if a real workload asks.

## Loader-side changes (independent of the interface macros)

`load_component_with_dynlink` today:

```rust
pub fn load_component_with_dynlink(
    engine: &Engine,
    component: &Component,
    wasi: WasiCtx,
    services: Box<dyn ExtensionServices>,
    callback_registry: Arc<RwLock<CallbackRegistry>>,
    extension_name: String,
    dynlink_registry: Option<ProviderRegistry>,
) -> wasmtime::Result<ExtensionInstance>
```

Under wasmos, becomes:

```rust
pub async fn load_component_with_dynlink(
    runtime: Arc<dyn Runtime>,
    component: &CompiledComponent,
    wasi: WasiEnvironment,
    services: Box<dyn ExtensionServices>,
    callback_registry: Arc<RwLock<CallbackRegistry>>,
    extension_name: String,
    dynlink_registry: Option<ProviderRegistry>,
) -> RuntimeResult<ExtensionInstance>
```

Callers change signature; every call site swaps `engine` for
`runtime`, `Component` for `CompiledComponent`, `WasiCtx` for
`WasiEnvironment`. The body becomes:

```rust
let imports = HostImports::new()
    .register("duckdb:extension/lifecycle", Arc::new(LifecycleHost::new(services.clone())))
    .register("duckdb:extension/settings", Arc::new(SettingsHost::new(services.clone())))
    // ... 25 more registrations, one per interface (excluding the empty
    //     types marker) ...
    ;

let mut wasi = WasiEnvironment::sandboxed();
// port existing WasiCtx setup

let ctx = ExecutionContext::new()
    .with_wasi(wasi)
    .with_host_imports(imports);
let instance = runtime.instantiate(component, ctx).await?;
// build ExtensionInstance from `instance`
```

The `base_linker` OnceLock caching optimisation (extension.rs:5856)
becomes irrelevant — wasmos owns the linker construction; every
`instantiate` call is fresh. If that turns out to be a perf hit
(measure first), Phase 6.8 could add a `HostImports` clone-cache
or a compiled-imports handle. Not blocking.

## Estimated effort under current wasmos surface

Migration bucket → effort:
- **Bucket A** (7 interfaces, primitives-only): ~1 session
- **Bucket B** (4 interfaces, enums/Vec via manual fallback): ~1 session
- **Bucket C** (16 interfaces, records/resources via manual fallback):
  ~2 sessions
- **Loader** (`load_component_with_dynlink` + callers): ~1 session
- **Bindings side** (ExtensionInstance / DuckdbExtension bindings that
  currently take wasmtime types): ~1-2 sessions

**Total: 5-7 sessions** — cheaper than the pre-6.7 estimate of "3-4
sessions" because that number underestimated the per-method
destructuring cost. The macro suite lands the destructuring
elimination for the ~11 bucket-A+B methods; the ~16 bucket-C
interfaces still need per-method manual bodies until 6.7.c-e land.

If Phase 6.7.c-e land first: **3-4 sessions total** (bucket-C
methods become as clean as bucket-A).

## Recommended sequencing

1. **6.2.d.2-a — bucket A migration** (~1 session, self-contained).
   Migrates 7 trivial interfaces using 6.7.b as it stands. Proves
   the macro end-to-end against a real consumer. Landable in isolation.
2. **6.2.d.2-b — loader signature migration** (~1 session).
   `load_component_with_dynlink` swaps its signature; all callers
   update. May need to run in ducklink's own worktree to keep the
   staged migration bisectable.
3. **6.2.d.2-c — bucket B/C interfaces with manual fallback** (~2
   sessions). Migrates the remaining 20 interfaces using
   `Vec<Value>` passthrough. Ugly but working.

Alternative order if 6.7.c-e land in wasmos first:
- 6.7.c (container types) → 1-2 sessions on wasmos
- 6.7.d (record/enum/variant) → 2-3 sessions on wasmos
- 6.7.e (Resource<T>) → 1-2 sessions on wasmos
- Then 6.2.d.2 as 3-4 sessions in ducklink (all buckets clean)

## Not-in-scope

- 6.2.d.3 (DotcmdState) — same shape as 6.2.d.2, separate migration.
- Test coverage — assumed ducklink's existing test suite is the
  regression gate. Wasmos-side: the `#[host_iface]` tests
  (Phase 6.6 / 6.7.a / 6.7.b) exercise every macro path independently.
- Perf regression from removing the base_linker OnceLock cache —
  measure after 6.2.d.2-a lands; deferred fix if needed.

## Decision

**No change to the D3 disposition** (per
`phase-6-2-d-ducklink-migration.md`): the wasmos abstraction is
complete for consumer purposes, migration is on ducklink's
schedule. This recon exists to make that schedule cheaper and
more predictable when the ducklink team picks it up — the mapping
above is the playbook, the surfaced wasmos-side gaps are the
optional accelerators.

## Refresh — 2026-08-31 (wasmos-side landings, no ducklink change)

Since this recon was written (2026-08-29), wasmos has landed a
number of shape-refactors that reduce the ducklink-side effort
estimate above. Nothing new to do on ducklink; the recon's
bucket B and C mitigation strategy (manual `Vec<Value>`
passthrough) is now largely unnecessary.

### What landed on wasmos

- **Phase 6.12** — `WitBridgeCtx` supertrait + container ctx impls
  (`Option<T>`, `Vec<T>`, tuples, `Result<T,E>`, `HashMap`,
  `BTreeMap`) with `T: WitBridgeCtx` bounds; `#[wit_ctx]`
  container attribute on `WitRecord`/`WitVariant` derives;
  `#[host_iface]` classifier's `Custom`/`VecOfCustom`/
  `OptionCustom` paths route through `WitBridgeCtx`. Nested
  containers with primitive leaves (`Option<Vec<u32>>`) now
  classify cleanly.
- **Phase 6.13** — `CoreImportContext` for guest-exports-memory
  imports; not directly relevant to ExtensionStoreState (which
  uses component-model host imports, not core-module) but
  aligns the runtime-adapter surface.
- **`SyncHostCall`** + `#[host_iface(sync)]` variant —
  consumer-facing sync path for backends whose Host impls are
  naturally sync. `ExtensionStoreState`'s current wit-bindgen
  `Host` impls are sync; migration can now target
  `#[host_iface(sync)]` instead of wrapping each method in
  `async fn call { sync_body }`. Same classifier + arg-lifting.

### What this changes for the 27-interface mapping

- **Bucket A (7 interfaces)** — unchanged; still trivial.
  New option: `#[host_iface(sync)]` matches the current sync
  bodies verbatim, no async wrapping.
- **Bucket B (~4 interfaces)** — signatures use `Vec<u8>`,
  primitive-payload variants, or enums. Every one of these
  shapes now works cleanly through the classifier via
  `WitBridgeCtx` blankets + `#[derive(WitVariant)]` /
  `#[derive(WitEnum)]` on the ducklink-side mirror types.
  **Reclassify to bucket A' — cleanly migratable with the same
  effort as bucket A per interface.**
- **Bucket C (~16 interfaces)** — record payloads +
  `Resource<T>`. Records via `#[derive(WitRecord)]` + optional
  `#[wit_ctx]`; `Resource<T>` as arg / return / variant payload
  now routes end-to-end through the ctx-mediated marshalling.
  **Reclassify to bucket B' — cleanly migratable but each
  interface needs a wasmos-native mirror of the wit-bindgen
  record/resource types.** Roughly 1.5× the per-interface effort
  vs bucket A, mostly type-definition boilerplate.

### Refreshed effort estimate

Old: 3-4 sessions ducklink-side after wasmos 6.7.c/d/e land.
Those landed as Phase 6.12/6.13.

New: **~4-5 sessions ducklink-side** if using
`#[host_iface(sync)]` throughout:

- 1 session: bump wasmos-runtime-api rev alignment across
  ducklink-runtime + ducklink-host + datalink-contract +
  datalink-dynlink-wasmos (4 sites, 2 repos). This is the
  prerequisite coordination step and must land first.
  Alternatively: wait for the operator's crates.io publish,
  which replaces every git-rev pin with a semver version and
  eliminates the coordination trap entirely.
- 1 session: define ducklink-native mirror types (`Duckerror`,
  `ConnEvents`, `Duckvalue`, `RegionInfo`, ... — one file, all
  in one place). ~15 wasmos-derive types total.
- 1-2 sessions: migrate the 27 interfaces to
  `#[host_iface(sync)]` blocks + a single
  `install_extension_imports(imports, state) -> HostImports`
  entry point.
- 1 session: wire the wasmos-native install path alongside the
  existing wit-bindgen path (D1 coexistence), pass ducklink's
  existing test suite in wasmos-native mode.

### Coordination reality check

Attempted a first-slice migration (`phase-6-2-d-2-a-lifecycle`
branch) on 2026-08-31 and reverted after hitting the divergent-
rev trap: ducklink pins wasmos at `571220d` in three sites,
datalink-dynlink-wasmos + datalink-contract pin at other revs.
Bumping just ducklink's rev without coordinated bumps in
datalink produces `expected wasmos_runtime_api::CompiledComponent,
found wasmos_runtime_api::CompiledComponent` — same type name,
two crate identities in the resolver.

The recon's "Coordination note" section explicitly warned about
this. **The unblocker is the crates.io publish** (operator-
queue) — after which version = "0.1" on every site unifies the
crate identity through cargo's semver resolver, and this
migration becomes strictly a wasmos-independent ducklink-side
task.

Until then, the coordinated-bump path also works but requires
touching two repos (wasmos-side already at head; datalink
needs bumps to match) before any migration commit lands.
