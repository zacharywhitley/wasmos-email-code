# wasmos-compose

Native Rust composer for `sys:compose/emit` (ADR-0030). Takes a
`PlanV1` + a `BlobProvider` and returns a sealed component.

```rust
use wasmos_compose::{compose, CompositionResult};

let result: CompositionResult = compose(&plan, &blobs)?;
// result.bytes is the composed component
// result.report carries the post-compose optimizer's remarks
//   (Some iff the hook ran; None otherwise)
```

## Post-compose optimizer

Every call runs through a post-compose hook that routes composed
bytes through the new component-opt chain. Toggle dynamically:

```sh
WASMOS_COMPOSE_OPTIMIZE=O2 <host-binary>          # turn on
WASMOS_COMPOSE_TRACE=1 <host-binary>              # render report on stderr
WASMOS_COMPOSE_REPORT=/path/report.json <host-binary>  # persist JSON
WASMOS_COMPOSE_OPTIMIZE=off <host-binary>         # explicit off
```

Default (no env var): the hook is a no-op; bytes are byte-identical
to the pre-hook composer output.

See **`docs/design/component-opt-usage.md`** for the full usage
reference — knobs, report format, how to read a rejection, Rust API,
CLI pairings, and workflow recipes.

Opt out at build time:

```toml
wasmos-compose = { version = "...", default-features = false }
```

With the `optimize` feature off, the hook compiles to an identity
function and the env vars are no-ops.
