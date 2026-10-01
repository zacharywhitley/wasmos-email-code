# wasi-browser-io wit/

Imports: `wasmos:browser/console`, `wasmos:browser/opfs`, `wasmos:browser/fetch`.
Exports: `wasi:io/{error, poll, streams}@0.2.12`.

Populate `deps/` before `cargo build`:
```
wit/deps/
├── wasmos-browser/  <- from wasmos/wit/browser-primitives/
└── wasi-io/         <- from wasmos/wit/wasi-pinned/0.2.12/deps/wasi-io/
```
