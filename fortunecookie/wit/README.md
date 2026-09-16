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
  types/                    # package fortunecookie:types@0.1.0  (FC-0004 shared vocab)
    types.wit               # component-id, posix-time, severity, explanation, explanation-detail, attribute vocabulary
  core/                     # package fortunecookie:core@0.1.0  (FC-0004)
    world.wit               # the `verifier` world
    types.wit               # local types (decision, …) + re-export of the shared vocab
    context.wit             # runtime-provided `ctx` resource
    verify.wit
    produce.wit
    explain.wit
    delegate.wit
  manifest/                 # package fortunecookie:manifest@1.0.0  (FC-0003)
    package.wit             # package declaration + encoding-convention preamble
    types.wit               # manifest, principal, component-decl, delegation-record, …
  evidence/                 # package fortunecookie:evidence@0.1.0  (FC-0006)
    signatures.wit          # in-guest access to the signature table
  authorization/            # package fortunecookie:authorization@0.1.0  (FC-0009)
    grants.wit              # read-only view of effective grants
    authorizer.wit          # requested-grant emission from components
  revocation/               # package fortunecookie:revocation@0.1.0  (FC-0013)
    types.wit               # revocation-set, revocation-scope, revocation-entry
  broker/                   # package fortunecookie:broker@0.1.0  (FC-0010)
    broker.wit              # root broker + `session` resource
    audit.wit               # audit-event sink (runtime-imported)
    filesystem-broker.wit   # typed broker: WASI filesystem
    http-broker.wit         # typed broker: WASI HTTP
    pkcs11-broker.wit       # typed broker: PKCS#11
```

The `fortunecookie:types@0.1.0` sibling package exists so the FC-0004
shared vocabulary (`component-id`, `posix-time`, `severity`,
`explanation`, `explanation-detail`, and the attribute vocabulary
`attribute-key` / `attribute-value` / `attribute` / `attributes`) can
be imported by every other FortuneCookie package — including
`fortunecookie:authorization`, whose `grants` interface is itself
imported by the `fortunecookie:core` `verifier` world — without
creating a `fortunecookie:core` self-cycle.
`fortunecookie:core/types` re-exports the shared names via `use` so
consumers already inside `wit/core/` keep working unchanged.

The manifest and revocation packages carry the FC-0014 `/// @wire: bytes`
convention on 32-byte SHA-256 identifier fields so the mapping produces
CBOR byte strings rather than definite-length arrays. See FC-0014
§Doc-comment conventions.

## Versioning

Each package is versioned independently (semver at the `package` level).
Breaking changes require an RFC bump.

`wit/core/world.wit` also imports a WASI baseline (`wasi:clocks/wall-clock`,
`wasi:clocks/monotonic-clock`, `wasi:random/random`) and the FortuneCookie
signatures + grants interfaces. Additional capability imports (WASI HTTP,
filesystem, sockets, plus organizational packages) are wired per component
instance by the broker at instantiation time (FC-0010 § Static import
construction) — they do not appear in the baseline world.

The typed broker files reference WASI types (`wasi:filesystem/types@0.2.6.
{descriptor}`, `wasi:http/types@0.2.6.{outgoing-request,
future-incoming-response}`). WASI packages are pinned in
[`deps.toml`](./deps.toml) per FC-0009 § WASI version pins.

## Fetching WIT dependencies

WASI packages are managed by [`wit-deps`](https://github.com/bytecodealliance/wit-deps).
The authoritative pins live in `wit/deps.toml`; fetched trees land in
`wit/deps/` (gitignored).

```sh
cargo install wit-deps-cli   # once, per developer
make wit-deps                # fetch/refresh dependencies
make wit-deps-check          # verify without modifying
```

`cargo-component` and `wac` both accept `wit/deps/` as a resolution root
via their standard configuration. Runtime crates under `runtime/crates/`
inherit the same tree.

Bumping a pin in `deps.toml` is a spec change (FC-0009 § WASI version
pins) — do not bump without a corresponding RFC amendment.
