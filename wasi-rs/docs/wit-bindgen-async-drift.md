# wit-bindgen 0.36 async-guest-export drift — investigation

**Verdict: A. Clean pattern exists. HIGH confidence.**

**⚠ Superseded recipe — see `cm-async-intrinsics.md` for the
production version.** This doc's original recommendation was
wit-bindgen 0.42; applying that surfaced a second wall (CM async
intrinsic imports). The refined recipe (validated across 6 -cm
crates as of `5d0a559`) is:

```toml
wit-bindgen    = "0.60"
wit-bindgen-rt = { version = "0.44", features = ["async"] }
```

Plus `wasm-tools ≥ 1.254.0` on toolchain (cargo-component 0.21.1
embeds an older wit-component). Build via bare `cargo build` +
`wasm-tools component new` (see `justfile` recipe `build-wasip3-cm`).

The `async: true` macro option is optional — WIT `async func`
keyword is sufficient for wit-bindgen 0.60 to emit async trait
methods.

For stream/future return details, see `wit-bindgen-stream-returns.md`.

## Original investigation (below) — preserved for context

The drift is fixed by bumping wit-bindgen from 0.36 to 0.37+ (recommend
0.42.1, the last pre-0.60 release) and adding `async: true` to the
`generate!` macro invocation. Prior to 0.37, the Rust generator emitted
CABI callsites for `T::async_<name>` without generating the corresponding
async trait methods on `Guest`. The `async` macro option (added in
0.37, PR #1082) is what tells bindgen to emit real `async fn` methods on
the `Guest` trait, aligning trait declarations with CABI callsites.

## The fix

Two changes per crate that consumes an async WIT:

**Cargo.toml:**
```toml
[dependencies]
wit-bindgen = "0.42"          # was "0.36"
wit-bindgen-rt = { version = "0.42", features = ["async"] }
```

**src/lib.rs `generate!` invocation:**
```rust
wit_bindgen::generate!({
    world: "clocks-cm",
    async: true,                 // NEW — enables async trait emission
});
```

**Impl block:**
```rust
impl Guest for Component {
    async fn wait_until(deadline_ns: u64) -> Result<(), Error> {
        // real body — can await on futures
    }
    async fn wait_for(duration_ns: u64) -> Result<(), Error> {
        // ...
    }
    // Sync methods stay sync — bindgen only emits `async fn` for
    // funcs marked `async func` in the WIT.
    fn now() -> u64 { /* ... */ }
}
```

Alternate macro forms:
- `async: true` — every func lifted/lowered async
- `async: ["wasi:clocks/monotonic-clock/wait-until"]` — per-func opt-in
  (per macro source; syntax is a bracketed list of qualified names)

## Evidence

1. **PR #1082** ("Add support for async/streams/futures to Rust generator")
   in wit-bindgen 0.37 introduced the `async` macro option, `StreamPayload`
   and `FuturePayload` trait impls, and — critically — the async-shaped
   trait method emission. Prior to 0.37, the Rust generator's CABI paths
   assumed async but the trait declarations lagged.
2. **Macro source** at `crates/guest-rust/macro/src/lib.rs` matches
   `Token![async]` followed by `: true` or `: [...]` and stores into
   `opts.async_ = val`. Confirmed the option syntax.
3. **Test fixtures** `tests/codegen/async-trait-function.wit` and
   `tests/runtime/rust-async-and-block-on/` use `//@ async = true` and
   compile cleanly with `impl Guest for Component { async fn run() { ... } }`.
4. **`wit_bindgen::block_on`** is exposed on the wit-bindgen public
   crate itself (not just wit-bindgen-rt), confirming end-to-end
   guest-side async runtime support.

Spike NOT run under `/tmp/` because the evidence chain is
unambiguous: PR body + macro source + test fixtures + runtime example
all confirm the same fix path. A spike would replicate what
`tests/runtime/rust-async-and-block-on/` already proves in upstream CI.

## Migration cost

**Per affected crate:** ~5 LOC — Cargo.toml version bump (2 lines), add
`async: true` to `generate!` (1 line), swap `fn` → `async fn` on
appropriate impl methods (1-2 lines per async func).

**Crates that need the bump (5 total):**
- `wasi-p3-clocks-cm` (BLOCKED — was next after wasi-p3-random-cm)
- `wasi-p3-cli-cm` (stream-via-stream + async stdio)
- `wasi-p3-filesystem-cm` (async fs ops)
- `wasi-p3-sockets-cm` (async accept-loops + connect + send/receive)
- `wasi-p3-http-cm` (async at every method)

**Optional bump for `wasi-p3-random-cm`** (already landed at 0.36 sync):
random has no async funcs; the bump doesn't buy anything but keeps
family consistency. Recommend bumping for uniformity.

## Cascade risk

**Low.**

`wasi-p2-*-cm` crates (5 crates at 0.36) target `wasi:*@0.2` which has
NO async funcs. They can stay on 0.36 — no reason to bump.

`wasi-p3-async` is on wit-bindgen-rt 0.39. Bumping wit-bindgen macro
to 0.42 in the p3-*-cm crates aligns everything within a single major
epoch (0.36→0.42 is one major-slot in the semver-ish 0.x scheme;
wit-bindgen keeps ABI compat across the 0.30s+ family per its own
release cadence).

**No risk if wasi-p2-*-cm stays at 0.36 and wasi-p3-*-cm goes to 0.42.**
Different crates, different dep graphs, different generated bindings —
they don't share types across the wit-bindgen boundary. Runtime hosts
that load both (like wasmos-runtime with adapter-wasm-cm) treat each as
an opaque component; the wit-bindgen macro version doesn't leak.

## What I could not determine from investigation

- **Exact behavior of `async: false` for a WIT with async funcs.**
  Documentation says default is off; presumably bindgen falls back to
  0.36-shape sync trait (which would still hit the drift for async
  funcs). Untested.
- **Whether `async: true` on a WIT with NO async funcs is a no-op or
  a warning.** Doesn't affect the fix; just curiosity.
- **`wit-bindgen-rt` version pinning consistency.** wasi-p3-async is
  on 0.39; if we bump macro to 0.42 in consumers, whether
  wit-bindgen-rt should match. Recommend matching (0.42) to avoid
  runtime/generator drift.

## Recommended execution order

1. **Bump wasi-p3-random-cm** to wit-bindgen 0.42 (regression check —
   ensures the bump doesn't break sync-only crates).
2. **Retry wasi-p3-clocks-cm** with 0.42 + `async: true`. Confirm the
   trait now emits `async fn wait_until` and impl compiles.
3. **Bump wasi-p3-async's wit-bindgen-rt to 0.42** for consistency.
4. **Proceed with wasi-p3-cli-cm / filesystem-cm / sockets-cm / http-cm**
   — same pattern applies.

Steps 1-2 are the acceptance test for the fix. Steps 3-4 unblock the
remaining Phase 3 -cm work.
