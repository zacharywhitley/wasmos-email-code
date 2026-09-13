# wasmos-binaryen-component-embed

Ships Tegmentum's `binaryen-wasm` component as an embedded byte
constant so downstream tooling — primarily
[`wasmos-component-opt`](../wasmos-component-opt/) — can pull it in
by adding a Cargo dep rather than locating the artifact at runtime
via `BINARYEN_COMPONENT`.

## Usage

```toml
[dependencies]
wasmos-component-opt = { path = "../wasmos-component-opt", features = ["binaryen-component"] }
wasmos-binaryen-component-embed = { path = "../wasmos-binaryen-component-embed" }
```

```rust
use wasmos_binaryen_component_embed::BYTES;
use wasmos_component_opt::{Optimizer, OptLevel};

let optimized = Optimizer::new()
    .binaryen_component_from_bytes(BYTES)?
    .level(OptLevel::O2)
    .optimize(&input)?;
```

## Vendor artifact

`vendor/binaryen_component.wasm` is the `binaryen_component.wasm`
build from `~/git/binaryen-wasm/build/` (composed component,
~8.4 MB). Rebuild via the sibling repo's `scripts/build.sh` when
Binaryen bumps, then copy the resulting
`build/binaryen_component.wasm` back here.

The optimizer's exposed WIT
(`tegmentum:binaryen/optimizer@0.1.0`) is stable per upstream's
semver policy; a Binaryen version bump alone doesn't require any
coordinated changes in downstream consumers.
