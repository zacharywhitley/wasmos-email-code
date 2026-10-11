# Browser-lane WASI via WIT-defined components — scoping

Session 2026-10-01.  Scopes the architectural move from the current
browser-lane WASI pattern (JS routers in cognition's `web/src/runtime/`
providing `wasi:*` to the composed wasm via `WasmosBrowserInvoker`'s
`wasmcm_register_host_provider` plumbing) to the proper form: wasm
components that implement `wasi:*` by importing a tightly-scoped set
of WIT-defined browser primitives.

Companion doc: [vela-adopt-lane-api-friction-2026-09-30.md](./vela-adopt-lane-api-friction-2026-09-30.md).

## What's wrong today

Three symptoms of the same root cause.

**(1) Two shapes of WASI implementation coexist.**  The native path
runs composed `.wasm` artifacts (`dist/detect.composed.wasm`,
`dist/segment.composed.wasm`, `dist/ocr-pipeline-ort.wasm`) that
import `wasi:*@0.2.12` and are satisfied by wasmtime's native host.
The browser path takes a *different* `.adopt.wasm` build with an
internal wasi-rs shim stack that collapses `wasi:*` down to a single
`wasip2:host/primitives@0.1.0` interface, and resolves that interface
through hand-written JS routers in `web/src/runtime/speech.js` +
`wasi-fs-impl.js` + `wasi-io-impl.js` + `wasi-http-impl.js`.

Result: every capability has two builds and two host paths.  Compose
scripts duplicate across native + adopt variants.  Running a native
artifact in the browser fails at instantiate because the browser side
registers `wasi:*@0.2.3` names and the artifact imports `@0.2.12`
(as hit this session with the detect scoping).

**(2) The browser WASI implementation is JS, not WIT.**  Every
browser-side `wasi:*` implementation lives as a JS router that
decodes a byte frame, calls into a JS function, re-encodes a byte
frame.  There are no WIT interfaces defining what the browser platform
actually offers — just an informal "whatever cognition's JS files
happen to implement."  Three downsides:
- Any new consumer (another wasmos host, another browser-lane
  project) has to reinvent the JS router zoo.
- Correctness is per-call opinion, not contract-checkable.  The
  current `wasi:cli/stdout` returns `val.own(0)` as a stream handle
  without registering a real stream; that works today only because
  no path exercises the resulting handle in a way that catches the
  lie.
- The browser lane does more work than it should: there's no
  component-boundary opportunity for the wasi:* implementor to be
  composed in once and reused across workloads.

**(3) Browser-specific concerns leak everywhere.**  `console.log`
calls for stdout, `OPFS` reads for filesystem, `fetch()` for
`wasi:http` all appear inline inside the per-interface routers.  A
new browser primitive (say, `IndexedDB` as a storage backend) would
land in half a dozen files.

## The target shape

```
┌─────────────────────────────────────────────────────────┐
│ Application composed wasm                               │
│ (detect / segment / ocr / embed / …)                    │
│                                                         │
│   imports:  wasi:cli/*@0.2.12,                          │
│             wasi:io/*@0.2.12,                           │
│             wasi:filesystem/*@0.2.12,                   │
│             wasi:http/*@0.2.12,                         │
│             host:onnx-runtime@0.1.0, …                  │
└────────────────────────▲────────────────────────────────┘
                         │  WIT-level composition
                         │  (same for native + browser)
┌────────────────────────┴────────────────────────────────┐
│ @wasmos/wasi-browser  (NEW wasm components)             │
│                                                         │
│   @wasmos/wasi-browser-cli      — stdin/stdout/stderr   │
│                                   via wasmos:browser-   │
│                                   console; environment  │
│                                   via wasmos:browser-   │
│                                   env; exit; terminal   │
│   @wasmos/wasi-browser-io        — streams + poll +     │
│                                   error, pure wasm      │
│                                   state tables          │
│   @wasmos/wasi-browser-fs       — wasi:filesystem over  │
│                                   wasmos:browser-opfs   │
│   @wasmos/wasi-browser-http     — wasi:http over        │
│                                   wasmos:browser-fetch  │
│   @wasmos/wasi-browser-clocks   — wasi:clocks over      │
│                                   wasmos:browser-clock  │
│   @wasmos/wasi-browser-random   — wasi:random over      │
│                                   wasmos:browser-crypto │
│                                                         │
│   each exports wasi:* at @0.2.{3..latest} — a single    │
│   component covers the version range the wasi WIT is    │
│   stable across                                         │
└────────────────────────▲────────────────────────────────┘
                         │  the ONLY JS seam
                         │  — ~6 tiny WIT interfaces
┌────────────────────────┴────────────────────────────────┐
│ Browser host (JS)                                       │
│                                                         │
│   wasmos:browser-console/{write-stdout, write-stderr}   │
│   wasmos:browser-env/{get-env, get-args}                │
│   wasmos:browser-opfs/{open, read, write, stat, mkdir}  │
│   wasmos:browser-fetch/{send, read-response-chunk}      │
│   wasmos:browser-clock/{monotonic-ns, wall-ns}          │
│   wasmos:browser-crypto/{random-bytes}                  │
│                                                         │
│   each 2-6 funcs; total JS surface < 300 LOC            │
└─────────────────────────────────────────────────────────┘
```

