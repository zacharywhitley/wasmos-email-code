# ADR-016 proxy auto-injection scoping — build-time vs load-time

**Status:** Design note capturing why "auto-inject ADR-016 proxies at
`wasmcm-runtime-guest` build time" landed as *deferred with the
following analysis* rather than as executable code.

**Related:**
[ADR-016](decisions/ADR-016-wamr-guest-proxy-convention.md) §5 +
§6 (deferred items).

## The ask

ADR-016 §5's convenience wrapper (`compile_with_proxies`) closed the
load-time gap — host consumers can now apply the injector as part of
compile with one call. §6 flagged "auto-injection at build time so
end users get WAMR-compat for free" as a deferred follow-up. This
document explores what that would take + why the current landing
skips it.

## Where injection would need to happen

`wasmcm-runtime-guest` is a `cdylib` that compiles to
`wasm32-unknown-unknown`. Its Rust source declares exports via
`#[no_mangle] pub extern "C" fn ...` — no explicit `(table ...)`
declarations, no explicit `(export "..." (table ...))` statements.
Rust's wasm backend implicitly emits an `__indirect_function_table`
if the module uses funcrefs (via `call_indirect`, `fn pointers` in
static tables, trait objects with `dyn`, etc.) — and separately
decides whether to *export* it based on link config.

For ADR-016 proxies to be useful, the guest must have (a) at least
one funcref table AND (b) that table exported by name so the WAMR
backend can look up the proxies by `__wasmcm_proxy__table_grow__<name>`.

`wasmcm-runtime-guest` today does not explicitly export any
funcref table. Whether Rust's compiler emits an exported
`__indirect_function_table` depends on linker flags
(`--export-table` for LLD, `--export-all` for some targets) and the
crate's own use of function-pointer features. In practice for our
target, the table is present but not exported by name — the
compiler treats it as an internal implementation detail.

## Four possible injection paths

### Path A — `build.rs` post-processor

Add a `build.rs` to `wasmcm-runtime-guest` (and every consumer
crate that wants WAMR-compat) that:

1. Runs `cargo build --target wasm32-unknown-unknown --release` on
   the crate itself (recursive — chicken-and-egg problem).
2. Locates the resulting `.wasm`.
3. Applies `hosts/wamr-cm::inject_wamr_proxies(bytes)`.
4. Writes the rewritten bytes back.

**Cost:** The recursive build is the killer — a crate can't
easily post-process its own compile output. Would need a
sibling "packager" crate that consumes the compiled wasm from a
downstream build script, but then the auto-injection isn't
happening in `wasmcm-runtime-guest`'s own build — it's happening
in the consumer's.

### Path B — Consumer opts in via their own `build.rs`

Publish a helper crate (e.g. `wasmcm-wamr-proxy-builder`) with a
public `fn inject_into_cdylib(target_wasm_path: &Path) -> Result<()>`.
Downstream crates that emit their own cdylib add:

```rust
// build.rs
fn main() {
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        let wasm = std::env::var("OUT_DIR").unwrap()...;  // locate cdylib output
        wasmcm_wamr_proxy_builder::inject_into_cdylib(&wasm).unwrap();
    }
}
```

**Cost:** Every consumer opts in individually. Not "for free" —
still one line per consumer. But no cargo lifecycle hackery.

### Path C — proc-macro that emits raw wasm bytes

A `#[wasmcm_proxy_table]` attribute that at derive time emits
`#[link_section = ".wasm.export.__wasmcm_proxy__table_grow__X"]`
raw byte arrays. Doesn't work: link sections in Rust's wasm
target don't map to arbitrary wasm-encoder exports; they emit
custom sections at best.

**Verdict:** Not feasible with stable Rust tooling.

### Path D — link-time export hint via `--export`

`RUSTFLAGS=-C link-arg=--export=__indirect_function_table` on the
consumer's build would surface Rust's implicit funcref table as
exported. Then the ADR-016 proxies could target
`__wasmcm_proxy__table_grow____indirect_function_table` (double-
underscore in the middle from the injector's naming pattern).

But: the proxies themselves — the funcs implementing
`table.grow $t` opcode — still need to be added post-compile. Rust
source can't emit them; there's no in-language `(func (export "...")
... table.grow ...)` syntax. So Path D still needs Path A or B
for the actual proxy funcs.

## Conclusion

For an "auto-inject for free" experience the workspace would need
to publish a helper crate (Path B) and consumers opt in. That's
not qualitatively better than the current
`engine.compile_with_proxies(bytes)` load-time call — it just moves
one line from the host runtime setup to the guest's `build.rs`.

**Current recommendation:**

- **Host-side load-time injection (`compile_with_proxies`)** is the
  primary supported path — landed in `d873d08`.
- **Guest source declaration** (hand-authored `__wasmcm_proxy__*`
  exports in wat, or a Rust guest that emits them via
  `wasm-encoder` in its own build) remains the fallback for guests
  that want to skip the load-time injector cost — also supported
  today.
- **Build-time auto-injection** stays deferred. When a first
  real consumer asks for it, we ship Path B (the
  `wasmcm-wamr-proxy-builder` helper crate) rather than trying to
  invent a `build.rs`-inside-`wasmcm-runtime-guest` recursive build.

## What would prompt reopening

- A wasmcm-runtime-guest consumer that ships a compiled `.wasm` to
  end users (e.g. a WASI-CM component sold to WAMR embedders) and
  wants to pre-inject the proxies once at their own build rather
  than every downstream WAMR host paying the injector cost per
  compile. That's a real "for free" benefit that Path B captures.
- A third-party guest that can't call
  `WamrEngine::compile_with_proxies` because its host loader is
  language-locked (e.g. a Zig / Go embedder that only calls
  `wasm_runtime_load`). Path B lets the guest carry the proxies
  through any downstream loader.

Neither exists in the workspace today. When one does, follow
Path B.
