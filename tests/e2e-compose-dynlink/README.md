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

## Runtime gap — closed

`tests/full_execution.rs` — a native Rust harness that drives the
composed 3-layer `.wasm` (guest ⊕ compose-dynlink-adapter ⊕
adapter-wasmtime) to completion end-to-end. Uses raw wasmtime +
the top-level `wasmos-runtime` crate's `add_all_to_linker` (which
satisfies host:wasmtime + host:bootstrap + host:caps + everything
else the wasmos runtime provides) + populates
`HostState.bootstrap.artifacts` with the echo-provider bytes under
the name `"nested"`. Guest calls `resolve_by_id("nested")` +
`invoke("echo", b"hello")`, chain returns 5 bytes, test asserts
`run() == 5`. **PASSES.**

### One subtlety this exposed

The compose:dynlink/endpoint@0.1.0 WIT declares
`handle: func(method, payload) -> result<list<u8>, error>` — a
variant return. `wasmos:runtime/types.value` today has NO variant
arm (v-i32/v-i64/v-string/v-bytes/v-null only), so a
`Val::Result(...)` lowered from a wasmtime call can't round-trip
through the value channel. adapter-wasmtime's invoke returns an
error to compose-dynlink-adapter, which surfaces as an invoke
failure at the guest.

Workaround: `examples/echo-provider-compose-dynlink/` exports bare
`handle: func(method, payload) -> list<u8>` at the world root
instead of via the interface. compose-dynlink-adapter tries the
top-level `handle` first, falls back to
`compose:dynlink/endpoint@0.1.0#handle` on miss. When the value
channel grows a variant arm (real close of the invoke gap), the
adapter can prefer the interface-namespaced form for its richer
error signaling.

Documented in `crates/compose-dynlink-adapter/src/lib.rs`
§"Invoke gap".

## Usage

```sh
bash tests/e2e-compose-dynlink/verify-compose.sh
```

Requires `cargo-component`, `wac`, and `wasm-tools` on `PATH`.
