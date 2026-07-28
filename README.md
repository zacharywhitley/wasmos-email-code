# FortuneCookie

Portable executable capabilities for distributed authorization.

**Status:** Draft — architecture and specification are experimental. No production runtime exists yet.

## What is a FortuneCookie?

A FortuneCookie is a signed collection of WebAssembly components that a verifier
executes to reach an authorization decision. Instead of transporting authorization
as serialized policy that some application-specific engine interprets, FortuneCookie
transports the policy itself, as portable executable software.

Any language that targets the WebAssembly Component Model can be used to author
authorization components. Any runtime that implements the standard WIT interfaces
can verify them.

## Why?

Traditional authorization systems — JWT, OAuth scopes, Macaroon caveats, Biscuit
Datalog, XACML, Rego — all serialize policy as data that some verifier must
interpret. Every system reinvents its own policy language and every application
implements another interpreter.

FortuneCookie collapses that stack by treating authorization as software
distribution:

- **Portable** — components run on any WebAssembly Component Model runtime.
- **Language independent** — Rust, Go, C, Kotlin, AssemblyScript, and anything
  else that compiles to a WebAssembly Component.
- **Offline verifiable** — no central authorization service required.
- **Delegable** — authority attenuates through composition, like Macaroons.
- **Reusable** — authorization becomes a shared library ecosystem.
- **Cryptographically verifiable** — every component is signed.

## Repository layout

| Path          | Purpose                                                       |
| ------------- | ------------------------------------------------------------- |
| `spec/`       | RFC family describing the artifact, manifest, WIT, and trust. |
| `wit/`        | Standard WIT interface definitions.                           |
| `runtime/`    | Reference verifier runtime.                                   |
| `components/` | Standard reusable authorization components.                   |
| `examples/`   | End-to-end example artifacts and integrations.                |

See each subdirectory's `README.md` for what currently lives there.

## Building from a fresh checkout

`cargo build --workspace` inside `runtime/` will fail on a clean clone
until the WIT dependency tree is materialised. This is an
onboarding step, not a build system bug: `wit/**/deps/` is
gitignored (external WASI packages are fetched, not vendored;
FortuneCookie's own sibling packages are symlinked into the
per-package `deps/` slots at build-tooling time). Bootstrap:

```bash
# Install the fetcher once per machine (cargo tool).
cargo install wit-deps-cli

# From the repo root, fetch WASI deps + materialise sibling-package
# symlinks so wit-parser + wit-bindgen can resolve every `import`.
make wit-deps
make wit-deps-link

# Now the workspace builds.
cd runtime && cargo build --workspace
```

`make wit-deps-check` verifies the pinned URLs in
`wit/deps.toml` still match what's on disk — safe to run in CI to
catch drift.

The two `cargo-component` guest crates (`fc-admission-component`
and `fc-opa-bridge`) are excluded from the workspace and build
via `cargo component build --release` from inside their
directories. The `fc-admission-wasm` crate ships pre-built
component bytes so downstream hosts consume them without
running `cargo component build` themselves.

## Specifications

The specification is being split into a family of RFCs modeled on how HTTP,
OCI, and WebAssembly evolve — a stable core with independently versioned
extensions. See [`spec/README.md`](./spec/README.md) for the current index.

## Contributing

See [`CONTRIBUTING.md`](./CONTRIBUTING.md).

## License

Apache License 2.0 — see [`LICENSE`](./LICENSE).
