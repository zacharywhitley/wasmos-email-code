# WIT

This directory holds the interface definitions this repository is organised
around.

## `host-primitives.wit`

The WasmCM-style small, opaque boundary at the *bottom* of the sandwich.
This is the WIT the Java (Endive) shim implements, and the only WIT the
`wasi-p2-*` Rust crates import from below. Every host-primitive is a leaf
operation with no WASI-shaped concepts inside it: get a UTC nanosecond
count, read bytes into a buffer, get the length of an environment
variable, etc.

If a proposed primitive can be derived in Wasm from what is already here,
it does not belong in `host-primitives.wit`. That discipline is directly
inherited from
[`wasm-cm/docs/decisions/ADR-002-core-engine-boundary.md`](https://github.com/tegmentum/wasm-cm/blob/main/docs/decisions/ADR-002-core-engine-boundary.md).

## `wasi/`

A vendored snapshot of the WASI 0.2.3 WIT files this repository is
implementing (source:
<https://github.com/WebAssembly/WASI/tree/v0.2.3/wasip2>). Every file
here is untouched from upstream; when we roll to a newer WASI release
this directory is replaced wholesale rather than patched.

Scoped in this scaffold to `wasi:cli`, `wasi:io`, `wasi:clocks`,
`wasi:random`, `wasi:filesystem`. `wasi:sockets` and `wasi:http` are out
of scope for the initial architecture proof; when they land they get
their own crates and drop into `wit/wasi/` the same way.
