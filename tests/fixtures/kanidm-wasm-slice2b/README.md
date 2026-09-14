# kanidm-wasm slice-2b reproducer

Three real wasm components that trigger the current pass-4 wrapper
failure in `wasmos-compose::compose_native_v2` (slice-2b):

    native_v2 pass-4 wrapper failed wasmparser validation (slice 2b):
        unknown instance 2: instance index out of bounds (at offset 0x428)

## Files

| File                          | Size    | Role                              |
| ----------------------------- | ------- | --------------------------------- |
| `kanidm_core_component.wasm`  | ~18 MB  | Root component (kanidm-wasm)      |
| `kanidm_plugin_noop.wasm`     | ~1 MB   | Plug for `plugin-hooks`           |
| `sqlite-core.wasm`            | ~2 MB   | Plug for `sqlite:wasm/high-level` |

## Plan

Mirrors what `~/git/kanidm-wasm/crates/kanidm-core-composer/src/main.rs`
builds:

```rust
let mut plan = PlanV1::new_empty("kanidm-core".into());
plan.components = vec![
    ComponentSpec { id: "kanidm-core".into(), digest: sha256(&core), source: None },
    ComponentSpec { id: "sqlite-core".into(), digest: sha256(&sqlite), source: None },
    ComponentSpec { id: "plugin-noop".into(), digest: sha256(&noop), source: None },
];
plan.bindings = vec![
    // Root imports sqlite:wasm/high-level; plugged by sqlite-core.
    ImportBinding {
        consumer_id: None,
        import_name: "sqlite:wasm/high-level@0.1.0".into(),
        provider_id: "sqlite-core".into(),
        export_name: "sqlite:wasm/high-level@0.1.0".into(),
        rename: None,
    },
    // Root imports plugin-hooks; plugged by the noop plugin.
    ImportBinding {
        consumer_id: None,
        import_name: "tegmentum:kanidm-core/plugin-hooks@0.1.0".into(),
        provider_id: "plugin-noop".into(),
        export_name: "tegmentum:kanidm-core/plugin-hooks@0.1.0".into(),
        rename: None,
    },
];
// plugin-noop's own `plugin-context` import stays unbound — it lifts
// to an outer import satisfied by the runtime's HostImports handler.
```

## Shape

The failure fires when pass-4 emits an instantiation that references
an instance index the outer component hasn't (yet) declared. The
components have cross-source `use` resource references:

* `kanidm-core` imports `wasi:cli/stdin@0.2.12` which has
  `use wasi:io/streams.{input-stream}`.
* `sqlite-core` imports `wasi:io/streams@0.2.12` directly.
* `plugin-noop` has a `#[used] wasip2::clocks::monotonic_clock::now`
  pin so it carries `wasi:clocks/monotonic-clock@0.2.12` alongside
  the other WASI faces.

Upstream comment in `crates/wasmos-compose/src/native.rs:2557` calls
out the fix path: "adapter synthesis per wac-fork's
`docs/adapter-synthesis.md`".

## Repro

```sh
# From this directory
cargo run --release --manifest-path ~/git/kanidm-wasm/Cargo.toml \
    --bin compose-standalone
# Fails with the slice-2b guard message.

# Fallback (works today) uses wac plug:
wac plug \
    --plug kanidm_plugin_noop.wasm \
    --plug sqlite-core.wasm \
    -o /tmp/kanidm-core-standalone.wasm \
    kanidm_core_component.wasm
wasm-tools validate /tmp/kanidm-core-standalone.wasm  # → valid
```

## Rebuild

The .wasm files here are frozen at the state that triggered the
failure. To refresh from source when kanidm-wasm or sqlite-wasm
change substantially:

```sh
# 1. Rebuild kanidm-core-component + kanidm-plugin-noop
cd ~/git/kanidm-wasm
cargo build --release --target wasm32-wasip2 -p kanidm-core-component
cargo build --release --target wasm32-wasip2 -p kanidm-plugin-noop

# 2. Rebuild sqlite-core (per its own build recipe)
cd ~/git/sqlite-wasm && make

# 3. Copy the fresh artifacts here
cp ~/git/kanidm-wasm/target/wasm32-wasip2/release/kanidm_core_component.wasm .
cp ~/git/kanidm-wasm/target/wasm32-wasip2/release/kanidm_plugin_noop.wasm .
cp ~/git/sqlite-wasm/build/sqlite-core.wasm .
```
