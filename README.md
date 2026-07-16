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

## Specifications

The specification is being split into a family of RFCs modeled on how HTTP,
OCI, and WebAssembly evolve — a stable core with independently versioned
extensions. See [`spec/README.md`](./spec/README.md) for the current index.

## Contributing

See [`CONTRIBUTING.md`](./CONTRIBUTING.md).

## License

Apache License 2.0 — see [`LICENSE`](./LICENSE).
