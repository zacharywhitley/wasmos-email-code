# compose-dynlink adapter end-to-end scaffolding

Compose-verify smoke that proves `crates/compose-dynlink-adapter/`
wires cleanly through `wac plug` against a real
compose:dynlink-importing guest.

## What this tests

Runs [`verify-compose.sh`](./verify-compose.sh):

  1. Builds `crates/compose-dynlink-adapter/`.
  2. Builds `examples/guest-demo-compose-dynlink/` (a CLI-shaped
     Command guest that imports `compose:dynlink/linker` and calls
     `resolve_by_id("nested")` + `invoke("echo", b"hello")`).
  3. `wac plug`s guest + adapter into a single `.wasm`.
  4. Asserts the composed `.wasm`:
     - No longer imports `compose:dynlink/linker` (the adapter
       absorbed it).
     - Still imports the adapter's own residuals
       (`host:bootstrap`, `wasmos:runtime/{core,types,component-model}`,
       `sys:compose/types`, WASI baseline).
     - Preserves the guest's `run: func() -> s32` export.

Exits non-zero + prints the offending shape on any mismatch.

## What this does NOT test

The composed `.wasm` cannot actually EXECUTE yet under the
`wasmos-runtime` CLI. Running requires satisfying `host:bootstrap`
(so the adapter can fetch provider `.wasm` bytes) and
`wasmos:runtime/{core,types,component-model}` (so it can instantiate
providers via the portable frontend). The current CLI's `run`
subcommand wires WASI + host:wasmtime + wasmos:runtime but has no
bootstrap-artifact injection surface.

## Runtime plumbing (both paths landed)

The `host:bootstrap` half is now wired both ways — the shared
handler lives at `runtime/bootstrap-host/`, and two consumers
register it:

  **(a) CLI flag** —
        `wasmos-runtime run --component X.wasm --bootstrap-artifact name=path[:role[:digest]]`
        (repeatable). Parses each spec, reads the bytes, registers
        `wasmos_runtime_bootstrap_host::BootstrapHost` on
        `HostImports` under `host:bootstrap/bootstrap@0.1.0`, and
        passes it through `ExecutionContext::with_host_imports`.
        See `runtime/cli/src/main.rs`.

  **(b) Rust test** —
        `tests/bootstrap_handler.rs` in this crate. Five unit tests
        cover the handler's per-method value marshaling (list-artifacts
        returns Record entries in registration order; get-artifact
        returns Result::Ok with Bytes on hit or Result::Err with
        String on miss; args returns String list; unknown method
        errors). One integration test loads the composed .wasm
        produced by `verify-compose.sh`, registers a stub artifact
        named `"nested"`, and instantiates via
        `wasmos-runtime-select` — pinning the current failure mode
        so a future `wasmos:runtime/component-model` satisfier
        landing gets flagged for update.

## Remaining runtime gap

The composed `.wasm` still needs `wasmos:runtime/{core,types,
component-model}` satisfied to actually execute. Two options:

  - **Native satisfier** — a HostCall handler for
    `wasmos:runtime/component-model` that wraps wasmtime directly
    (mirror of `crates/adapter-wasmtime` but native-Rust, not
    wasm-guest). ~500 lines. Would let both the CLI + Rust test
    run the composed .wasm end-to-end.
  - **Fourth wac-plug layer** — plug `crates/adapter-wasmtime.wasm`
    onto the composed .wasm at build time. Its `host:wasmtime/*`
    imports would then need to be satisfied by the runtime CLI,
    which today's `wasmos-runtime` binary DOES natively via
    `src/host_wasmtime_*.rs`. The CLI at `runtime/cli/` uses the
    ADR-0029 abstraction and doesn't currently reach into that
    satisfier — flipping the CLI to consume `wasmos-runtime` (the
    root crate) directly, or wiring the abstraction to
    auto-provide host:wasmtime when running composed adapters,
    would land it.

Either closes the loop.

## Usage

```sh
bash tests/e2e-compose-dynlink/verify-compose.sh
```

Requires `cargo-component`, `wac`, and `wasm-tools` on `PATH`.
