# fc-admission-wasm

Pre-built [`fc-admission-component`](../fc-admission-component/) WebAssembly
component bytes, redistributed as a plain Rust crate.

Downstream hosts (wasmos, other executors that want to plug in the
FortuneCookie admission controller) consume the wasm via
`cargo add fc-admission-wasm` instead of cloning the FortuneCookie repo
and running `cargo component build --release` themselves. The crate has
no runtime dependencies — the wasm ships as an in-tree binary artifact
at `dist/fc_admission.wasm` and is baked into the produced rlib via
`include_bytes!`.

## Usage

```rust
use wasmtime::{Config, Engine};
use wasmtime::component::Component;

let mut config = Config::new();
config.wasm_component_model(true);
let engine = Engine::new(&config)?;
let component = Component::from_binary(&engine, fc_admission_wasm::WASM)?;
# Ok::<_, anyhow::Error>(())
```

`WASM` is a `&'static [u8]` — hand it to `Component::from_binary` or
persist it to disk if your executor prefers `Component::from_file`.

## Public surface

- `WASM: &[u8]` — the pre-built component bytes.
- `SHA256_HEX: &str` — lower-case hex SHA-256 of `WASM`, computed at
  build time by `build.rs` from the file on disk. Cannot drift from
  the bytes it labels.
- `VERSION: &str` — this crate's `CARGO_PKG_VERSION`. Matches the
  version of `fc-admission-component` whose bytes are shipped here,
  by convention.

## Byte-identity auditability

Operators pinning a specific admission controller in their trust
config compare `SHA256_HEX` against the digest baked into their
release manifest. Because `build.rs` re-computes the hash on every
change to `dist/fc_admission.wasm`, the constant is guaranteed to
match the bytes the crate actually ships — a stale build cache or a
hand-edited constant is caught by the `sha256_hex_matches_actual_bytes`
integration test.

## Regenerating the shipped wasm

The wasm at `dist/fc_admission.wasm` is produced by running
`cargo component build --release` in the sibling
`fc-admission-component` crate and copying the resulting file. To do
this in one step:

```sh
cd runtime/crates/fc-admission-wasm
./regenerate.sh
```

The script:

1. Runs `cargo component build --release` in
   `../fc-admission-component/`.
2. Copies the produced
   `target/wasm32-unknown-unknown/release/fc_admission_component.wasm`
   to `dist/fc_admission.wasm`.
3. Prints the resulting byte size and SHA-256 for auditability — the
   printed hash should match what `SHA256_HEX` resolves to the next
   time `cargo build -p fc-admission-wasm` runs.

Commit the updated wasm alongside the version bump. Because `*.wasm`
is globally ignored in this repo, the root `.gitignore` carries an
explicit `!runtime/crates/fc-admission-wasm/dist/*.wasm` un-ignore for
the dist directory.

## Why an in-tree binary artifact?

Alternatives considered:

- **Have `build.rs` invoke `cargo component build`** — makes every
  downstream consumer pay for a cargo-component install and a
  ~10-second wasm build. Rejected: the whole point of a
  distribution wrapper is that consumers pay zero build cost.
- **Have `build.rs` copy from a sibling target dir** — works in the
  monorepo but breaks the moment this crate ships to crates.io,
  because the sibling crate's `target/` isn't in the published
  tarball. Rejected: makes the pattern non-portable.

The chosen shape (commit the wasm, regenerate via a script) matches
how established wasm-distribution crates in the wider ecosystem work
(wasmtime's own test fixtures, wasi test suites). The trade-off is a
~1 MB binary in git history — acceptable given the rebuild-and-copy
step is manual and infrequent (one commit per fc-admission-component
release).

## Publishing

`publish = false` for now. When this crate goes to crates.io, verify
the produced tarball includes `dist/fc_admission.wasm` (cargo does
NOT automatically include files matched by `include_bytes!`; use a
`package.include` in `Cargo.toml` if needed).
