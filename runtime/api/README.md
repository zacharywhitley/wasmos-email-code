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
