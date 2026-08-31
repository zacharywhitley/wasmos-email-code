# wasmos-runtime-api

The wasmtime-independent WasmOS execution contract.

Portable types + traits that let a consumer program a wasm component
lifecycle (compile → instantiate → invoke) without ever naming a
wasmtime type. Adapter crates
([`wasmos-runtime-wasmtime-v48`](https://crates.io/crates/wasmos-runtime-wasmtime-v48),
`edge`) implement the [`Runtime`] trait behind the scenes; consumers
use whichever the build feature-selects (typically via
[`wasmos-runtime-select`](https://crates.io/crates/wasmos-runtime-select)).

## The one-liner

```rust,ignore
use wasmos_runtime_api::{ComponentSource, ExecutionContext, Runtime, WasiEnvironment};
use wasmos_runtime_select::SelectedRuntime;

# async fn example() -> anyhow::Result<()> {
let runtime = SelectedRuntime::new(Default::default())?;
let component = runtime
    .compile_component(
        ComponentSource::Path { path: "guest.wasm".into(), name: None },
        Default::default(),
    )
    .await?;
let mut instance = runtime
    .instantiate(
        &component,
        ExecutionContext::new().with_wasi(WasiEnvironment::inherit_stdio()),
    )
    .await?;
instance.call_wasi_command().await??;
# Ok(()) }
```

## Design invariant

**No wasmtime-owned type may cross the runtime-adapter boundary.**
That's enforced mechanically on the wasmos side by the `dep-check`
crate's public-API scan; every method here returns
`wasmos_runtime_api::RuntimeResult<T>` and takes only `wasmos-runtime-api`
types. Consumers get portable code — the wasmtime major bump moves
via the adapter, not via the consumer.

See [ADR-0029](https://github.com/tegmentum/wasmos/blob/main/docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md)
for the full design + rationale.

## Ergonomics — host-import bindings without ceremony

The one-liner above shows the runtime lifecycle. Host imports (the
functions a component pulls from its host environment) have their own
ergonomics layer that lets a consumer write plain Rust async-traits and
have them lifted into wasmos `HostCall` dispatch tables automatically:

- **`#[host_iface]`** attribute macro — lifts an `impl` block full of
  async fns into a `HostCall` implementation. Method names auto-kebab
  from `snake_case` (override with `#[method("...")]`); arg + return
  types auto-classify as primitives / `Value` / `Option<T>` / `Vec<T>`
  / `Resource<T>` / custom `WitBridge` types.
- **Four derives**: `WitEnum` (unit-only enums → `Value::Enum`),
  `WitRecord` (named-field structs → `Value::Record`), `WitVariant`
  (payloaded enums → `Value::Variant`), `WitFlags` (all-bool structs
  → `Value::Flags`). Each also emits a `WitBridgeCtx` forwarder
  (Phase 6.12) so the type composes with resources.
- **`#[wit_ctx]` container attribute** on `WitRecord` / `WitVariant`
  derives — opts into `WitBridgeCtx`-only emission when the type has a
  `Resource<T>` field or payload. Resources marshal via
  `HostCallContext::new_typed_resource` /
  `HostCallContext::typed_resource_rep` transparently.

```rust,ignore
use wasmos_runtime_api::{host_iface, HostCallContext, Resource, RuntimeResult, WitEnum};

#[derive(HostResourceType)]
#[wit_resource(interface = "my:api", name = "handle")]
struct Handle;

#[derive(WitEnum)]
enum Level { Info, Warn, Error }

struct Backend;

#[host_iface]
impl Backend {
    async fn log(
        &self,
        _ctx: &mut HostCallContext<'_>,
        level: Level,        // WitEnum via derive
        msg: String,
    ) -> RuntimeResult<()> { Ok(()) }

    async fn open(
        &self,
        _ctx: &mut HostCallContext<'_>,
        path: String,
    ) -> RuntimeResult<Resource<Handle>> {
        Ok(Resource::<Handle>::from_raw(42, true))
    }
}
```

Container types (`Option<T>`, `Vec<T>`, tuples, `Result<T, E>`,
`HashMap`, `BTreeMap`) all compose recursively — `Vec<Resource<T>>`
and `Option<MyRecord>` just work.

See the [full Tier 2 walkthrough](https://github.com/tegmentum/wasmos/blob/main/docs/design/runtime-abstraction/state-of-the-abstraction.md#tier-2-ergonomics-layer)
in `state-of-the-abstraction.md`.

### Sync host imports

Sometimes the natural shape of a Host impl is sync — the backend does
its work without ever `await`ing. Wrapping every method in
`async fn call { sync_body }` adds boilerplate at every consumer.
The [`SyncHostCall`] trait + [`SyncHostCallBuilder`] +
[`HostImports::register_sync`] give consumers a sync sibling of the
async surface. The registration path wraps the sync body in an
immediately-ready future so the adapter surface (v48 / edge / WAMR)
sees the same `Arc<dyn HostCall>` shape as before — no tokio
bridging, and the sync body runs verbatim on the polling thread.

Full trait impl (the ducklink-shaped consumer pattern):

```rust,ignore
use wasmos_runtime_api::{
    HostCallContext, HostImports, RuntimeResult, SyncHostCall, Value,
};

struct Backend;

impl SyncHostCall for Backend {
    fn call(
        &self,
        _ctx: &mut HostCallContext<'_>,
        method: &str,
        args: Vec<Value>,
    ) -> RuntimeResult<Vec<Value>> {
        match method {
            "log" => Ok(vec![]),
            "count" => Ok(vec![Value::U32(args.len() as u32)]),
            other => Err(wasmos_runtime_api::RuntimeError::msg(format!(
                "unknown method {other:?}"
            ))),
        }
    }
}

let imports = HostImports::new().register_sync("my:api", Backend);
```

Or per-method through a builder + macro (mirrors
[`HostCallBuilder`] + `method_handler!` but sync):

```rust,ignore
use wasmos_runtime_api::{sync_method_handler, HostImports, SyncHostCallBuilder, Value};

let backend = SyncHostCallBuilder::new()
    .method("log", sync_method_handler!(|_ctx, _args| Ok(vec![])))
    .method(
        "count",
        sync_method_handler!(|_ctx, args| Ok(vec![Value::U32(args.len() as u32)])),
    )
    .build();
let imports = HostImports::new().register("my:api", backend);
```

Or, the shortest path — `#[host_iface(sync)]` emits the sync trait
impl directly. Same classifier + arg-lifting + auto-kebab-case as
the async variant; the only difference is the target trait
(`SyncHostCall` vs `HostCall`) and no `.await` in dispatch.

```rust,ignore
use wasmos_runtime_api::{host_iface, HostCallContext, HostImports, RuntimeResult, Value};

struct Backend { prefix: u32 }

#[host_iface(sync)]
impl Backend {
    fn read_config(
        &self,
        _ctx: &mut HostCallContext<'_>,
        key: String,
    ) -> RuntimeResult<String> {
        Ok(format!("{}::{key}", self.prefix))
    }
}

let imports = HostImports::new().register_sync("my:api", Backend { prefix: 7 });
```

Both surfaces coexist inside one [`HostImports`] set — one interface
async, another sync. See the `sync_builder_tests` module in
`runtime/api/src/host_imports.rs` for the pattern under test, and
`runtime/api/tests/host_iface_sync.rs` for the `#[host_iface(sync)]`
end-to-end tests.

## Semver posture

- **0.x** — unstable. Expect breaking changes on minor bumps. The
  api surface has grown significantly during Phase 6 (`HostImports`,
  `HostCall`, `HostCallContext`, `Value::Resource`, `Value::Bytes`,
  WASI capture, `imported_instance_names`); further growth is
  workload-driven.
- **1.0** — stability commitment. Semver-major-only breaking changes.
  Not yet reached; landing plan tied to the ADR-0029 consumer-migration
  workstream completing.

## Related crates

- [`wasmos-runtime-select`](https://crates.io/crates/wasmos-runtime-select)
  — feature-gated adapter picker. Consumers depend on this; the
  concrete adapter is a build-time choice.
- [`wasmos-runtime-wasmtime-v48`](https://crates.io/crates/wasmos-runtime-wasmtime-v48)
  — LTS wasmtime adapter.
- [`wasmos-runtime-wasmtime-edge`](https://crates.io/crates/wasmos-runtime-wasmtime-edge)
  — latest-major wasmtime adapter.
- [`wasmos-runtime-conformance`](https://crates.io/crates/wasmos-runtime-conformance)
  — runtime-independent conformance suite. Every adapter must pass
  every check.

## License

MIT OR Apache-2.0
