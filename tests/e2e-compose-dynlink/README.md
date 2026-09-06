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

## Follow-ons for full runtime execution

Two plumbing paths, either sufficient:

  **(a)** Extend `runtime/cli/src/main.rs` with a
        `--bootstrap-artifact name=path[:role[:digest]]` flag. Add a
        `HostImports::new().register("host:bootstrap/bootstrap", ...)`
        call in `run_component` when the flag is present. Small
        (~50 lines) but touches the operator CLI surface.

  **(b)** Add a Rust test harness in `tests/e2e-compose-dynlink/`
        (rename the existing `.sh` to a `#[test]` alongside it) that
        consumes `wasmos-runtime-api` directly:

        ```rust
        let imports = HostImports::new()
            .register_sync("host:bootstrap/bootstrap", bootstrap_handler);
        let ctx = ExecutionContext::new()
            .with_wasi(WasiEnvironment::inherit_stdio())
            .with_host_imports(imports);
        let mut instance = runtime.instantiate(&component, ctx).await?;
        let ret = instance.call_export("run", vec![]).await?;
        assert_eq!(ret, vec![Value::S32(_ok_len)]);
        ```

        `bootstrap_handler` implements `list-artifacts` +
        `get-artifact` by reading bytes from a fixture directory
        keyed by artifact name.

Either path makes `wasmos-runtime run <composed.wasm>` (or a Cargo
test) return the guest's actual `run()` value, closing the loop.

## Usage

```sh
bash tests/e2e-compose-dynlink/verify-compose.sh
```

Requires `cargo-component`, `wac`, and `wasm-tools` on `PATH`.
