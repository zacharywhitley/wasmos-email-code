---
milestone: M5-p2a-random-component
date: 2026-07-30
topic: session
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M5-p1-link-wit-round-trip
followup_milestones:
  - M5-p2b-wit-split
summary: |
  WASI-passthrough `zenoh:runtime/random` component — a `wasm32-wasip2`
  guest exports `fill(count) -> list<u8>` and `next-u64` that delegate
  to `wasi:random/random.{get-random-bytes, get-random-u64}`. Confirms
  the multi-file same-package WIT pattern works for two sibling
  interfaces (`link` + `random`) and stamps the toolchain / crate
  layout template every later capability provider reuses.
---
# Milestone 5 Phase 2a — WIT `interface random` component

Status: landed. Follows `docs/milestone-5-plan.md` §6 Phase 2 and
§3.3, and reuses the toolchain and shape settled in
`docs/milestone-5-p1-link-wit-round-trip.md`. All line numbers refer to
the pinned submodule commit `81c6c933b6e41d72a05f04c4442ef57717ddc72b`
(tag `1.9.0`) with patches 0001–0017 applied. No upstream patch is
added by this phase; upstream is not touched.

---

## 1. What Phase 2a-random proves

Two things.

**(a) The WASI-passthrough pattern packages cleanly into the component
model on our current toolchain.** A guest `.wasm` component built with
`cargo component` from a `wasm32-wasip2` Rust crate that implements
the `Guest` trait generated against `wit/random.wit` can be
instantiated by a native `wasmtime::component::Component` host, and
both exported functions (`fill`, `next-u64`) return whatever
`wasi:random/random.{get-random-bytes, get-random-u64}` returns on the
host. The host binary at
`crates/zenoh-wasm-m5p2a-random-host/src/main.rs` exercises both
functions plus the `fill(0)` empty-buffer edge case, and prints
`random roundtrip OK` on success.

**(b) Multi-file same-package WIT works and settles a file-header
convention.** `wit/zenoh-runtime.wit` (Phase 1) and `wit/random.wit`
(this phase) both declare `package zenoh:runtime@0.1.0;` and both live
in the same `wit/` directory. `wasm-tools` fuses them into a single
package cleanly, provided only *one* file carries package-level doc
comments (see §3 for the specific gotcha). This is the pattern every
future Phase 2/3 interface file will use.

---

## 2. Toolchain used

Identical to Phase 1's `docs/milestone-5-p1-link-wit-round-trip.md` §2
snapshot; recorded here for completeness so future phases can pin.

| Tool | Version |
|---|---|
| `rustc` | 1.97.1 (2026-07-14, aarch64-apple-darwin stable) |
| `cargo-component` | 0.21.1 |
| `wit-bindgen` (crate) | 0.57.1 |
| `wit-bindgen-rt` (crate, guest side) | 0.44.0 |
| `wasm-tools` | 1.254.0 |
| `wac` | 0.10.1 |
| `wasmtime` (CLI and crate) | 47.0.2 |
| `wasmtime-wasi` (crate) | 47.0.2 |
| `wasi` (crate, guest side) | 0.14.7+wasi-0.2.4 |
| `wasip2` (crate, transitive) | 1.0.4+wasi-0.2.12 |

Compile targets: `wasm32-wasip1` for the component (cargo-component
lowers to wasip1 and promotes to a WASI 0.2 component via `wasm-tools
component new`; the produced artifact declares WASI 0.2 imports at the
component level), plus the native `aarch64-apple-darwin` for the host
binary.

---

## 3. The landing WIT shape

`wit/random.wit` at the workspace root declares
`package zenoh:runtime@0.1.0;` (sibling of `wit/zenoh-runtime.wit`)
and one interface — `random` — plus one world — `random-component` —
that exports it.

### 3.1 Divergence from plan-doc §3.3: `fill` is infallible

The plan-doc §3.3 sketch has `fill: func(len: u32) -> result<list<u8>,
random-error>` with a `random-error` variant carrying `unavailable`
and `other` cases (mirroring `zenoh_wasm_runtime::RandomError`). This
component drops the `result` wrapper and the variant:

```wit
fill: func(count: u32) -> list<u8>;
```

