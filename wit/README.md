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

## Layout (planned)

```
wit/
  fortunecookie/
    world.wit          # the FortuneCookie world exposed to components
    verify.wit
    produce.wit
    explain.wit
    delegate.wit
    types.wit
```

## Versioning

Interfaces follow semver-style versioning at the package level
(`package fortunecookie:core@0.1.0`). Breaking changes bump the major version
and land through an RFC.

Nothing lives here yet — interfaces will be introduced alongside FC-0004.
