# wasmos

The wasmOS product stack — daemon, client, CLI toolchain, and reference
composer/adapter/controller components that consume the wasmos-runtime
capability control-plane abstraction.

## Layout

```
wasmos-daemon/          Unix-socket RPC daemon that hosts tegmentum:runtime
wasmos-client/          Native Rust SDK for talking to the daemon
wasmos-rpc-codec/       Wire codec shared by daemon + client
wasmosctl/              CLI for the daemon (sessions, jobs, tokens)
wasmtime-cli/           Reference embedder — hosts wasmos-runtime + adapter-wasmtime
manifest-runner/        Deployment manifest execution engine
composer/               Composition orchestrator (WCO integration)
manifests/              JSON deployment manifests + compiled artifacts
crates/
  compose-dynlink-adapter/  Runtime composition-time linker adapter
  controller-allow-all/     Reference admission controller (allow every workload)
examples/
  guest-demo-embedder-info/ Guest that verifies the CLI registers host:wasmtime@0.11.0
  guest-demo-seed/          Guest that programmatically emits its own deployment manifest
wit/deps/               Vendored WIT packages (see wit/README.md — drift-check required)
```

## Cross-repo dependency

`manifest-runner` and `wasmtime-cli` depend on the runtime-abstraction
via git-dep pinned by SHA:

```toml
wasmos-runtime = { git = "https://github.com/tegmentum/wasmos-runtime.git", rev = "..." }
```

For local dev against a sibling checkout, uncomment the `[patch]`
section in the root `Cargo.toml`.

## Testing against wasmos-runtime fixtures

The `wasmtime-cli` tests reach for compiled adapter/guest wasm blobs at
paths that live in `wasmos-runtime`'s build tree. Set
`WASMOS_FIXTURE_ROOT` to point at a wasmos-runtime target dir (or a
fixtures tree that mirrors it) so those tests find their inputs;
otherwise they loud-skip with a hint.