Three properties fall out:

- **One wasm build per capability.**  `detect.composed.wasm` plugs
  against `@wasmos/wasi-browser` just as naturally as against
  wasmtime's native WASI.  No separate `.adopt.wasm`.
- **One JS seam, defined in WIT.**  `wasmos:browser-*` interfaces
  are tiny and purpose-built.  A new browser WASI backend (xterm.js
  stdio provider, IndexedDB fs) is a swap at the `wasmos:browser-*`
  seam, not a rewrite of per-wasi routers.
- **Contract-checkable.**  Every function has a WIT signature;
  wit-tools catches sig drift between implementor and consumer at
  compose time.

## What already exists we can lean on

- **`@wasmos/wasi-plugins`** has JS implementations of wasi:* keyed
  by canonical names.  The algorithms (stream registry, exit
  semantics, env record shapes) are the right ones; they port into
  Rust components without rethink.  Treat this package as a
  reference / test-oracle, not the delivery form.
- **`wasi-rs`** already composes to wasm components that export
  wasi:* while importing a smaller shim surface — exactly the
  pattern we want, except the shim is `wasip2:host/primitives`
  rather than a well-designed `wasmos:browser-*`.  The right path
  is to replace the shim target, not re-invent the component.
- **`@wasmos/codec`** handles byte-frame IO; stays in use at the
  JS-seam layer only.
- **`@tegmentum/wasmos-browser` + `wasmcm_runtime_guest.wasm`** is
  the browser-side instantiator; it can continue to drive
  `wasmcm_register_host_provider` for the tiny `wasmos:browser-*`
  surface.  No change needed there.

Not an invention — a reshuffle.

## Phased plan

### Phase 0 — WIT design (1 session, no code)

Define each `wasmos:browser-*` WIT interface.  Target: ≤30 funcs
total across all six, each with a clear purpose and no overlap.

Open design points worth settling before code:
- `wasmos:browser-opfs/open` — path shape (preopens vs. absolute
  paths), permissions, lifetime.
- `wasmos:browser-fetch/send` — streaming vs. collect-and-return
  responses; cancel semantics.
- `wasmos:browser-console/write-stdout` — byte-level vs. line-level
  callbacks (per-line is friendlier for console.log but less
  faithful to the stream model).
- Version strategy: single evolving `@0.1.0` or per-interface
  versioning?

Deliverable: `wasmos/wit/browser-primitives/*.wit` and a doc that
walks each interface.

### Phase 1 — host-side JS implementation (1 session)

Write the JS implementation of each `wasmos:browser-*` interface.
This is the equivalent of 300 LOC of tightly-scoped code — small
because each is only a handful of functions over a browser
primitive.  Lives in a new package: `@wasmos/browser-primitives`.

Also writes the glue to register each one via
`wasmcm_register_host_provider` from a Rust-shaped WIT definition.
This part looks like the module I built this session, but it only
covers the ~6 small interfaces instead of all of wasi:*.

### Phase 2 — Rust wasi:* implementor components (2 sessions)

Fork or extend `wasi-rs` to import `wasmos:browser-*` instead of
`wasip2:host/primitives`.  Build one component per wasi:* subtree
(cli, io, filesystem, http, clocks, random).  Each exports wasi:*
at the version range it covers and imports only `wasmos:browser-*`.

Test harness: compose each wasi-browser component with
`cognition/dist/detect.composed.wasm` and verify it runs
end-to-end in the browser.

### Phase 3 — retire the adopt stack (1-2 sessions)

- Delete `web/src/runtime/wasi-*-impl.js` (fs, io, http, cli routers)
- Delete `WasmosBrowserInvoker`'s inline WASI registrations in
  `speech.js`
- Delete `.adopt.wasm` compose scripts; promote `.composed.wasm` to
  the sole shape
- Update every panel's runtime wrapper to compose against
  `@wasmos/wasi-browser-*` instead of fetching the shim-wrapped
  variant

Risk: measurable; this is the step where things that were
load-bearing stop being load-bearing.  Each panel is a known
regression surface.

### Phase 4 — follow-ups

- xterm.js-backed stdio via a swap at the
  `wasmos:browser-console` seam
- IndexedDB-backed `wasmos:browser-opfs` for storage-quota headroom
- Potential `@wasmos/wasi-native` sibling: same WIT exports, but
  imports from a `wasmos:native-primitives` set (file, net, env).
  Collapses the native + browser host layers to one interface
  pattern.

## What NOT to do

- No more "add a JS impl in `@wasmos/wasi-plugins`" — the plugin
  package is a reference, not the delivery form.
- No "adapter" between `getImports()` and byte frames — that's two
  JS layers where the right answer is one WIT layer.
- No cognition-side router zoo growth — the current one gets
  retired, not extended.
- No per-WASI-version alias registrations in JS — the Rust wasi-*
  implementor covers the version range at the component level.

## Session scope implications

This session's attempt (both repo reverts: wasmos `6cf0a8972`
reverting `38ee92b23`; cognition `d6db10b2` reverting `8ff67a88`)
tried to patch (2) by adding JS implementations in wasmos.  That
was the wrong direction — the real fix is wasm components over WIT
primitives, not better-organized JS impls.

Reverts land clean.  Next session: Phase 0 WIT design.
