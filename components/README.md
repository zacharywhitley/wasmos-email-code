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
cargo build --release --target wasm32-wasip2 \
    -p wasi-browser-clocks \
    -p wasi-browser-random \
    -p wasi-browser-cli \
    -p wasi-browser-io \
    -p wasi-browser-fs
```

Each produces `target/wasm32-wasip2/release/wasi_browser_*.wasm`.

See `cognition/docs/browser-wasi-wit-components-plan-2026-10-01.md`
for the full arc plan.
