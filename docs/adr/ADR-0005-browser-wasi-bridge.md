# ADR 0005 — browser-wasi bridge component

- **Status:** Accepted
- **Date:** 2026-07-25
- **Accepted:** 2026-08-23 — sibling `tegmentum/browser-wasi` repo populated with active work (filesystem, stdio, poll implementations landed).
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `docs/adr/ADR-0001-capability-resolved-assembly.md` (Layer 4 substrate pattern),
  `docs/adr/ADR-0003-http-as-runtime-capability.md` (capability-layer decision),
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md` (three-layer sandwich; browser-wasi is a Layer-2 sibling to `adapter-wasm-cm`),
  `docs/overview.md` (four-repo topology + browser lane),
  `docs/wasm-cm-integration.md`
- **Related repos:**
  `tegmentum/browser-wit` (the eight-interface host surface this bridge imports),
  `tegmentum/wasi-rs` (`crates/wasi-p2-*` / `crates/wasi-p3-*` — Rust WASI implementations reused inside the bridge),
  `tegmentum/wit-js-bindgen` (emits the JS glue that binds `browser:*` imports to browser globals),
  `tegmentum/wasm-cm` (canonical ABI + runtime-guest the bridge is composed against on browser hosts),
  `tegmentum/wasmbrowsers` (the JS deployment target that boots the bridge),
  `tegmentum/wasi-polyfill` (the JS-first WASI surface this replaces)
- **Related memory:** `wasmos-portability-pillar` (Pillar 2 — implementation lives in wasm), `next-browser-wasi-repo`, `wasmbrowsers-jco-gotchas`, `platform-wit-strategy`, `wasip3-phase3-complete`

## Context

The current browser-side WASI story is `@tegmentum/wasi-polyfill` — a
JS implementation of the `wasi:*@0.2` surface layered on top of
browser globals (`crypto`, `performance`, `fetch`, OPFS). It works,
but it violates Pillar 2 in exactly the shape `wasmos-portability-pillar`
calls out: capability semantics that ought to live in wasm live in
JS instead. Every WASI behavior — path parsing, ambient-authority
checks, resource-lifetime tracking, preview-2 → preview-3 async
translation — is duplicated between the Rust `wasi-rs` crates (for
native hosts) and the JS polyfill (for browsers).

The memory `wasmbrowsers-jco-gotchas` records the cost: four
load-bearing integration shims (pre-transpile, key-strip, jcoCompat,
compile-to-Module) whose reasoning would be lost to git churn, plus
a JS-side WASI implementation that has to be re-verified against
every wasi-rs behavior change.

ADR-0004 established the shape of the fix on the wasmos-runtime
side: Layer 1 uniform host primitives (native, thin, ~20 LOC/host),
Layer 2 portable wasm adapter (`adapter-wasm-cm`, one impl), Layer 3
optional perf-native adapters. That pattern generalises. The browser
lane needs its own Layer 2 — but its Layer 1 primitives are
`browser:*` (from `browser-wit`), not `wasmos:host/*`.

This ADR names that Layer-2 component, sizes its scope, and pins its
composition into the wasmos three-layer sandwich.

## Decision

**Create `tegmentum/browser-wasi` — a Rust-source wasm component
that imports `browser:*` from `browser-wit` and exports `wasi:*`.
WASI semantics live inside the wasm. The JS side collapses to
booting the bridge and satisfying eight small `browser:*` interfaces
via `wit-js-bindgen`-emitted glue.**

Specifics:

- **Repo name — `tegmentum/browser-wasi`.** Chosen over `wasi-on-browser`
  and `browserwasi`. `browser-wasi` reads as "a WASI implementation
  targeting a browser-shaped host" (the same lexical family as
  `wasi-libc`, `wasi-rs`), and it composes cleanly against the sibling
  `browser-wit`: `browser-wit` publishes host contracts, `browser-wasi`
  consumes them and re-exports WASI. Same prefix, tight coupling.
  The verbose alternative `wasi-on-browser` reads as an activity
  description; the terse alternative `browserwasi` fights the naming
  convention of every other tegmentum repo (all hyphenated).
- **WASI version scope — Preview 2 exports, Preview 3 via composition.**
  The bridge exports `wasi:*@0.2` directly. Preview-3 surfaces
  (`wasi:cli/run@0.3`, `wasi:clocks@0.3`, `wasi:filesystem@0.3`,
  `wasi:http@0.3`, `wasi:sockets@0.3`) come by composing the p3
  `-cm` crates from `tegmentum/wasi-rs` on top of the bridge — those
  crates already translate p3 → p2 semantics and their p2 imports are
  satisfied by browser-wasi. This avoids implementing p3 twice
  (once in wasi-rs, once in the bridge) and keeps browser-wasi's
  export surface stable regardless of how the p3 async story evolves.
- **Source language — Rust.** Borrows from `bytecodealliance/wasi-preview-2-rs`
  and tegmentum's fork `tegmentum/wasi-rs`. Compiled to wasm via the
  same recipe `adapter-wasm-cm` uses today (bare `cargo build --target
  wasm32-unknown-unknown` + `wasm-tools component new`), sidestepping
  cargo-component's wit-bindgen pin.
- **Import surface — eight `browser:*` packages.** `browser:crypto`,
  `browser:time`, `browser:console`, `browser:fetch`, `browser:process`,
  `browser:stdio`, `browser:filesystem` (all `@0.1.0`), plus
  `tegmentum:common@0.1.0` for shared error taxonomy. See `browser-wit`
  README for the current surface.

## Architecture

The bridge is Layer 2 in the ADR-0004 three-layer sandwich, in the
browser flavor. `browser-wit` occupies the Layer-1 slot that
`wasmos:host/*` occupies on native hosts. The composition diagram:

```
              guest.component.wasm
              (imports wasi:*)
                       │
                       ▼
              wasi-p3-*-cm  ← optional; composes when guest wants p3
              (translate p3 → p2)
                       │  imports wasi:*@0.2
                       ▼
              browser-wasi.wasm            ← Layer 2 (this ADR)
              (owns WASI semantics)
                       │  imports browser:*
                       ▼
              browser-wit surfaces         ← Layer 1
              (crypto, time, console,
               fetch, process, stdio,
               filesystem)
                       │  wit-js-bindgen emits glue
                       ▼
              JS host (wasmbrowsers /
              wasmworkers loader)          ← Layer 0/1 boundary
                       │
                       ▼
              browser globals
```

Parallel to but independent of `adapter-wasm-cm`, which continues to
provide `wasmos:runtime/{component-model, http, timers, info}` on
the browser path. Both Layer-2 components ship in the same deployment
bundle; the guest picks which surface it targets. A guest that only
imports `wasi:*` composes with browser-wasi alone. A guest that also
imports `wasmos:runtime/http` composes with adapter-wasm-cm as well.
They do not overlap — different export namespaces, different Layer-1
imports.

## Composition

Same `wac plug` pattern as `adapter-wasm-cm`. Build-time only — no
runtime composition. Two flavors:

1. **User guest → browser-wasi (Preview 2 only).**
   ```
   wac plug browser-wasi.wasm --plug user-guest.wasm -o composed.wasm
   ```
   Remaining imports on `composed.wasm`: `browser:*`. The wasmbrowsers
   loader satisfies them with `wit-js-bindgen`-emitted glue against
   browser globals.

2. **User guest (Preview 3) → wasi-p3-*-cm → browser-wasi.**
   ```
   wac plug wasi-p3-cli-cm.wasm --plug user-guest.wasm | \
     wac plug wasi-p3-clocks-cm.wasm | \
     wac plug wasi-p3-http-cm.wasm | \
     wac plug browser-wasi.wasm -o composed.wasm
   ```
   Each `-cm` crate translates its p3 surface to p2 imports;
   browser-wasi satisfies the p2 imports. This is the ecosystem's
   canonical p3 recipe (`wasip3-phase3-complete` memory) applied on
   the browser lane.

**Does `adapter-wasm-cm` become obsolete on the browser path?** No.
adapter-wasm-cm provides `wasmos:runtime/*` (component-model, HTTP,
timers, info). browser-wasi provides `wasi:*`. The two surfaces live
in different namespaces and answer different questions. On a browser
deployment, both compose in:

```
guest ─┬─> browser-wasi ─> browser-wit ─> JS
       └─> adapter-wasm-cm ─> wasmos:host/* ─> wasmos-host-js
```

adapter-wasm-cm's Layer-1 (`wasmos:host/*`) is satisfied by
`wasmos-host-js` per ADR-0004 §Rollout step 5. browser-wasi's Layer-1
(`browser:*`) is satisfied by wit-js-bindgen glue. Two independent
Layer-1 surfaces on the JS host, no overlap.

**Manifests + resolver (ADR-0001 §Layer 3).** `browser-wasi` publishes
a `wasmos-provider-manifest` custom section with `provides:
["wasi:*@0.2"]`, `requires: ["browser:crypto@0.1", "browser:time@0.1",
… ]`, `priority: 50`. It becomes the wasmbrowsers-context selection
for `wasi:*` interfaces the moment ADR-0001's resolver lands.

## Repo bootstrap plan

Initial layout:

```
browser-wasi/
├── Cargo.toml                 # workspace with two members
├── LICENSE                    # Apache-2.0
├── README.md
├── justfile                   # build + wac plug recipes
├── rust-toolchain.toml
├── crates/
│   ├── browser-wasi/          # the bridge crate (cdylib)
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── lib.rs         # world implementation glue
│   │   │   ├── clocks.rs      # wasi:clocks impl → browser:time
│   │   │   ├── random.rs      # wasi:random  impl → browser:crypto
│   │   │   ├── cli.rs         # wasi:cli     impl → browser:{process,stdio,console}
│   │   │   ├── http.rs        # wasi:http    impl → browser:fetch    (phase 2)
│   │   │   └── filesystem.rs  # wasi:filesystem  impl → browser:filesystem (phase 3)
│   │   ├── provider-manifest.json
│   │   └── wit/
│   │       ├── world.wit      # imports browser:*, exports wasi:*
│   │       └── deps/
│   │           ├── browser-*/ # vendored from browser-wit (git subtree or submodule)
│   │           └── wasi-*/    # vendored from wasi/wit
│   └── browser-wasi-shared/   # helpers reused by the module crates
├── dist/                      # committed built artefacts (mirrors wasmos/dist)
└── examples/
    └── smoke/                 # minimal guest importing wasi:cli/environment, printing via wasi:cli/stdout
