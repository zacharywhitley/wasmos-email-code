# wasmos components — Rust wasm components in the browser-WASI arc

Rust wasm components that export `wasi:*` interfaces by importing
only the `wasmos:browser-*` primitives from
`wit/browser-primitives/`.  Composition surface:

```
Application composed wasm
          │  imports wasi:*
          ▼
wasi-browser-* components (this directory)
          │  imports wasmos:browser-*
          ▼
@wasmos/browser-primitives (JS host)
```

Each subdirectory is one component crate:
- `wasi-browser-clocks/`  — wasi:clocks/{wall-clock, monotonic-clock}
- `wasi-browser-random/`  — wasi:random/random
- `wasi-browser-cli/`     — wasi:cli/{environment, exit, stdin, stdout, stderr, terminal-*}
- `wasi-browser-io/`      — wasi:io/{error, poll, streams}
- `wasi-browser-fs/`      — wasi:filesystem/{types, preopens}
- `wasi-browser-http/`    — wasi:http/{types, outgoing-handler}  (Phase 2.6)

`wasi-browser-shared/` holds cross-cutting state types (resource
tables) used by cli ↔ io for stdio stream handle sharing.

Build:

```
# Build each component in isolation to avoid a Cargo quirk where
# the duplicate `panic_impl` lang item (one from no_std + talc, one
# from std via wit-bindgen-rt) collides when crates compile in
# parallel in the shared target dir.
for crate in \
    wasi-browser-random \
    wasi-browser-clocks \
    wasi-browser-cli \
    wasi-browser-io \
    wasi-browser-fs \
    wasi-browser-http ; do
  cargo build --release --target wasm32-wasip2 -p $crate
done
```

Each produces `target/wasm32-wasip2/release/wasi_browser_*.wasm`.

All six are `no_std` (talc allocator + inline panic handler) so no
wasi-libc links in and the composition surface is just the WIT
contract.  See `compositions/README.md` for the pilot composition.

See `cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md`
for the full arc plan.
