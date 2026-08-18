# wasmos-audit-provider

wasm32-wasip2 `cdylib` satisfying the `wasmos:audit@0.1.0/provider`
WIT world. Imports `secure-log:log/{log,encoder}` +
`wasi:random/random`, exports `wasmos:audit/audit`. Guest calls to
`audit.append(event)` canonically CBOR-encode the ADR-0016 envelope
(tag `wasmos-audit-cbor-v1`) and forward to
`secure-log:log/log.append`.

See ADR-0016 (`docs/adr/ADR-0016-wasmos-audit-v1.md`) for the encoding
contract and fail-closed posture. See `src/lib.rs`'s module rustdoc
for the v0.1 placeholder table (`producer` / `invocation-id` /
`capability-id` / `stream-id`).

## Byte-identical to the native path

The native `wasmos-audit::SecureLogSink` uses
`crates/wasmos-audit/src/canonical.rs::encode_payload`; this crate
carries a byte-for-byte port of that logic in
`src/encoding.rs`. `cargo test --manifest-path
crates/wasmos-audit-provider/Cargo.toml` runs golden-hex tests
against the same two fixtures the native canonical encoder covers —
drift trips both.

Deliberately does NOT depend on the `wasmos-audit` crate — that
crate carries `serde` / `log` / a `Send + Sync` sink trait
hierarchy the cdylib does not need. The ~150-line encoding port
keeps the wasm-guest lean; the golden-hex parity test defends
against drift.

## Build

```sh
cargo build \
    --manifest-path crates/wasmos-audit-provider/Cargo.toml \
    --target wasm32-wasip2 \
    --release
```

The `wasm32-wasip2` target already emits a WASI Preview 2 *component*
(not a core module), so no separate `wasm-tools component new` step
is needed. Inspect the produced world with `wasm-tools component wit
target/wasm32-wasip2/release/wasmos_audit_provider.wasm` — it should
import `secure-log:log/{log,encoder}@0.1.0` +
`wasmos:audit/types@0.1.0` + `wasi:random/random` (plus standard
wasi-preview2 baggage) and export `wasmos:audit/audit@0.1.0`.

## Compose with a secure-log runtime component

The provider's `secure-log:log/{log,encoder}` imports need a
concrete component to satisfy them. Options:

- **`~/git/secure-log/crates/secure-log-component`** exports the
  `secure-log-core-signing` world, which includes
  `secure-log:log/log` + `secure-log:log/encoder`. Composing:

  ```sh
  wac plug \
      --plug ~/git/secure-log/dist/<pick-a-secure-log>.component.wasm \
      crates/wasmos-audit-provider/target/wasm32-wasip2/release/wasmos_audit_provider.component.wasm \
      -o dist/wasmos-audit-provider.composed.wasm
  ```

  **Prerequisite:** the secure-log component you plug in must
  itself be a valid WASI Preview 2 component (built with
  `wasm-tools component new`) and its exported world must satisfy
  `secure-log:log@0.1.0/{log,encoder}`. Recipes for building each
  of the `secure-log-*` components (file / sqlite / remote) live
  under `~/git/secure-log/README.md`.

- **Native adapter path** (no wasm composition needed): the
  in-process `wasmos-runtime` boot wires `SecureLogSink` directly
  via `secure-log = { path = "../secure-log/..." }`. This
  wasm-guest provider is the *alternate* path for consumers that
  live inside a wasm-guest and cannot reach the native sink.

If neither a suitable secure-log runtime component nor a native
adapter is available in your composition, the `wac plug` step
above is deferred — build the provider component and ship it as
an artifact; wire composition when the substrate lands.

## Notes on the wit-bindgen macro shape

`src/lib.rs` invokes `wit_bindgen::generate!` with `path: "wit"`
and `world: "provider-impl"`. `wit/world.wit` declares a small
wrapper package
(`wasmos:audit-provider-impl@0.1.0`) whose `provider-impl` world
`include`s the upstream `wasmos:audit/provider@0.1.0` world and
adds a `wasi:random/random@0.2.0` import for UUID material. The
`include` keeps the upstream interface paths (`wasmos:audit/audit`,
`secure-log:log/log`, `secure-log:log/encoder`) intact — the
emitted bindings satisfy the upstream `provider` world verbatim,
so a downstream `wac plug` can substitute the produced component
wherever the upstream world is expected. WIT deps
(`wasmos-audit`, `secure-log`, `wasi-random`) are locally copied
into `wit/deps/` rather than symlinked so `cargo build` works
without repo layout assumptions.

## Native tests

```sh
# Golden-hex parity + determinism + tag-freeze tests.
cargo test --manifest-path crates/wasmos-audit-provider/Cargo.toml
```

These exercise the `encoding` module (which is pure and portable);
the wasm-only `component` module is `#[cfg(target_family =
"wasm")]`-gated. A full end-to-end wasm test (composed provider
sealing a real record through a live secure-log runtime component)
belongs in a downstream harness alongside the composed `.wasm`
artifact; it does not live here.

## What's deferred

- **Runtime-attested `producer` / `invocation-id` / `capability-id`
  / `stream-id`.** Requires a companion `wasmos:host/invocation-
  context` (or equivalent) WIT interface the runtime satisfies and
  the provider imports. v0.1 uses documented placeholders; the
  envelope shape (and therefore the `wasmos-audit-cbor-v1` tag) is
  stable so sealed records survive the swap.
- **Wac composition recipe.** Needs a concrete secure-log
  component whose exported world exactly matches
  `secure-log:log@0.1.0`. `~/git/secure-log/crates/secure-log-
  component` looks like the closest fit; verifying interface
  compatibility is a separate step tracked outside this crate.
