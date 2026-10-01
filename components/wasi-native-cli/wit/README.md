# wasi-browser-cli wit/

Imports: `wasmos:browser/env`, `wasmos:browser/console`.
Exports: `wasi:cli/*@0.2.12` (10 interfaces).

Populate `deps/` before `cargo build`:
```
wit/deps/
├── wasmos-browser/  <- from wasmos/wit/browser-primitives/
└── wasi-cli/        <- from wasmos/wit/wasi-pinned/0.2.12/deps/wasi-cli/
```

wasi-cli depends on wasi:io for its stream resource types, so also:
```
└── wasi-io/         <- from wasmos/wit/wasi-pinned/0.2.12/deps/wasi-io/
```
