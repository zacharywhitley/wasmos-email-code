# Reference runtime

Reference verifier for FortuneCookie artifacts.

The runtime is responsible for the eight phases described in FC-0005:

1. Load artifact.
2. Validate manifest signature.
3. Resolve referenced components.
4. Instantiate WebAssembly Components.
5. Provide execution context.
6. Execute the authorization graph.
7. Aggregate results.
8. Return an authorization decision.

## Scope

- Parse the `.fc` artifact format (FC-0002).
- Validate the manifest (FC-0003) and signatures (FC-0006).
- Resolve embedded and referenced components (FC-0008), with local caching.
- Instantiate WebAssembly Components against the standard WIT world (FC-0004).
- Expose standard capability interfaces (FC-0009).
- Execute the authorization graph and aggregate results.

Non-goals for the reference runtime:

- Being the fastest possible verifier. Independent implementations are
  encouraged; the reference runtime prioritises clarity, spec correctness, and
  interoperability.
- Bundling policy. Reusable authorization components live under
  [`components/`](../components/), not here.

## Language

The reference runtime is written in **Rust** on **wasmtime `=46.0.1`**.

The overall system is intentionally language-neutral — WIT is the contract and
any conforming runtime, in any language, is welcome — but the initial reference
implementation is Rust so the specification can co-evolve against real code.

`wasmtime` is pinned exactly (`=46.0.1`) in `runtime/Cargo.toml` while the
component model surface is still stabilising; the pin is bumped intentionally,
never by a lockfile refresh.

## Layout (planned)

```
runtime/
  README.md
  Cargo.toml          # virtual workspace, pins wasmtime = "=46.0.1"
  crates/
    fc-artifact/      # .fc parser and canonicalization
    fc-verify/        # signature validation
    fc-runtime/       # component instantiation + graph execution
    fc-cli/           # `fc verify` and friends
```

None of the crates exist yet — they land alongside FC-0010.
