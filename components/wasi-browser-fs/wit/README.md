# wasi-browser-fs wit/

Imports: `wasmos:browser/opfs`, `wasi:io/streams`.
Exports: `wasi:filesystem/{types, preopens}@0.2.12`.

Populate `deps/` before `cargo build`:
```
wit/deps/
├── wasmos-browser/     <- from wasmos/wit/browser-primitives/
├── wasi-filesystem/    <- from wasmos/wit/wasi-pinned/0.2.12/deps/wasi-filesystem/
└── wasi-io/            <- from wasmos/wit/wasi-pinned/0.2.12/deps/wasi-io/
```
