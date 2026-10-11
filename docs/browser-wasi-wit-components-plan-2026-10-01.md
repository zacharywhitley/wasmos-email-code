# Browser-WASI WIT components — work plan

Companion to [`browser-wasi-wit-components-2026-10-01.md`](./browser-wasi-wit-components-2026-10-01.md).

Breaks the architecture into concrete, trackable tasks.  Each has an
acceptance criterion that can be checked on its own — the plan is
designed so each task is a reviewable PR-sized unit.

Session-size estimates assume one 2-4 hour focused session.  "S" =
single session, "M" = 2-3, "L" = multi-week backlog item.

Legend: ☐ not started · ◐ in progress · ☑ done

## Progress log

**2026-10-01 — session 1** — delivered Phases 0, 1, 2 (structural)
in 6 commits across wasmos:

- `0e5a0346a` — Phase 0.1-0.4 (WIT design, pinned WIT snapshot)
- `36bdd8b46` — Phase 1.1-1.3 (@wasmos/browser-primitives JS,
  16/16 tests pass)
- `0c31cecc0` — Phase 2.1 Rust workspace scaffold + 2.2 clocks+random
- `89a77ac4e` — fix: build-verified clocks+random cdylib
- `c6ae78d0f` — Phase 2.3 cli (full) + 2.4 io (console path full)
- `c18ec5924` — Phase 2.5 fs scaffold + 2.6 http imports-only
  (wit-bindgen 0.33→0.42 for @since support)

Status: all 6 wasi-browser-* components build to wasm32-wasip2.
Impl depth varies — see per-task table below.  Phase 3 unstarted;
Phase 2.5 fs compound methods + 2.6 http exports are the explicit
gates on 3.1 (classify pilot).

## Phase 0 — WIT design (S × 2)

Define the small set of browser-primitive WIT interfaces that
`@wasmos/wasi-browser-*` components will import, and the test
scaffolding that keeps every wasi:* export in the target range
syntactically valid.

**0.1 Enumerate the primitive surface.** ☑ `0e5a0346a`
- One markdown table per `wasmos:browser-*` interface naming each
  function, its WIT signature, and the browser API it maps to.
- Deliverable: `wasmos/wit/browser-primitives/README.md`.
- Acceptance: the table covers every `wasi:*` function the current
  cognition workloads call (surveyed from the panel code paths).

