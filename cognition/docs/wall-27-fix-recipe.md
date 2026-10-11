# Wall #27 — fix recipe

Companion to `docs/wall-27-investigation.md`. Records the exact file paths + patch shapes for the recommended fix so it can be executed mechanically. Not applied here because it requires cross-repo work + a browser-JSPI verification pass, and the cognition adopt-mode is currently not blocking user-visible work.

## Summary

Align `wasip2:host/primitives.random-get-bytes` from `u32` to `u64` so it matches the `wasi:random/random@0.2.x` spec its consumers (wit-component's `wasi_snapshot_preview1` adapter) were built against. Removes the u32/u64 signature mismatch documented in `wall-27-investigation.md` §4.

## Files to change

### wasi-rs (10 WIT copies + 2 Rust shims + regenerate bindings)

The `host-primitives.wit` file is duplicated per-cm-crate (each shim carries its own copy of its imports). All ten need the same one-line change:

```
crates/wasi-p2-cli-cm/wit/deps/wasip2-host/host-primitives.wit:123
crates/wasi-p2-clocks-cm/wit/deps/wasip2-host/host-primitives.wit:123
crates/wasi-p2-filesystem-cm/wit/deps/wasip2-host/host-primitives.wit:123
crates/wasi-p2-io-cm/wit/deps/wasip2-host/host-primitives.wit:123
crates/wasi-p2-random-cm/wit/deps/wasip2-host/host-primitives.wit:123
crates/wasi-p3-cli-cm/wit/deps/wasip2-host/host-primitives.wit:123
crates/wasi-p3-clocks-cm/wit/deps/wasip2-host/host-primitives.wit:123
crates/wasi-p3-filesystem-cm/wit/deps/wasip2-host/host-primitives.wit:123
crates/wasi-p3-random-cm/wit/deps/wasip2-host/host-primitives.wit:123
crates/wasi-p3-sockets-cm/wit/deps/wasip2-host/host-primitives.wit:123
```

Change in each:

```diff
-    random-get-bytes: func(len: u32) -> list<u8>;
+    random-get-bytes: func(len: u64) -> list<u8>;
```

Then simplify the Rust shims that clamped u64 → u32:

- `crates/wasi-p2-random-cm/src/lib.rs:47-61` — replace the clamping loop with a direct passthrough:
  ```rust
  fn get_random_bytes(len: u64) -> Vec<u8> {
      host::random_get_bytes(len)  // primitive now takes u64
  }
  ```
- `crates/wasi-p3-random-cm/src/lib.rs` — same change if present.

Regenerate wit-bindgen bindings (`cargo build` should do it) and rebuild the componentized cdylibs (`wasm-tools component new`).

### cognition (JS router)

`web/src/runtime/speech.js:162-166`:

```diff
     'random-get-bytes': (args) => {
-      const len = args[0]?.val ?? 0;
+      const raw = args[0]?.val;
+      const len = typeof raw === 'bigint' ? Number(raw) : (raw ?? 0);
       const bytes = readRandom(len);
       return encodeFrame([val.list(Array.from(bytes, (b) => val.u8(b)))]);
     },
```

Also `web/src/runtime/speech.js:127` in the `NAMES` list — no change needed (name stays `random-get-bytes`).

### Rebuild + verify

From `~/git/cognition`:

```
bash scripts/compose.sh                    # rebuild all composed wasms with new wasi-rs shims
node web/scripts/build-runtime.mjs           # rebuild inflect.runtime.wasm + copy to web/public/runtime/
cd web && node --test test/adopt.test.mjs  # regression control should now cross the wall
```

Success = the round-trip synthesize test un-skips + records an MD5 (or a NEW wall surfaces — repoint the regex). Same-shape failure = the u32/u64 hypothesis wasn't the load-bearing issue; look further.

## Why not applied here

1. **Cross-repo blast radius.** The 10 WIT copies in wasi-rs mean other wasi-p2 consumers get the signature change too. Any downstream host that provides `wasip2:host/primitives.random-get-bytes` at u32 stops linking. The right rollout coordinates a wasi-rs release with a note in the CHANGELOG.
2. **JSPI-only verification.** The cognition adopt test's regression control passes today (matches `msg=.*host-call: unreachable`), so a native `cargo test` alone won't confirm the fix crossed the wall. Confirmation needs the wasmos-browser JSPI harness, which is browser-only.
3. **Alternative fix might be better.** The trace's wire-arity mismatch (1 slot sent when 2 params expected) could indicate a wac composition bug that the u32→u64 change happens to work around, not fix. A wac-side fix (refuse to plug interfaces whose canonical-ABI flattened shapes disagree, or emit a shim that widens `u32 → u64` cleanly) would be more principled.

Path forward: apply the fix on a branch in wasi-rs, rebuild the composed wasms, run the browser JSPI test, confirm audio bytes come out. If yes → land the change with a CHANGELOG note. If no → the wac-shape hypothesis is stronger and the fix belongs upstream in wac.
