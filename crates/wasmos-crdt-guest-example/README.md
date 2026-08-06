# wasmos-crdt-guest-example

Target-specific crate that compiles to a WebAssembly Component
Model `.wasm` and drives the host-side
`wasmos-crdt-host::tests::guest_integration` proof.

The crate is **outside the workspace** (see the root
`Cargo.toml`'s `workspace.exclude` list and the `[workspace]` stub
in this crate's own manifest) because its dependencies —
`wit-bindgen-rt` and the generated bindings module — target
wasm32-wasip1/wasip2 exclusively and do not compile against the
host toolchain that runs `cargo test --workspace`.

## Building

Needs [`cargo-component`](https://github.com/bytecodealliance/cargo-component)
plus a wasm target:

```text
cargo install cargo-component
rustup target add wasm32-wasip1     # or wasm32-wasip2

cargo component build --release
```

The artefact lands at
`target/wasm32-wasip1/release/wasmos_crdt_guest_example.wasm`.
`wasm-tools component wit <path>` prints the world it exports plus
every `wasmos:crdt/*` interface it imports.

## What it does

`wit/world.wit` declares an `example:crdt-guest/runner` world that
imports the six baseline `wasmos:crdt` sub-interfaces and exports
a single function:

```wit
export run: func(document-id: string) -> string;
```

The implementation in `src/lib.rs`:

1. Constructs a `document` resource pinned to the `"loro"`
   provider under the caller-supplied `document-id`.
2. Opens a `["config"]` map, writes `log_level="info"` +
   `count=42`, reads them back.
3. Opens a `["stats"]` counter, `+7` then `-2`.
4. Returns a compact JSON-shaped summary of every value it
   observed. The host-side test asserts on that string.

Total hand-written code is well under 100 lines; the majority of
the crate is the bindings module cargo-component regenerates on
every build from the WIT world (deliberately not tracked — see
`.gitignore`).

## Why this exists

The `host_wiring.rs` suite in `wasmos-crdt-host` covers everything
reachable without a compiled component: trait dispatch, resource
table shape, `add_to_linker` idempotency. What it cannot cover is
the ABI itself — that the wasmtime `Linker<HostCrdt>` wiring
accepts a real component whose canonical-ABI lowering of `path:
list<string>` and `variant value` matches the host bindings on
both sides. This crate is that proof.