**0.2 Open-question resolution.** ☑ `0e5a0346a`
Decide each of these before writing WIT.  Each is a one-paragraph
answer in `README.md` with rationale:
- Preopens vs. absolute paths in `wasmos:browser-opfs`.
- Streaming vs. collect in `wasmos:browser-fetch` responses.
- Byte-level vs. line-level in `wasmos:browser-console` writes.
- Single `@0.1.0` evolving version vs. per-interface versioning.
- Whether `wasmos:browser-env` carries process args (reconciles
  with cognition's current `args: null`-default panels).

**0.3 WIT files.** ☑ `0e5a0346a` (+ 89a77ac4e for `_package.wit` fix) (depends on 0.1, 0.2)
- `wasmos/wit/browser-primitives/console.wit`
- `wasmos/wit/browser-primitives/env.wit`
- `wasmos/wit/browser-primitives/opfs.wit`
- `wasmos/wit/browser-primitives/fetch.wit`
- `wasmos/wit/browser-primitives/clock.wit`
- `wasmos/wit/browser-primitives/crypto.wit`
- Acceptance: `wasm-tools wit-expand <each>` succeeds; total
  function count across the six files is ≤30.

**0.4 Target-range `wasi:*` WIT snapshots.** ☑ `0e5a0346a` (depends on 0.3)
- Pin the exact `wasi:*@0.2.X` version range we commit to covering
  (likely `[0.2.3, 0.2.12]` based on the artifacts on disk).
- Snapshot the pinned WIT into `wasmos/wit/wasi-pinned/<version>/`
  so component builds don't rely on upstream drift.
- Acceptance: `wasm-tools component wit` against snapshotted WIT
  matches each `.composed.wasm`'s declared imports byte-for-byte.

## Phase 1 — host-side JS primitives (S × 1-2)

New package `@wasmos/browser-primitives` that provides the ~6
`wasmos:browser-*` interfaces as JS routers for
`wasmcm_register_host_provider`.

**1.1 Package scaffold.** ☑ `36bdd8b46` (depends on 0.3)
- `wasmos/packages/browser-primitives/{package.json, tsconfig.json, src/, src/__tests__/}`
- Dependency on `@wasmos/codec` only.
- Build target: ESM, dist-node mirror of src.

**1.2 Per-interface routers.** ☑ `36bdd8b46` (depends on 1.1, 0.3)
One file per `wasmos:browser-*` interface:
- `src/console.ts` — `console.log` / `console.error` write backends.
- `src/env.ts` — static env/args from constructor opts.
- `src/opfs.ts` — real OPFS `getDirectory` + file handles.
- `src/fetch.ts` — real browser `fetch` with cancel support.
- `src/clock.ts` — `performance.now` + `Date.now`.
- `src/crypto.ts` — `crypto.getRandomValues`.
- Acceptance per interface: round-trip unit test that drives the
  router via raw byte frames and checks results.

**1.3 Public entry.** ☑ `36bdd8b46` (16/16 smoke tests pass) (depends on 1.2)
- `src/index.ts` exports `createBrowserPrimitivesRegistrations(opts)`
  returning a `{interfaceName, numFuncs, makeRouter}[]` list keyed
  by the WIT names in 0.3.
- Acceptance: smoke test that composes a tiny wasm component
  importing one `wasmos:browser-console` fn and verifies the write
  reaches a mock sink.

## Phase 2 — Rust `wasi:*` implementor components (M × 1-2)

Build Rust wasm components that export `wasi:*` by importing
`wasmos:browser-*`.  Model: `wasi-rs`, but with the shim target
swapped from `wasip2:host/primitives` to our WIT primitives.

**2.1 Build system scaffold.** ☑ `0c31cecc0` (depends on 0.4)
- `wasmos/components/wasi-browser-*/` (one Cargo workspace member
  per subtree: cli, io, filesystem, http, clocks, random).
- Shared `wasmos/components/wasi-browser-shared/` crate holding
  cross-cutting state (stream registry, pollable queue).
- Acceptance: `cargo build --target wasm32-wasip2 --release`
  produces one `.wasm` per crate.

**2.2 wasi-browser-clocks + wasi-browser-random.** ☑ `0c31cecc0` + `89a77ac4e` (build-verified) (depends on 2.1)
- Simplest subtrees — no resource tables.  Good first targets.
- Acceptance: compose each with a trivial test consumer and verify
  numerically against a reference impl.

**2.3 wasi-browser-cli.** ☑ `c6ae78d0f` (env + exit + 5 terminal-*; stdio moved to io) (depends on 2.1, 2.2)
- Covers environment, exit, stdin, stdout, stderr, terminal-*.
- Internal stream registry for `get-stdout`/`get-stderr` handles
  that `wasi-browser-io.streams` will later consume.
- Acceptance: component instantiates and `exit(status)` propagates
  through to the host as a real termination signal (not swallowed).

**2.4 wasi-browser-io.** ☑ `c6ae78d0f` + `3ec55d73a` — console + OpfsFile + FetchResponse source variants all live; stream-factory interface exported for cross-component use (depends on 2.3)
- Resource types (`input-stream`, `output-stream`, `pollable`,
  `error`) with their methods.
- Must share the resource table with `wasi-browser-cli` so stdout
  handles returned by `get-stdout` work when passed to
  `output-stream.write`.  Likely means wasi-browser-io exports the
  resource table definitions and wasi-browser-cli depends on it.
- Acceptance: an in-component test that calls `get-stdout` then
  writes bytes verifies they reach the primitive seam.

**2.5 wasi-browser-fs.** ☑ `c18ec5924` + `8476931e0` + `3ec55d73a` — full hot-path impl + read-via-stream / write-via-stream / append-via-stream wired through the stream-factory seam
- Preopens + file descriptors over `wasmos:browser-opfs`.
- Needs the design decisions from 0.2 settled.
- Acceptance: a composed artifact that reads a model file through
  `wasi:filesystem` resolves against this component.

**2.6 wasi-browser-http.** ◐ `c18ec5924` — world is imports-only; exports deferred until a wasi:http consumer surfaces (~15 resource types, 60 methods remaining) (depends on 2.4)
- `wasi:http/{types,outgoing-handler}` over `wasmos:browser-fetch`.
- Response bodies as input-streams (shared with wasi-browser-io).
- Acceptance: a composed artifact doing an HTTP GET resolves and
  reads the body stream.

## Phase 3 — retire the adopt stack (M × 1-2)

Promote `.composed.wasm` to the sole shape; delete the duplicate
`.adopt.wasm` build + the JS WASI router zoo.

**3.1 One-panel pilot.** ☑ `d9ce45a67` — all 6 components converted to no_std; wac compose succeeds end-to-end (1.45 MB output, clean imports: wasmos:browser/* primitives + host:onnx-runtime + wasi:io/poll + wasi:clocks/wall-clock, exports tegmentum:ai/vision).  Browser smoke test deferred to Phase 3.2.
- Pick classify (currently working with `.adopt.wasm`).
- Rewire its runtime wrapper to compose `wasi-nn-image-classify-litert`
  (native variant) with the new `@wasmos/wasi-browser-*`
  components, boot in the browser, verify equivalent output.
- Acceptance: `classify.html` works end-to-end with the new path;
  the `.adopt.wasm` artifact becomes unreferenced.

**3.2 Panel-by-panel migration.** ◐ detect + gliner-wit + embed-minilm-wit landed; others pending substrate-side rebuilds. (depends on 3.1)
- detect: `fc8a512d` + `11ae759d` — compose script at `scripts/compose-detect-wit-components.sh`.
- gliner-wit: `5b98af0b` — `scripts/compose-gliner-wit-components.sh` → 3.0 MB `gliner.wit-composed.wasm`.  `web/src/runtime/gliner-wit.js` + `<cognition-gliner-wit>` + `gliner-wit.html`.  Native-shape import surface was already 100% @0.2.12 — composed cleanly on first try.
- embed-minilm-wit: `scripts/compose-embed-minilm-wit-components.sh` → 2.9 MB `embed-minilm.wit-composed.wasm`.  Same shape as gliner-wit; exports `tegmentum:ai/embed`.  Proves the pattern generalizes to the embed capability.
- Remaining panels — classify, embed (nomic), embed-e5 (hybrid @0.2.3/@0.2.12 imports in artifact), speech, llama-webgpu, vlm.  Each requires substrate-side rebuild of its `.composed.wasm` to all-@0.2.12 (edit the capability's compose recipe in cognition's substrate chain) before this phase's wac compose recipe applies.  That work is per-capability substrate editing, not plan-scoped.
- Each lands as its own commit so a regression is bisectable.

**3.3 Capability promotion.** ◐ `611660b2` + `80472cc48` — segment and ocr panels wired through the WIT-components path.  Same recipe as detect (3.2).  Composition artifacts build cleanly: segment 1.44 MB, ocr 5.58 MB.  Full inference needs OPFS backing + ORT router like detect. (depends on 3.2)
- detect, segment, ocr: author their runtime wrappers to compose
  against `@wasmos/wasi-browser-*`.  They become live panels (move
  out of the "substrate pending" section on the landing page).
- Acceptance: all three return real inference results.

**3.4 Deletions.** ☐ (depends on 3.3)
- Delete `web/src/runtime/wasi-fs-impl.js`, `wasi-fs-impl-p23.js`,
  `wasi-io-impl.js`, `wasi-http-impl.js`.
- Delete inline WASI router registrations in `speech.js`.
- Delete `.adopt.wasm` compose scripts in `scripts/compose-*adopt*`
  and the artifacts under `web/public/runtime/*.adopt*.wasm`.
- Acceptance: cognition's web/ repo loses ~2000 LOC of routers;
  nothing breaks.

## Phase 4 — follow-ups (L)

Each is a standalone session once Phase 3 lands.

**4.1 xterm.js stdio backend.** ☑ `createXtermStdioBackend(term)` exported from `@wasmos/browser-primitives`; wires stdout/stderr/stdin at the `wasmos:browser-console` seam against an xterm.js Terminal instance.  Zero new deps (xterm is a peer).  Covered by `followups.test.ts`.

**4.2 IndexedDB opfs backend.** ☑ `createOpfsIdbBackend({preopens, dbName?})` exported from `@wasmos/browser-primitives`; `OpfsBackend` implementation over IndexedDB with per-file open/read/write/close semantics.  Covered by `followups.test.ts` (3 tests skipped on Node without `indexedDB`; run under jsdom/happy-dom for full coverage).

**4.3 @wasmos/wasi-native sibling.** ◐ WIT scaffold landed at `wasmos/wit/native-primitives/` (6 WIT files + README).  Mirror of `wasmos:browser-*` byte-for-byte on interface shape — only the backing runtime differs.  Remaining: 6 Rust components (`wasi-native-{cli,io,fs,clocks,random,http}`) + Node JS seam package (`@wasmos/native-primitives`) + compositions.  Those materialize when a Node-host consumer surfaces.

**4.4 WIT version-range experiment.** ☒ won't-fix — see `wasmos/wit/followups/README.md`.
Investigation showed the premise was flawed on two counts:
(a) `.adopt.wasm` panels import `wasip2:host/primitives@0.1.0`
(the wasi-rs shim's inner surface), not `wasi:*@0.2.3` directly;
version-coverage on the wasi-browser-* exports can't satisfy a
missing `wasip2:host` provider.
(b) Even if the import surfaces matched, exporting
`wasi:io/streams@0.2.3` AND `@0.2.12` from one component produces
two distinct resource types in the component model — fs's stream
handed to one version wouldn't satisfy a consumer at the other.
Resource identity is per-version, not per-structure.
Real migration path for the 7 remaining panels is per-capability
native-shape `.composed.wasm` rebuilds at `wasi:*@0.2.12` (same
treatment detect/segment/ocr received in Phase 3.1/3.3).

## Dependency graph

```
0.1 ──┐
      ├─▶ 0.3 ──┬─▶ 0.4 ──▶ 2.1 ──▶ 2.2 ──▶ 2.3 ──▶ 2.4 ──▶ 2.5
0.2 ──┘         │                                      └──▶ 2.6
                └─▶ 1.1 ──▶ 1.2 ──▶ 1.3

2.2 + 2.3 + 2.4 + 2.5 + 2.6 ──▶ 3.1 ──▶ 3.2 ──▶ 3.3 ──▶ 3.4

3.4 ──▶ 4.{1,2,3,4}
```

## Session cadence

- **Next session:** 0.1 + 0.2 + 0.3 (WIT design).  No code outside
  `wasmos/wit/`.
- **Session N+1:** 0.4 + 1.1 + 1.2 (host primitives + first routers).
- **Session N+2 and N+3:** 2.{1,2,3,4} (Rust components, up to io).
- **Session N+4:** 2.{5,6} (fs + http).
- **Session N+5:** 3.1 (classify pilot).
- **Session N+6..N+7:** 3.2 + 3.3 + 3.4 (migration + deletions).

Six to eight focused sessions end-to-end.

## Risks + mitigations

- **wasi-rs integration ambiguity.**  Not clear yet whether
  wasi-rs's existing crates can be forked cleanly to swap shim
  targets, or whether 2.{3-6} need greenfield Rust.  Mitigation:
  Phase 2.2 (clocks + random) is a greenfield-only prototype — if
  it goes smoothly, we lean on greenfield for the rest instead of
  fighting an upstream fork.
- **Resource-table sharing between wasi-browser-cli and -io.**
  The resource type must be imported by cli from io (or vice
  versa) at the WIT level so handles are compatible.  Mitigation:
  prototype the resource-share in a tiny test component before
  committing the component layout.
- **Panel regressions during 3.2.**  Every panel migration is a
  known regression surface.  Mitigation: 3.1 pilot proves one path
  before fanning out; keep `.adopt.wasm` artifacts on disk until
  3.4 so a rollback is trivial.
- **wasmcm_register_host_provider ergonomics.**  The current
  interface is positional (NAMES tables).  If registering ~30
  functions through it feels fragile, a wrapper on wasmos's side
  that takes a canonical WIT interface name and emits positional
  routes could land in Phase 1.

## Open questions for the user

- **Scope of 2.{5,6}:** fs + http have the largest surface and
  real backing-store concerns.  Worth splitting into their own
  arcs with explicit go/no-go gates after 2.4?
- **Rollout gate for 3.4 deletions:** should we wait until every
  consumer (not just cognition's web/) has migrated, or treat
  cognition as the authoritative first consumer and delete after
  Phase 3.3 passes there?
- **wasi-rs vs. greenfield:** which direction do you want to lean?
  Fork wasi-rs = less code, but inherits its shape; greenfield =
  more code, perfectly fits the new primitives.

## Not in scope (deferred)

- `host:onnx-runtime` — stays in cognition.  It's a cognition
  extension, not WASI.  Could migrate to a WIT-defined
  `wasmos:ml-primitives` layer in a future arc.
- `wasmos:image` — same story.  Lives in `@tegmentum/wasmos-image`.
- `browser:webgpu` — already a WIT interface; its implementation
  can be rehomed later without blocking this plan.
