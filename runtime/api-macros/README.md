# wasmos-runtime-api-macros

Proc-macros for [`wasmos-runtime-api`](https://crates.io/crates/wasmos-runtime-api).
See ADR-0029 §Phase 6.6 for the design motivation and
[`docs/design/runtime-abstraction/phase-6-5-girder-migration-guide.md`](../../docs/design/runtime-abstraction/phase-6-5-girder-migration-guide.md)
for how consumers use the abstraction.

Users normally import the macros through the re-export in
`wasmos-runtime-api`, not directly from this crate:

```rust
use wasmos_runtime_api::host_iface;
```

## What ships

- `#[host_iface]` — attribute macro on an `impl` block that
  generates an `impl HostCall for Type` performing method dispatch
  by kebab-cased fn name. Explicit override via
  `#[method("...")]` for wit-bindgen resource-method shapes
  (`[method]connection.execute` etc.).

## Why a separate crate

Cargo's proc-macro discipline: a `proc-macro = true` crate cannot
export non-macro items, so proc-macros must live in a sibling crate
from the crate that consumes them at runtime. The pattern is
standard (serde/serde_derive, tokio/tokio-macros); `wasmos-runtime-api`
re-exports the macros so downstream consumers see one namespace.
