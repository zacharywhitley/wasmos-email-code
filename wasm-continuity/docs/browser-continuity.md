# Browser continuity — freeze and restore in a tab

Both halves of the `ContinuityEnvelope` lifecycle run inside a
browser tab. Freeze-in-browser shipped in `a9779f2` / `fc30688` /
`723560d` alongside the pre-existing restore-in-browser lane; the
elena-wasm `continuity-browser` example consumed both halves in
`6b3c0c2`, closing ladder step 4. The demo page is a genuine source
of envelopes, not just a destination.

## The two crates

- **`crates/wasm-continuity-engine-browser`** — companion to
  `wasm-continuity-preemption-wasmtime`. Where the wasmtime adapter
  reaches straight into `Store` memory to build a `FreezeRequest`,
  the browser adapter models the workload as providing snapshot
  bytes on request — the substrate never walks the guest's linear
  memory itself. Exposes `BrowserContinuityEngine`, a thin Rust
  wrapper around `Substrate::freeze_and_commit` that takes a
  workload-supplied `FreezeInputs` and returns a sealed
  `ContinuityEnvelope` (or its canonical JSON bytes for the JS
  side). Compiles on every target; the wasm-bindgen surface in the
  `js` module is `#[cfg(target_arch = "wasm32")]` and stays out of
  the host workspace check.

- **`crates/wasm-continuity-example-counter-wasm`** — the shim that
  ships the concrete browser exports. Previously exposed only
  `restore(envelopeBytes)`; now also exposes `bootstrap()`,
  `increment()`, `value()`, and `freeze()`. The freeze half owns a
  `BrowserContinuityEngine` in a per-tab `thread_local!` session
  and returns a `Uint8Array` of canonical envelope bytes on
  `freeze()`. Those bytes are consumable by the shim's own
  `restore` on the destination side, by the native
  `cross_process_restore` binary, or by any future runtime-guest
  lane that agrees on the same envelope schema.

## The wire

Same `ContinuityEnvelope` (BLAKE3-sealed canonical JSON) that the
native lane already produces. The browser lane never introduces a
distinct wire shape — the whole design is that `Substrate::restore`
does not care where the envelope came from. A native
`cross_process_freeze -- 5` and a browser `bootstrap →
increment × 5 → freeze` produce byte-identical logical state (the
`CounterState` bytes are workload-defined and independent of the
lane); the envelope shells differ only in the randomised
`workload_id` and any per-run reason strings.

## Build

```sh
wasm-pack build --target web --release \
    crates/wasm-continuity-example-counter-wasm
```

Produces `pkg/` with all six JS-visible exports.

## Verification

Roundtrip covered by:

- `cargo test -p wasm-continuity-engine-browser`
  (four host-side tests, including "browser-lane freeze produces
  the same logical bytes as the native-lane freeze given the same
  workload id and command sequence")
- `cargo test -p wasm-continuity-example-counter-wasm`
  (four host-side tests, including
  `browser_freeze_restore_roundtrip_preserves_the_counter`:
  bootstrap → increment × 5 → freeze → restore reproduces value 5
  with a stable workload id)
- The elena-wasm continuity-browser Playwright spec asserts the
  restore side end-to-end; a freeze-side spec is the natural
  follow-up.

## What the browser adapter does not do

- **Preemption.** The wasmtime adapter injects a yield-trap at every
  function entry. The browser has no equivalent primitive
  today — JSPI-style continuations would be the natural fit but are
  not deployed. Freeze in the browser therefore happens at a
  workload-chosen safe point (the shim's `freeze()` export is the
  workload's own signal).
- **Componentisation.** The shim is wasm-bindgen only. A wasm-cm
  runtime-guest lane remains a separate future integration —
  documented in `elena-wasm/docs/continuity-demo.md` as "Path B".

## Follow-up in `elena-wasm`

The browser example at `elena-wasm/examples/continuity-browser/`
currently drives the restore half only. A follow-up commit there
will:

1. Add UI controls that call the shim's new `bootstrap`,
   `increment`, and `freeze` exports.
2. Extend the Playwright spec to assert the freeze half end-to-end
   (bootstrap → increment × N → freeze → restore returns a counter
   at N with matching workload id).
3. Update `docs/continuity-demo.md` ladder step 4 from "still open"
   to "closed via Path A" and cite this doc for the underlying
   substrate change.
