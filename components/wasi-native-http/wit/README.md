# wasi-browser-http wit/

Imports: `wasmos:browser/fetch`, `wasi:io/streams`.
Exports: `wasi:http/{types, outgoing-handler}@0.2.12`.

Populate `deps/` before `cargo build`:
```
wit/deps/
├── wasmos-browser/     <- from wasmos/wit/browser-primitives/
├── wasi-http/          <- from wasmos/wit/wasi-pinned/0.2.12/deps/wasi-http/
└── wasi-io/            <- from wasmos/wit/wasi-pinned/0.2.12/deps/wasi-io/
```
