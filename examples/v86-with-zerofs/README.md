# v86-with-zerofs — executable reference for the ZeroFS composition path

The wasm-machine follow-on doc's § D writes up the composition
recipe for putting object-store-backed `wasi:filesystem` in
front of a wasip2 consumer through wasmos-runtime-api. This
crate is the executable reference — a small library + CLI that
does exactly that:

1. Read two wasm components from disk: a zerofs-guest and a
   consumer.
2. Compose them via `wasmos_compose::compose()` so the
   consumer's `wasi:filesystem/{types,preopens}@0.2.12` +
   `wasi:io/streams@0.2.12` imports resolve to the zerofs-guest's
   exports.
3. Register `wasmos_object_store_memory::MemoryObjectStore` on
   `HostImports` at `zerofs:component/object-store@0.1.0` to
   satisfy the composed component's only remaining outward
   import.
4. Instantiate the composed component through
   `wasmos-runtime-wasmtime-v48` and drive its `wasi:cli/run`
   entry point.

Every piece is already in the wasmos tree — no runtime-api
extensions needed. This crate just wires them together.

## Fixtures required

Two wasip2 components:

- **The zerofs-guest** — `zerofs-wasm/guest/`, from the sibling
  `~/git/zerofs-wasm/` repo. Exports the full wasi virtualization
  (`wasi:filesystem/{types,preopens}` + `wasi:io/*` +
  `wasi:cli/*` + `wasi:clocks/*` + `wasi:random/*`) backed by an
  imported `zerofs:component/object-store@0.1.0`.
- **A wasi:filesystem consumer** — a wasip2 command component
  that imports `wasi:filesystem`. `zerofs-wasm` ships
  `fshost-consumer` for exactly this purpose.

Build both with cargo-component:

```sh
cd ~/git/zerofs-wasm
cargo component build -p guest -p fshost-consumer \
    --release --target wasm32-wasip2
```

Outputs land at
`~/git/zerofs-wasm/target/wasm32-wasip2/release/{guest,fshost_consumer}.wasm`.

## Run

```sh
cd ~/git/wasmos
cargo run -p v86-with-zerofs -- \
    --zerofs-guest ~/git/zerofs-wasm/target/wasm32-wasip2/release/guest.wasm \
    --consumer    ~/git/zerofs-wasm/target/wasm32-wasip2/release/fshost_consumer.wasm
```

Exit code mirrors the guest's `wasi:cli/run.run` outcome.

## Live integration test

`tests/live_compose.rs` runs the same pipeline and asserts the
guest exits cleanly and the store observes at least one write.
Gated behind `--features live`; skips if the fixture env vars
aren't set:

```sh
WASMOS_ZEROFS_GUEST_WASM=~/git/zerofs-wasm/target/wasm32-wasip2/release/guest.wasm \
WASMOS_FS_CONSUMER_WASM=~/git/zerofs-wasm/target/wasm32-wasip2/release/fshost_consumer.wasm \
    cargo test -p v86-with-zerofs --features live --test live_compose
```

## Design references

- `docs/design/wasm-machine-follow-on.md § D` — the full
  composition recipe including the alternative-that-was-rejected
  (a `WasiFilesystemProvider` runtime-api primitive) and why
  wasmos-compose obviates it.
- `crates/wasmos-compose/` — the compose engine (ADR-0030).
- `crates/wasmos-object-store-memory/` — the seed HostCall.
- `zerofs-wasm/guest/wit/world.wit` — the WIT surface both sides
  bind against.