```

**WIT vendoring.** `browser-wit` and the WASI WITs are vendored via
`git subtree` (not submodules — the wasmos experience shows submodules
break `cargo build` reproducibility). A `just sync-wit` recipe pulls
the latest `browser-wit` at a pinned SHA and commits the update.

**Build recipe.** Mirrors `wasmos/justfile:build-adapter-wasm-cm`:
`cargo build -p browser-wasi --release --target wasm32-unknown-unknown`
followed by `wasm-tools component new` with the wasi-rs preview-2
adapter (`wasi_snapshot_preview1.reactor.wasm`). Output: `dist/browser-wasi.component.wasm`
plus a slot-order manifest emitted by a small Python tool matching
`wasmos/scripts/adapter-wasm-cm-slots.py`.

**First commits.**
1. `chore: initialize repo, LICENSE, README, justfile skeleton`
2. `chore(wit): vendor browser-wit + wasi WITs`
3. `feat(browser-wasi): world.wit skeleton`
4. `feat(clocks): wasi:clocks/monotonic-clock -> browser:time/monotonic`
5. `feat(random): wasi:random -> browser:crypto`
6. `feat(cli): wasi:cli -> browser:{process,stdio,console}`
7. `test(smoke): guest importing wasi:cli, run under wasmbrowsers`

## Rollout

Sequenced by capability difficulty. Each phase is one independently
useful landing; the bridge starts producing value at the end of
Phase 1.

1. **Phase 1 (MVP) — `cli` + `clocks` + `random`.** Zero blocking
   dependencies. `browser:time` → `wasi:clocks/monotonic-clock` +
   `wall-clock`. `browser:crypto` → `wasi:random`. `browser:process`
   + `browser:stdio` + `browser:console` → `wasi:cli/environment` +
   `stdin`/`stdout`/`stderr` + `exit` + `terminal-*`. Runs the smoke
   test in the `wasmbrowsers` Playwright rig; unblocks any WASI
   component whose imports fit these three interfaces (a large fraction
   of the Rust wasi-p2 ecosystem).
2. **Phase 2 — `http`.** Composes with `wasi-p3-http-cm` (from
   `wasi-rs`) or provides `wasi:http@0.2/outgoing-handler` directly on
   top of `browser:fetch`. Two open sub-decisions land during this
   phase: (a) whether to expose `wasi:http` via wasi-p3-http-cm's p3
   surface or a p2-native impl inside browser-wasi; (b) the async
   story — JSPI in the runtime path vs a Promise-drain shim. See
   §Consequences.
3. **Phase 3 — `filesystem`.** OPFS-backed. `browser:filesystem` →
   `wasi:filesystem/preopens` + `types`. Preopen roots are mapped to
   OPFS directory handles the JS host grants at bootstrap.
4. **Phase 4 — the rest of `browser-wit`.** DOM, canvas, storage,
   events, media, notifications, etc. — the migration surface listed
   in `browser-wit/README.md`. Each grows the Layer-1 surface and
   opens new WASI export families (or new `wasmos:runtime/*`
   capabilities the sibling `adapter-wasm-cm` picks up).
5. **`sockets` — deliberately unsupported.** Same reasoning as
   ADR-0003 §Route A rejection: browsers cannot open raw TCP sockets.
   `wasi:sockets` returns `error-category::unsupported` from the
   bridge; guests requiring sockets fail composition at build/boot
   per ADR-0001 hard rule 8.

Phase 1 is the minimum viable landing that unlocks Pillar 2 alignment
on the browser lane. Phases 2-4 are per-capability pushes.

## Consequences

Positive:

- **Pillar 2 alignment on the browser lane.** WASI semantics live in
  wasm. The JS side collapses to eight `browser:*` shims (each ~20
  LOC of `wit-js-bindgen`-emitted glue) plus a small loader that
  boots the bridge. `@tegmentum/wasi-polyfill` shrinks from a full
  WASI-in-JS implementation to a thin distribution package.
- **One WASI implementation across all lanes.** wasi-rs's Rust WASI
  logic runs on native hosts (via wasi-rs directly) and on browsers
  (via the bridge). Bug fixes and behavior changes land once.
- **JVM lane (Endive) inherits the pattern.** A future
  `jvm-wasi` bridge — Rust source, imports `jvm-wit`, exports `wasi:*`
   — reuses the same architecture. Endive gets real WASI on the JVM
  once `jvm-wit` and the bridge exist, with zero Java WASI code.
- **wasmbrowsers gotchas obsoleted.** Three of the four
  `wasmbrowsers-jco-gotchas` (jcoCompat reshaping, key namespacing,
  `getCoreModule` returning Module) become build-time concerns of
  the bridge's composition pipeline rather than runtime shims each
  wasmbrowsers integrator has to relearn.
- **Platform-WIT strategy proven.** The `platform-wit-strategy`
  memory (per-platform WIT + wasmos distros) uses browser-wit +
  browser-wasi as its pilot pair. If the pattern lands here it
  ratifies the whole workers-wit / node-wit / deno-wit fanout.

Negative / open:

- **Upstream gaps.** Four items surfaced in the parallel JSPI e2e
  audit gate end-to-end delivery. Classified below.
- **Async story for `browser:fetch`.** Same problem ADR-0003 §CF
  Workers hits: the wasm side is sync-shaped, browser fetch is
  async-shaped. JSPI is the clean answer where available; SAB +
  Atomics.wait is the fallback where JSPI isn't (and requires
  cross-origin isolation, which most browser deployments don't have).
  Not blocking Phase 1; blocking Phase 2.
- **Component-model composition on browsers.** The full pipeline —
  browser-wasi + wasi-p3-*-cm + adapter-wasm-cm + user guest, all
  composed with `wac plug`, then transpiled with jco — is deeper
  than jco's tested happy path. Nested composition needs the
  component→core extractor gap closed before it works end-to-end.

### Upstream gaps — blockers vs. workaround-able

| Gap | Classification | Rationale |
|---|---|---|
| Duplicate `_ht_*` handle-table declarations | **Workaround-able.** | The duplication fires when the same resource appears in multiple bindgen-emitted files that get stitched together. browser-wasi's import shape has exactly one resource (`browser:fetch/body-stream`) and exports no resources on the host side. If duplicates surface, a `sed`-level rename in the emit pipeline resolves it while wit-js-bindgen matures. Not on the critical path for Phase 1. |
| `--async-imports` still marked EXPERIMENTAL in jco | **Blocker for Phase 2.** | Phase 1 imports (`browser:{time,crypto,process,stdio,console}`) are all sync — no `--async-imports` needed. Phase 2 (`browser:fetch`) requires it. Ship-blocked on jco marking the flag stable, or on us pinning jco ≥ 1.10 and accepting the "experimental" label. Fallback exists (SAB+Atomics.wait) but adds cross-origin-isolation constraints. |
| Component→core extractor for nested compositions | **Blocker for the full pipeline.** | jco's `transpile` handles one level of composition cleanly; the browser-wasi + wasi-p3-*-cm + adapter-wasm-cm stack is three-deep. Phase 1 works around by shipping browser-wasi alone (one-level composition) and skipping wasi-p3-*-cm until the extractor lands. Not blocking Phase 1 in the p2-only shape. |
| Key namespacing (versioned vs bare) | **Workaround-able.** | `wasmbrowsers-jco-gotchas` already documents the `strip @<version>` shim at the polyfill boundary; that shim keeps working under the bridge pipeline. Long-term the shim moves upstream into `wit-js-bindgen`'s emit; short-term the existing wasmbrowsers path handles it. |

Net: **two blockers** (`--async-imports` non-experimental for Phase 2;
component→core extractor for the full three-level composition),
**two workaround-able** (`_ht_*` duplication under browser-wasi's
narrow surface; key namespacing via the existing strip-shim). Phase 1
ships against neither blocker.

## Rejected alternatives

- **Keep ad-hoc JS in `@tegmentum/wasi-polyfill`.** Rejected: fails
  Pillar 2. Duplicates WASI semantics between wasi-rs (Rust) and
  wasi-polyfill (JS). Every WASI bug has to be fixed twice.
- **Push `browser:*` into the `wasmos:host/*` namespace.** Rejected:
  fails separation of concerns. The browser platform has capabilities
  that WASI doesn't cover (`DOM`, `canvas`, `WebGPU`, `notifications`)
  and are addressed by `browser-wit`'s growing surface. Folding them
  into `wasmos:host/*` conflates "uniform primitives adapter-wasm-cm
  imports" (per ADR-0004) with "the whole browser API surface." Two
  different scopes, two different namespaces.
- **Write the bridge in JS.** Rejected: fails Pillar 2 harder than
  option (a). At least `wasi-polyfill` today is an intentional
  Layer-4 provider under ADR-0001; a JS bridge would explicitly
  choose JS over wasm at the moment we're establishing wasm-first
  as the ecosystem-wide default.
- **Reimplement WASI inside browser-wasi rather than reusing
  wasi-rs.** Rejected: duplicates the exact code we're moving to
  wasm to stop duplicating. wasi-rs is the WASI-in-wasm implementation;
  the bridge composes it, doesn't re-author it.

## Non-goals

- **Sockets.** Browsers cannot open raw TCP; the bridge returns
  `unsupported`. Sockets on browser-shaped hosts live in a separate
  future ADR (WebSocket / WebTransport → `wasi:sockets` mapping) if
  one is ever worth writing.
- **Preview-1 (`wasi_snapshot_preview1`) exports.** The bridge is
  preview-2 native. Guests needing preview-1 use the
  `wasi_snapshot_preview1.reactor.wasm` adapter upstream of the
  bridge, same as everywhere else.
- **A "browser distribution" npm package.** The distribution is
  wasmbrowsers's job. This ADR ships the bridge component; wiring
  it into wasmbrowsers's default `wasi:*` provider is a follow-up
  PR in that repo once the bridge's `provider-manifest.json` lands.
