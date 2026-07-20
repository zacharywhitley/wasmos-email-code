# composer/

Staging directory for the WCO orchestrator wasm — loaded as a
first-guest service alongside downstream guests that want to consume
`sys:compose/*` at runtime.

Phase 20 wiring: the CLI does not natively provide `sys:compose/*`.
Instead a manifest can declare the composer as one of its components,
`wac plug` it into the downstream consumer at load time, and grant
the `trap-unknown-imports` cap so `compose:host/*` imports (which
neither the CLI nor the consumer touch) are bound to runtime traps
instead of blocking instantiation.

Working example: `manifests/compose-consumer.json`.

## Materializing the binary

```bash
cd ../webassembly-component-orchestration/libs/compose-orchestrator-wasm
./build.sh
cp target/wasm32-wasip2/release/compose_orchestrator_composed.wasm \
   ../../../wasmos-runtime/composer/
```

The 11 MB composer binary is deliberately not checked into this repo
— it's built from the sibling WCO repo. `cli_runs_compose_consumer_
with_composer_service` skips gracefully if the file is not present.

## Digest pinning

The manifest declares a blake3 digest for the composer. If you rebuild
it and the digest changes (a new WCO commit, a wasip2 toolchain
upgrade), the CLI will refuse to load the manifest until you also
update the declared digest in `manifests/compose-consumer.json`. The
new digest is printed by:

```bash
b3sum composer/compose_orchestrator_composed.wasm
```
