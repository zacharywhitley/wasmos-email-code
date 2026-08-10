# ADR-001 — CLI stdio stream constructors

- Status: **Accepted**
- Date: 2026-07-23
- Related: `crates/wasi-p2-cli-cm/`, `crates/wasi-p2-io-cm/`,
  `wit/host-primitives.wit`

## Context

`wasi-p2-cli-cm` exports `wasi:cli/stdin@0.2.6`, `stdout`, and `stderr`.
Each of the three `get-*` functions must return an owned handle typed
against the imported `wasi:io/streams` resource — `input-stream` for
`get-stdin`, `output-stream` for the other two. The current bodies trap
with `unimplemented!()` because no constructor exists on the wire.

Two designs were considered:

- **(a) `wasip2:host/primitives` stdio-handle leaf.** Add
  `stdio-input-handle: func() -> u32` /
  `stdio-output-handle: func(kind: u32) -> u32` to the host-primitives
  boundary. `wasi-p2-cli-cm` imports host-primitives, wraps the u32 via
  wit-bindgen's `InputStream::from_handle`, and returns.
- **(b) Factory export on `wasi-p2-io-cm`.** Add a small
  `tegmentum:wasi-p2-io-cm/stdio-factory` interface exported by
  `wasi-p2-io-cm`. `wasi-p2-cli-cm` imports it and returns the handles
  the factory produces.

## Decision

**Adopt option (b).** `wasi-p2-io-cm` gains a
`tegmentum:wasi-p2-io-cm/stdio-factory` interface with
`stdio-input`, `stdio-output`, and `stderr-output` factory functions.
`wasi-p2-cli-cm` imports that interface and forwards each `get-*` call
to it. Composition wires cli-cm's factory import to io-cm's factory
export via `wac plug`.

## Rationale

Option (a) is a **fake-success trap** in the current scope. wit-bindgen's
`InputStream::from_handle(u32)` presumes the u32 already indexes a
resource in *this instance's imported-resource table*. Those tables are
populated by the Component Model linker when it wires an import to
another instance's export — not by leaf-op host calls. A u32 returned
from `wasip2:host/primitives.stdio-input-handle` would refer to an
OS-level file descriptor in the host process, not to an entry in
cli-cm's imported-resource table for `wasi:io/streams.input-stream`.

Making option (a) work end-to-end would require the host itself to:
1. Instantiate `wasi-p2-io-cm` and reach into its exported resource table
   to mint a `ComponentInputStream { kind: Stdin }`.
2. Inject the resulting handle into cli-cm's imported-resource table for
   `wasi:io/streams.input-stream`.

Both steps are Component Model linker responsibilities that
`wasip2:host/primitives` — a scalar, WASI-agnostic leaf-op boundary
(see ADR wording in `wit/host-primitives.wit`) — explicitly does not
know about. The "u32 is the wire" note there is load-bearing: it locks
out CM-resource-shaped leaves. Adding stdio-handle leaves that pretend
to return CM resource ids would break that invariant and still not
work without host-side plumbing that is out of scope for this task.

Option (b) works because the `input-stream`/`output-stream` handles
`wasi-p2-io-cm` hands out live in io-cm's own exported-resource table.
When `wac plug --plug wasi_p2_io.component.wasm wasi_p2_cli.component.wasm`
composes the two components, io-cm's `stdio-factory` export becomes
cli-cm's `stdio-factory` import, and the returned handles are — by
construction — valid entries in the imported-resource table cli-cm
sees. The coupling this introduces (cli-cm ↔ io-cm at the component
level) is coupling that already exists: cli-cm's `get-stdin` return
type *is* io-cm's exported resource type. Naming that coupling with an
explicit factory interface makes it enforceable rather than implicit.

The interface lives in the `tegmentum:wasi-p2-io-cm` package, not
`wasi:io`, because `wasi:io` is a spec-owned namespace we do not
extend. Downstream code that wants to swap `wasi-p2-io-cm` for a
different `wasi:io/streams` provider needs an equivalent factory
export, and giving it a tegmentum-scoped name makes the "this is a
non-standard extension" reading obvious.

## Consequences

- `wasi-p2-io-cm`'s WIT world grows one exported interface
  (`tegmentum:wasi-p2-io-cm/stdio-factory`). Existing `wasi:io/*`
  exports are unchanged.
- `wasi-p2-cli-cm`'s WIT world drops `import wasi:io/streams@0.2.6`
  in favour of `import tegmentum:wasi-p2-io-cm/stdio-factory` — the
  factory `use`s the `wasi:io/streams` resource types so the transitive
  import stays as a `use`. The exported `wasi:cli/{stdin,stdout,stderr}`
  return-type surface is identical.
- `wasip2:host/primitives` is not touched. `tools/host-primitives-codegen`
  is not rerun.
- `wac plug` order becomes prescriptive: io-cm must be plugged into
  cli-cm before either is composed with a downstream app.

## Alternatives considered

- **Option (a) as above** — rejected, see rationale.
- **Skipping the factory and letting each caller construct handles
  through a host-side CM linker.** Rejected: forces every embedder
  (Endive JVM, wasmtime CLI, browser) to implement CM-resource-table
  injection, which is exactly what putting the factory in a portable
  guest-side component avoids.
- **Merging `wasi-p2-cli-cm` and `wasi-p2-io-cm` into one crate.**
  Rejected: breaks the one-crate-per-WASI-package layout the rest of
  the tree follows and drags `wasi:io` back into a component that is
  otherwise about CLI concerns.