Rationale: `wasi:random/random.get-random-bytes` is itself infallible
(its own WIT documentation states "blocks until enough entropy is
available"), so a WASI-hosted implementation has no error to
surface. A future non-WASI host — a hardware entropy source that can
fail, a browser `crypto.getRandomValues` that can throw
`QuotaExceededError` on absurd request sizes — can add a
`fill-fallible: func(count: u32) -> result<list<u8>, random-error>`
companion in a `zenoh:runtime@0.2.0` bump. That's a
backward-compatible extension; picking the fallible shape now would
force every WASI passthrough to unwrap-into-trap on a `Result` that
never varies.

The Rust `Random` trait keeps its `Result<(), RandomError>` return —
it still needs to surface errors from non-WASI backends
(`crypto.getRandomValues` on browser, `getrandom::Error` on native).
The WIT surface diverges deliberately because component-model
implementations only ever see the WASI host.

### 3.2 New `next-u64` companion

Not present on the Rust `Random` trait. Added to the WIT surface
because `wasi:random/random.get-random-u64` exists and is useful for
cheap identifier generation (Zenoh's session/subscriber-id nonces),
and because the canonical-ABI cost of a `list<u8>` return for eight
bytes is silly. Rust callers wanting a `u64` write
`fill(&mut [u8; 8])` + `u64::from_ne_bytes`; WIT callers importing
this interface skip that step.

### 3.3 File-header convention

WIT parses `//` line comments immediately preceding a `package`
declaration as *documentation comments attached to that package*. In a
multi-file same-package layout, if two files both carry
package-preceding line comments (as `wit/zenoh-runtime.wit` naturally
does), `wasm-tools` refuses to fuse them: `error: found doc comments
on multiple 'package' items`.

Landing convention: `wit/zenoh-runtime.wit` (the first-authored file)
owns the package-level doc block. Every subsequent same-package WIT
file (`random.wit`, and everything Phase 2a-clock / Phase 3 adds)
starts with `package zenoh:runtime@0.1.0;` on the first non-blank
line, with any file-header content living in comments *after* the
`package` declaration or on the interface/world it defines.

Alternative considered: `/* ... */` block comments before the
package. In `wasm-tools 1.254` these are *also* absorbed as doc
comments — block comments and `//` line comments both behave as
docs when they immediately precede a declaration. So the "second file
has no leading comments" convention is the only reliable option.

---

## 4. Component shape

`crates/zenoh-runtime-random-component/`:

```
Cargo.toml       -- cargo-component target = wit/, world = random-component
src/lib.rs       -- 30 lines including comments
src/bindings.rs  -- generated by cargo-component on build
```

The lib is:

```rust
struct Component;

impl Guest for Component {
    fn fill(count: u32) -> Vec<u8> {
        wasi::random::random::get_random_bytes(u64::from(count))
    }
    fn next_u64() -> u64 {
        wasi::random::random::get_random_u64()
    }
}

bindings::export!(Component with_types_in bindings);
```

Notes:

- **No explicit `import wasi:random/random` in the WIT world.** The
  guest `wasi` crate ships pre-generated bindings and emits a raw
  `import "wasi:random/random"` at the core-module level. When
  cargo-component runs `wasm-tools component new` over the built
  module, the raw imports are lifted into a component-level
  `import wasi:random/random@0.2.12` in the produced component's
  root-world WIT. Verified via `wasm-tools component wit` on the
  built artifact: the component's root world imports
  `wasi:random/random@0.2.12` and exports
  `zenoh:runtime/random@0.1.0`.
- **`u32` → `u64` widening for `count`.** WIT uses `u32` to match the
  Rust `Random::fill(&mut [u8])` shape (slice-length fits in u32 for
  any realistic Zenoh payload). WASI takes `u64`. Widening is safe.
- **Zero state.** `Component` is a ZST; there is no per-instance
  resource, no async, no thread of control the WIT ABI hides.

---

## 5. Round-trip demo

`crates/zenoh-wasm-m5p2a-random-host/src/main.rs`:

1. Constructs a `wasmtime::Engine` with `wasm_component_model(true)`.
2. Loads
   `crates/zenoh-runtime-random-component/target/wasm32-wasip1/release/zenoh_runtime_random_component.wasm`.
3. Registers `wasmtime_wasi::p2::add_to_linker_sync` so both the real
   `wasi:random/random` import and the incidental `wasi:cli/*` /
   `wasi:io/*` / `wasi:filesystem/*` imports (pulled in by Rust `std`)
   resolve to wasmtime's host set — the *same* WASI entropy source
   that a wasip2-native binary would see.
4. Instantiates the world via `RandomComponent::instantiate`.
5. Calls `random.fill(32)` twice; asserts both return length 32, are
   not all-zero, and differ (collision probability 2^-256).
6. Calls `random.next-u64()` twice; asserts the two values differ
   (collision probability 2^-64).
7. Calls `random.fill(0)`; asserts the return is empty.

Actual output:

```
[host] fill(32) x2 OK (buf1 head = [...], buf2 head = [...])
[host] next-u64() x2 OK (<hex>, <hex>)
[host] fill(0) OK
random roundtrip OK
```

Every semantic the Rust `Random` trait's test suite (`fill_produces_bytes`,
`fill_produces_different_bytes_on_successive_calls`, `empty_fill_is_ok`
in `crates/zenoh-wasm-runtime/src/lib.rs`) has a matching probe in the
host binary. A future refactor to the WIT adapter that broke, e.g., the
u32→u64 widening or the passthrough would surface here before Phase 3's
session component was affected.

---

## 6. Retro

**How mechanical?** Very. The component crate is 30 lines of Rust
inclusive of docstrings; the host binary is boilerplate mirrored from
Phase 1 with a different set of assertions. The estimate in
plan-doc §7 ("~400-600 LOC total" for all of Phase 2) is right on
track — this sub-phase is roughly 100 LOC of new production code plus
the doc and the host.

**WIT multi-file gotchas.** One real one, documented above (§3.3):
`wasm-tools 1.254` treats any comment (`//` or `/* */`) immediately
preceding a `package` declaration as a package-level doc comment, and
refuses to fuse two same-package files if both carry them. Landing
convention: only the first-authored file (`wit/zenoh-runtime.wit`)
carries a package header; subsequent files start with the bare
`package …;` line. Once past that, `wasm-tools component wit
/path/to/wit/` fuses cleanly and both interfaces / both worlds appear
in the joint printout.

**`wasi` crate version and API path.** `wasi = "0.14.7+wasi-0.2.4"`
(the released `wasi = "0.14"` from crates.io as of writing).
Entry-point path: `wasi::random::random::{get_random_bytes,
get_random_u64}`. `get_random_bytes` takes a `u64` and returns
`Vec<u8>`; `get_random_u64` returns `u64`. Both are synchronous and
infallible from Rust — no `Result` unwrap needed. The crate pulls in
`wasip2 v1.0.4+wasi-0.2.12` transitively, which is what actually
emits the core-module imports; when `wasm-tools component new`
promotes them, the component-level WIT declares
`wasi:random/random@0.2.12` (not the `@0.2.4` the parent crate names).
Not a problem — wasmtime 47's host set resolves either.

## 7. What's ready for the next Phase 2 hop

- **Phase 2a-clock**, running in parallel to this: identical shape
  (`wit/clock.wit` declaring `package zenoh:runtime@0.1.0;`,
  `zenoh-runtime-clock-component/` delegating to
  `wasi:clocks/monotonic-clock`, `zenoh-wasm-m5p2a-clock-host/`
  driving the round-trip). Follows §3.3 file-header convention.
- **Phase 2b-link-wasi-tcp**: same crate template as
  `zenoh-wasm-link-component`, but exported `Link` methods delegate to
  `crates/zenoh-wasm-link-wasi-tcp`'s `WasiTcpLink` instead of
  `MemoryLink`. Adds `wasi:sockets/tcp` and
  `wasi:sockets/instance-network` to component imports. The
  `connect(addr)` method becomes non-trivial (needs a
  `wasi:sockets/tcp` client loop), but that loop already exists in
  M2d. Not a WASI passthrough — has real state (open sockets).
- **Combined "wasip2 provider" component**: plan-doc §4 sketches
  `zenoh-runtime-wasip2.wasm` exporting both `clock` and `random`
  from one artifact. Trivial mechanical merge of this phase +
  Phase 2a-clock's crates once both land: one world declaring
  `export clock; export random;`, one `lib.rs` combining both
  `impl Guest`s, same delegate-to-WASI structure. Deferred to
  either the parent-agent merge step or Phase 3's composition prep.

---

## 8. Open questions deferred to Phase 3+

None new. All Phase 1 open questions (§7 of the p1 doc) remain
deferred to their originally-scheduled phase; this phase adds none.
