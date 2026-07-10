# composer/

Staging directory for the WCO orchestrator wasm. Not yet used at
runtime by wasmtime-cli — future phases will load it as the
first-guest composer providing `sys:compose/*` to downstream guests.

To materialize the composer:

```bash
cd ../webassembly-component-orchestration/libs/compose-orchestrator-wasm
./build.sh
cp target/wasm32-wasip2/release/compose_orchestrator_composed.wasm \
   ../../../wasmtime-wit/composer/
```

The 11 MB composer binary is deliberately not checked into this repo —
it's built from the sibling WCO repo. The build step is documented in
the phase-20 wiring so consumers can reproduce it.
