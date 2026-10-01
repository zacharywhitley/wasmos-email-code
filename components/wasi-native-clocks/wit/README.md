# wasi-browser-clocks wit/

Imports:
- `wasmos:browser/clock@0.1.0` — from `wasmos/wit/browser-primitives/clock.wit`

Exports:
- `wasi:clocks/wall-clock@0.2.12`
- `wasi:clocks/monotonic-clock@0.2.12`

Before `cargo build --target wasm32-wasip2`, populate `deps/`:

```
wit/deps/
├── wasmos-browser/  <- symlink or copy from wasmos/wit/browser-primitives/
└── wasi-clocks/     <- symlink or copy from wasmos/wit/wasi-pinned/0.2.12/deps/wasi-clocks/
```

The wasi:clocks interface uses wasi:io/poll for the pollable
return of subscribe-instant/subscribe-duration.  Add
`wit/deps/wasi-io/` if your composed artifact declares those slots;
the 2-slot variant (`now` + `resolution`) does not need it.

Automation target: a Phase 2.1 follow-up adds a `wit-deps.toml`
+ build.rs symlinker so these deps are managed by convention rather
than by hand.
