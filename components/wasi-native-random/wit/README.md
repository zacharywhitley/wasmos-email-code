# wasi-browser-random wit/

Imports:
- `wasmos:browser/crypto@0.1.0`

Exports:
- `wasi:random/random@0.2.12`

Populate `deps/` before `cargo build`:
```
wit/deps/
├── wasmos-browser/  <- symlink or copy from wasmos/wit/browser-primitives/
└── wasi-random/     <- symlink or copy from wasmos/wit/wasi-pinned/0.2.12/deps/wasi-random/
```
