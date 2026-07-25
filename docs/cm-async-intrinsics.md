# CM async intrinsics — `[context-get-0]` unblocker

**Verdict: A. Version bump unlocks it. HIGH confidence — end-to-end probe confirmed.**

## The failure chain (post drift-fix at `wasi-rs@b9b2cba`)

After bumping wit-bindgen to 0.42 + `async: true` at the macro:

```
failed to resolve import `$root::[context-get-0]`
```

Component Model async requires canonical builtins (`context.get`,
`context.set`, `task.wait`, `subtask.drop`, `waitable-set.*`, etc.)
per the CM async spec. wit-bindgen 0.42's `async_support` runtime
declares them as `$root::[context-get-0]` imports. wit-component
recognizes them as canonical builtins ONLY at version ≥ 0.230.

## Root cause

**cargo-component 0.21.1 (currently the latest) embeds wit-component
0.227.1** — which does NOT know about `[context-get-*]` intrinsics.
When `cargo component build` runs, it invokes its bundled
wit-component to run the componentization step, and rejects the
`$root::[context-get-0]` import as an unrecognized world function.

wit-component 0.230+ (standalone) DOES recognize the intrinsic via
`prefixed_integer("[context-get-")` in `Legacy::context_get` at
`validation.rs:1776`. But cargo-component hasn't been released
against that version yet.

Additional wrinkle: wit-bindgen 0.42 encodes async exports in the
custom-section metadata as `[async]<name>` (e.g. `[async]wait`).
wasm-tools ≤ 1.254.0 rejected this as "not in kebab case" for
custom-section decoding. **wit-bindgen 0.60 fixed the encoding**;
wasm-tools 1.254 accepts 0.60's output.

## Confirmed working recipe (from /tmp/ctx-probe)

```toml
# Cargo.toml
[dependencies]
wit-bindgen    = "0.60"
wit-bindgen-rt = { version = "0.44", features = ["async"] }
```

```rust
// src/lib.rs
wit_bindgen::generate!({
    world: "runner",
    async: true,
});
use exports::probe::ctx::hi::Guest;
struct C;
impl Guest for C {
    async fn wait() {}
}
export!(C);
```

```wit
// wit/world.wit
package probe:ctx;

interface hi {
    wait: async func();
}

world runner {
    export hi;
}
```

Build:
```sh
# Bypass cargo-component; use raw cargo + system wasm-tools 1.254+.
cargo build --release --target wasm32-unknown-unknown
wasm-tools component new \
    target/wasm32-unknown-unknown/release/ctx_probe.wasm \
    -o dist/ctx-probe.component.wasm
```

Result: 43,681-byte valid Component Model component with async export.

## Migration cost per -cm crate

- Cargo.toml: bump wit-bindgen 0.42 → 0.60, wit-bindgen-rt 0.42 →
  0.44 (~2 lines).
- src/lib.rs: no change if `async: true` already there. If code uses
  `async_support` module explicitly, verify APIs unchanged 0.42 → 0.60.
- Build workflow: replace `cargo component build` with:
  ```sh
  cargo build --target wasm32-unknown-unknown --release
  wasm-tools component new <core.wasm> -o <name>.component.wasm
  ```
  Or add a `justfile` recipe.
- `~5 LOC + justfile recipe per crate`. Migration is mechanical.

Aggregate across 5 -cm crates (clocks-cm attempted, cli-cm,
filesystem-cm, sockets-cm, http-cm, plus retro-bump random-cm):
~30–40 LOC + shared build script.

## wasm-tools requirement

**Minimum: wasm-tools 1.254.0** (system had 1.252, needed +2
versions). Install with `cargo install wasm-tools --version 1.254.0`
or newer.

## Impact on already-landed wasi-p3-random-cm

wasi-p3-random-cm is sync (no async funcs). It builds under
cargo-component 0.21.1 + wit-bindgen 0.42 today because it never
imports `[context-get-*]`. Backport is optional — recommend bumping
to 0.60 for consistency across the -cm family (avoids two toolchain
versions in one workspace), but not required.

## Cascade risk

- **wasi-p2-*-cm crates**: stay on wit-bindgen 0.36. WASI 0.2 has no
  async funcs. Don't touch.
- **wasi-p3-async**: currently wit-bindgen-rt 0.39. Bump to 0.44 for
  consistency with -cm crates.
- **cargo-component workflow**: no longer usable for -cm crates that
  need async. Move those to the raw cargo + wasm-tools pipeline.
  Existing sync crates can keep using cargo component build.

## Confidence

HIGH. Probe at `/tmp/ctx-probe` compiles + componentizes end-to-end.
Both failure modes (`$root::[context-get-0]` and `[async]wait`
kebab-case) resolved by the version bump. Recipe reproduces
deterministically.

## Not attempted (requires code fork)

- Whether the resulting component actually EXECUTES the async wait
  correctly under a real component runtime (wasmtime component::Linker
  with async support). Static componentization succeeded; runtime
  invocation is the next validation.
- Whether wit-bindgen 0.60's Rust source-level APIs (block_on,
  spawn, ErrorContext, etc.) match 0.42's — recommend a minor
  test-migration to confirm before landing across all -cm crates.
