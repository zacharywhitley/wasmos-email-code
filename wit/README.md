# WIT interfaces

Standard WIT (WebAssembly Interface Type) definitions for FortuneCookie.

Every FortuneCookie component communicates with the runtime exclusively through
the interfaces defined here. Language- and runtime-specific bindings are
generated from these files; there is no host-specific ABI.

## Planned interfaces

The initial interface set corresponds to the standard component categories
described in FC-0001:

| Interface | Purpose                                               |
| --------- | ----------------------------------------------------- |
| `verify`  | Evaluate authorization and return a `decision`.       |
| `produce` | Compute or retrieve `attributes` used downstream.     |
| `explain` | Produce human-readable diagnostics.                   |
| `delegate` | Produce delegated (attenuated) capabilities.         |

Shared types (`context`, `decision`, `attributes`, `explanation`,
`delegation`) will live in a common `types` interface.

Standard capability interfaces (clock, HTTP, filesystem, identity, TPM, ...)
are specified in FC-0009. They extend the WASI baseline where possible so that
existing WASI-targeting toolchains work out of the box.

## Layout

```
wit/
  core/                # package fortunecookie:core@0.1.0
    world.wit          # the `verifier` world
    types.wit          # shared types (attribute, decision, explanation, …)
    context.wit        # runtime-provided `ctx` resource
    verify.wit
    produce.wit
    explain.wit
    delegate.wit
  capabilities/        # package fortunecookie:capabilities@0.1.0  (FC-0009, planned)
```

## Versioning

Interfaces follow semver-style versioning at the package level
(`package fortunecookie:core@0.1.0`). Breaking changes bump the major version
and land through an RFC.

The `fortunecookie:capabilities@0.1.0` package is specified in FC-0009 and
is not yet populated. `world.wit` imports it aspirationally; components
targeting `wit/core/` today should use the `--wit-path` option of their
bindings tool with any capability shim they need.
