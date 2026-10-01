# wasmos:native-* — Phase 4.3 WIT scaffold

Mirror of `wasmos:browser-*` for a Node (or other POSIX-shell) host.
Every interface here has the same shape as its browser-primitives
counterpart; the only difference between the two sets is which
runtime backs each primitive.  That symmetry is intentional —
Rust components in `@wasmos/wasi-browser-*` and the Phase 4.3
`@wasmos/wasi-native-*` sibling export the same `wasi:*@0.2.12`
interfaces and only differ in which `wasmos:*` package they import.

## Surface

| Interface | Backs | Node implementor |
|-----------|-------|------------------|
| `wasmos:native/env` | `wasi:cli/environment` | `process.env` + `process.argv` |
| `wasmos:native/console` | `wasi:cli/{stdout,stderr,stdin}` | `process.stdout.write` / `process.stdin` |
| `wasmos:native/clock` | `wasi:clocks/{wall-clock,monotonic-clock}` | `Date.now` + `process.hrtime.bigint` |
| `wasmos:native/crypto` | `wasi:random/random` | `crypto.randomBytes` |
| `wasmos:native/file` | `wasi:filesystem/{types,preopens}` | `fs.promises.open` with preopens |
| `wasmos:native/fetch` | `wasi:http/outgoing-handler` | global `fetch` (Node 18+) or injectable `undici` |

## What is NOT in this directory

- **Rust components** (`wasi-native-{cli,io,fs,clocks,random,http}`)
  — mirror of `components/wasi-browser-*`, one per wasi:*
  interface group, importing from `wasmos:native/*`.  Phase 4.3
  Rust work; not scaffolded yet.
- **Node JS seam package** (`@wasmos/native-primitives`) — mirror
  of `@wasmos/browser-primitives` that implements the 6 interfaces
  above against Node APIs.  Phase 4.3 JS work; not scaffolded yet.
- **Compositions** — `.wac` recipes that compose a native-shape
  `.composed.wasm` with the `wasi-native-*` set.  Phase 4.3 host
  work.

## Scope decisions

Byte-for-byte identical with `wasmos:browser-*`'s
`design-decisions.md`:
- Preopens by index, flat paths within.
- Byte-level console writes.
- Static env + args at construction.
- Streaming responses in fetch.

The symmetry lets a composed `.wasm` with `wasi:*@0.2.12` imports
pick either the browser or the native implementor set at
`wac compose` time without recompiling the app component.
