# WasmMachine

A capability-declared, content-addressed machine system.

Define a machine. Seal its identity. Run it anywhere. Verify everything.

```
wasmmachine run hello.json
wasmmachine run hello.json --target ssh://host01
wasmmachine run hello.json --json
```

Same machine. Same identity. Different target. Every artifact verified.

## What is a WasmMachine?

A WasmMachine is a sealed artifact graph: kernel, filesystem, tools, and capabilities — all content-addressed. The machine's identity is `digest(spec)`. It doesn't change when you move the machine to a different store, bundle it for transport, or deploy it to a different target.

```
MachineSpec
  kernel_ref:  blake3:a1b2c3...    (verified before run)
  rootfs_ref:  blake3:b2c3d4...    (verified before run)
  tools:       [jq@1.7.1, ...]     (capability-gated)
  profile:     1 CPU, 128MB, no network
```

Seal it:

```
$ wasmmachine seal machine.json
machine_id: blake3:9f3a7c12...
```

That digest is the identity. Change any field — the digest changes. There is no `:latest` tag.

## How is this different from Docker?

Docker packages an operational image — a layered filesystem with an entrypoint. Tags are mutable. Registries are the trust authority. Host access is ambient unless restricted.

WasmMachine derives identity from content. Artifacts are fetched by hint, admitted by digest. Deployment is admitted before execution. Attachments (filesystem, network) are realized from admitted bindings — the runner never invents host access.

| | Docker | WasmMachine |
|-|--------|-------------|
| Identity | Tag (mutable) | Content digest (immutable) |
| Trust root | Registry | Digest verification |
| Host access | Ambient, restrict with flags | Admitted bindings only |
| Transport | Push/pull layers | Content-addressed bundles |
| Admission | None (run anything pulled) | Capability + resource checks before launch |

## Quick Start

**1. Define a machine**

```json
{
  "schema_version": "1.0",
  "name": "hello-machine",
  "capability_profile": {
    "trust_mode": "strict",
    "filesystem": true,
    "network": false,
    "memory_bytes": 134217728,
    "cpus": 1
  },
  "kernel_ref": {
    "digest": "blake3:a1b2c3...",
    "size": 4000000,
    "media_type": "application/x-bzimage",
    "sources": [{ "uri": "local:/kernels/bzImage", "kind": "local" }]
  }
}
```

**2. Validate before running**

```
$ wasmmachine run hello.json --dry-run
machine: hello-machine (blake3:9f3a7c12...)
target: local
plan: admitted
diagnostics:
  spec_verified: [pass]
  memory_sufficient: [pass]
  artifact_size: [pass]
```

**3. Run**

```
$ wasmmachine run hello.json
machine: hello-machine (blake3:9f3a7c12...)
target: local
status: completed
exit_code: 0
```

**4. Bundle and transport**

```
$ wasmmachine bundle create hello.json --mode hydrated --out hello.wmachine
$ wasmmachine bundle inspect hello.wmachine
$ wasmmachine bundle ingest hello.wmachine   # on another machine
```

**5. Run remotely (same identity)**

```
$ wasmmachine run hello.json --target ssh://host01
machine: hello-machine (blake3:9f3a7c12...)   # same digest
target: ssh
status: completed
```

## Install tools

Tools are installed packages, not per-tool integrations. `command.exec("jq", args)` is the interface.

```
wasmmachine install tool jq
wasmmachine install tool ripgrep
wasmmachine install tool coreutils
```

Installing a tool changes the machine. It does not change the agent integration. Install-time policy and runtime policy are separate gates.

## Architecture

```
MachineSpec (identity)
  |
  +-- Storage Plane
  |     Resolver: source -> verified bytes
  |     Local Store: verified cache
  |     Bundle: transport packaging
  |
  +-- Deployment Plane
  |     Admission: capability + resource checks
  |     Attachments: realized from admitted bindings
  |     Local Runner: wasmtime direct
  |     Remote Runner: serialized trust boundary
  |
  +-- Agent Substrate
        Tool ABI v1 (frozen)
        MCP/Skill Projection
        Workflow Harness
        Operator Reports
```

## Trust Model

- **Digest is identity.** Not tags, not names, not storage locations.
- **Sources are hints.** The resolver fetches by URI but admits only by digest.
- **Store is a cache.** Every blob was verified at admission. The store is not a trust root.
- **Deployment is admitted.** The runner checks capabilities, resources, and policy before launch.
- **Attachments are realized.** Network, filesystem, and stdio come from admitted bindings. Nothing is ambient.
- **Remote execution is bounded.** Protocol versioning, identity verification, typed failure classification.

See [docs/threat-model.md](docs/threat-model.md) for the full threat model with 12 threats, mitigations, and explicit non-claims.

## Documentation

- [Product Claim](docs/product-claim.md) — what WasmMachine is and is not
- [Command Reference](docs/command-reference.md) — every command mapped to substrate operations
- [Golden Path](docs/golden-path.md) — end-to-end walkthrough with zero ambiguity
- [Threat Model](docs/threat-model.md) — 12 threats, mitigations, 6 non-claims

## Status

364 tests. 0 failures. Clean wasm32-wasip2 cross-compilation. Substrate frozen.

## License

See [LICENSE](LICENSE) for details.
