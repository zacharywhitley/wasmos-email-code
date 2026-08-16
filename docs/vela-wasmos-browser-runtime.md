# wasmos browser runtime — elena-wasm consumer plan

**Status:** shipped, 2026-08-13 (W1a–W6 landed; both Node smoke boots pass end-to-end; browser milestone reached 2026-08-14 with dashboard rendering in Chrome post-Wall-A, then the browser probe fully greened after Wall C cleared with `pageErrorCount: 0`; post-Wall-C follow-ups closed the emitter-side type-drift class (`nk1` at `09ae475` on wit-js-bindgen main + consuming regen `ae645c9`) and mirrored driver-serialization onto the portable-wasm loader (`nk2` at `008c774`, install-site refined by `nl2` at `3d80e7c`) — see "Session outcome (August 2026)" below).
**Blocks:** retiring `@bytecodealliance/jco` from every elena-wasm-side consumer (shipped W5); retiring `@tegmentum/wasi-polyfill` from consumer surface (shipped W4); retiring wasi-polyfill from bridge internals via new `@wasmos/wasi-plugins` package (shipped FU-2 2026-08-15 — `pnpm-lock.yaml` wasi-polyfill entries → 0).
**Depends on:** [D-002](./decisions.md#d-002), [D-013](./decisions.md#d-013), [D-015](./decisions.md#d-015), [D-019](./decisions.md#d-019)

## What we're NOT building

**The wasmos browser runtime already exists.** The Tegmentum stack ships:

- **`~/git/wasmos`** — the runtime layer. `wasmos:runtime@0.1.0` WIT contract, `adapter-js.wasm` for the browser/V8/workerd backend, plus `adapter-wasmtime` for native + `adapter-wamr` for WAMR.
- **`~/git/wasmos-host-js`** = `@tegmentum/wasmos-host-js` — the JS-side implementation of `host:js@0.1.0`. Ships `Engine` / `Store` / `Component` / `ComponentLinker` / `ComponentInstance` / `ComponentFunc` resource classes, `configureHostJs`, `makeHostJsImports`, cap gating (`ACCEPTED_CAPS`, `CapGrant`, `buildImportsFromCaps`), component-val arena marshalling (`unwrapArgs`, `wrapResults`), **WASI plumbing** (`DEFAULT_WASI_INTERFACES` — 10-entry baseline, `buildDefaultPolyfill` — 13-plugin default, `buildFreshWasi` — per-consumer version-strip + camelCase pipeline). Subpath exports include `./browser`, `./browser/continuity-only`, `./node`.
- **`@tegmentum/wasmos-browser`** (in `~/git/wit-js-bindgen/examples/wasmos-browser/`) — the boot scaffold. Fetches `wasmcm_runtime_guest.wasm`, wires host-side WIT interfaces (`wasmos:host/transport@0.1.0` + `wasmos:host/embedder-callbacks@0.1.0`) via wit-js-bindgen's runtime-guest pattern, returns a driver that speaks the runtime-guest's raw C-ABI (`wasmcm_parse_v2`, `wasmcm_register_host_provider`, `wasmcm_instantiate_with_imports_v2`, `wasmcm_call_export_v2`).

**Component unbundling, WASI provisioning, capability gating, marshalling — every job the previous version of this plan proposed to build IS already shipped by that stack.** The prior draft's proposed `wasmos-component-unbundler` + `wasmos-runtime-browser` packages were duplicating what already exists.

## What this landing actually is

**Wire elena-wasm's browser-side consumers to consume `@tegmentum/wasmos-browser` + `@tegmentum/wasmos-host-js` instead of `@bytecodealliance/jco` + `@tegmentum/wasi-polyfill`.**

Concretely: replace elena-wasm's ad-hoc jco+polyfill boot paths with the Tegmentum-shipped scaffold + host protocol. When done, `git grep '@bytecodealliance/jco'` and `git grep '@tegmentum/wasi-polyfill'` in elena-wasm both return zero hits.

## The consumers that need rewiring

| Consumer | Current shape | New shape |
|---|---|---|
| `@wasmos/dataset-ducklink` | Loads `ducklink_core.wasm` via `@tegmentum/wasi-polyfill`'s `RuntimeBindgen` (which transitively uses jco's `js-component-bindgen`). | Loads via `@tegmentum/wasmos-browser` boot scaffold + `@tegmentum/wasmos-host-js` host protocol. Bindings via `wit-js-bindgen` (unchanged from prior landing). |
| `@wasmos/host-component` (Phase-3 portable-wasm mode) | Loads componentize-js output via `@bytecodealliance/componentize-js` (build-time) + jco (runtime instantiation). | Runtime instantiation goes through `wasmos-browser` + `wasmos-host-js`. componentize-js stays as the build-time authoring tool (that's not what we're retiring — it's the JS → wasm compiler; jco was doing the browser-side instantiation, which is what shifts). |
| `@wasmos/sdk` | Boots the wasm-cm runtime-guest via internal machinery. | Boots via `@tegmentum/wasmos-browser` (which IS the wasm-cm runtime-guest boot scaffold — same layer, just extracted into a shared package). |
| Vela component demos (`counter*`, `form-workspace`, `terminal`, etc) | Route through `@wasmos/sdk`. | Unchanged surface; benefit inherited from `@wasmos/sdk` rewire. |

## Landing sequence

**Revised 2026-08-09 after the codec-gap investigation** (see [`docs/investigations/runtime-guest-codec-vs-ducklink.md`](./investigations/runtime-guest-codec-vs-ducklink.md)). Key discovery: `wasmos-host-js`'s `Engine`/`Store`/`ComponentLinker` classes are the JS-side implementation of `host:js@0.1.0` (imports adapter-js.wasm needs) — NOT a general-purpose wasip2-component instantiator. The runtime-guest byte-frame driver in `@tegmentum/wasmos-browser` IS the general path, but wit-js-bindgen's current `consumer`/`implementer` roles emit code that expects jco-decomposed core modules, not the byte-frame call-export protocol. **The missing piece is a wit-js-bindgen emitter role that targets the runtime-guest driver.** The codec itself is a strict superset of DuckLink's type surface (25 tags implemented; 22 exercised — no gaps requiring cross-repo work on wasm-cm).

Landing sequence:

| # | Landing | Depends on | Status |
|---|---|---|---|
| W1a | Extend `~/git/wit-js-bindgen` with `--role runtime-guest` — new emitter that walks a WIT world and produces JS bindings speaking the wasm-cm runtime-guest byte-frame codec (via the `wasmcm_call_export_v2` / `wasmcm_register_host_provider` API surface). Cross-repo. | codec-gap investigation | shipped — wit-js-bindgen emitter role landed; local bindings regen at `53fad42` (`feat(dataset-ducklink): regenerate bindings with --role runtime-guest`). |
| W1b | New elena-wasm package `@wasmos/runtime-guest-bridge` — WASI byte-frame provider (adapts wasi-polyfill's plugin implementations onto the byte-frame protocol), resource-handle lifecycle machinery, method-dispatch plumbing the generated bindings need at runtime. | W1a shape known | shipped at `6e62add` (`feat(runtime-guest-bridge): runtime scaffolding for W1a-emitted bindings`); follow-up hardening in `41121eb`/`83b1c84`/`9bf776d`/`7de0b42`/`bde3260`/`86c4af1`. |
| W1c | Port `@wasmos/dataset-ducklink` — regenerate bindings with the new `--role runtime-guest`, wire through the bridge package, boot via `@tegmentum/wasmos-browser`. Dashboard demo verifies end-to-end. | W1a + W1b | shipped at `0cc3d1a` (`feat(dataset-ducklink): rewire onto @tegmentum/wasmos-browser + W1b bridge`); Node smoke boot green (`SELECT 1 -> ok`) after stubs `35238c2` (table-stream-host) + `a183a2c` (storage-host) + logger fix `10b8109`. |
| W2 | `@wasmos/host-component` portable-wasm mode rewire — apply the same pattern to componentize-js output. | W1c pattern | shipped at `f772b28` (`feat(host-component): W2 portable-wasm rewire onto runtime-guest stack`); Node smoke boot green (`write -> ok`) after JSPI flip `5e663eb` and instance-handle await fix `ec5f1e0` (`fix(host-component): await instantiateWithImports Promise under JSPI`). |
| W3 | `@wasmos/sdk` rewire — internal machinery consolidates onto `@tegmentum/wasmos-browser`. Vela component demos inherit. | W1c pattern | shipped at `25671a0` (`refactor(sdk): rewire boot path onto @tegmentum/wasmos-browser (W3)`). |
| W4 | Retire `@tegmentum/wasi-polyfill` from elena-wasm consumers. | W1c + W2 + W3 | shipped at `e531461` (2026-08-10). |
| W5 | Retire `@bytecodealliance/jco` from elena-wasm consumers. | W4 | shipped at `f2174bc` (2026-08-10). |
| W6 | DuckLink `wasmos-wjs-bindgen` branch cross-repo follow-up. | W1c pattern | shipped — DuckLink `wasmos-wjs-bindgen` branch ready for merge to DuckLink main (user's coordination). |

Cadence: W1a solo (Rust cross-repo work; the emit shape informs W1b + W1c). W1b + W1c can proceed once W1a's emit shape is stable. W2 + W3 parallel after W1c's rewire pattern is established. W4 + W5 are cleanup. W6 is cross-repo.

Roughly 6-10 focused agent runs. Larger than the prior 4-7 estimate (which assumed wasmos-host-js was a general instantiator); still less than the initial 12-18 estimate (which assumed we needed to build a component-model runtime from scratch).

**Hot-path encoding decision — deferred to W1c.** The codec-gap investigation flagged that record/variant/enum/flags carry labels on the wire, and DuckLink's columnar `call-scalar-batch-col` path (27-arm `column` variant × millions of rows) would pay a real cost through the byte-frame codec. Options at W1c landing time: (i) keep the hot path on jco, use runtime-guest for the rest; (ii) accept the surcharge and go all-in on runtime-guest; (iii) codec extension in wasm-cm for label-less compact record encoding. Decision + measurement lands with W1c.

## Success criteria

1. `@wasmos/dataset-ducklink` boots ducklink_core.wasm in the browser via `@tegmentum/wasmos-browser` + `@tegmentum/wasmos-host-js`. Dashboard demo runs end-to-end.
2. `@wasmos/host-component` portable-wasm mode instantiates componentize-js output through the same stack.
3. `git grep '@tegmentum/wasi-polyfill'` in elena-wasm returns zero hits **from consumer packages** (met 2026-08-10 — consumers stopped importing wasi-polyfill in W1c/W2/W3). **Bridge-internal retirement met 2026-08-15 via FU-2**: the polyfill plugin implementations were ported into the new `@wasmos/wasi-plugins` package; `packages/runtime-guest-bridge/package.json` no longer depends on wasi-polyfill; `pnpm-lock.yaml` wasi-polyfill entries dropped to zero. Leftover hits today are (a) historical `docs/decisions.md` + `PLAN.md §14.21` shipment notes that capture pre-W1c state as a permanent record, (b) doc mentions in `@wasmos/wasi-plugins/ATTRIBUTION.md` documenting the port, plus (c) the opt-in `PKCS#11-mode` docs on `@vela/identity-passkeys` which describe the sibling `pkcs11-webauthn-adapter` wasm-composition wiring — that's a sibling-package concern, not elena-wasm's dep.
4. `git grep '@bytecodealliance/jco'` in elena-wasm returns zero hits **from consumer packages** (met 2026-08-10 — no consumer package.json ever ended W1c/W2/W3 with a direct `jco` dep, and this W5 landing swept the doc language that still described the pre-rewire consumer state; leftover hits are (a) transitive `pnpm-lock.yaml` entries where wasi-polyfill pulls jco in as its transpile helper — that's the bridge's concern per SC3, not the consumer's — and (b) `packages/runtime-guest-bridge/README.md` framing the retirement as the design intent, plus (c) historical `PLAN.md §14.21` shipment notes for the pre-rewire DuckLink landing).
5. DuckLink's `wasmos-wjs-bindgen` branch gets a follow-up commit (W6) using the same rewire pattern.

## Explicit non-goals

- **Not building a wasmos runtime.** It exists (`~/git/wasmos` + `~/git/wasmos-host-js`). We consume it.
- **Not extracting a `packages/wasmos-runtime-browser/`.** The shipped `@tegmentum/wasmos-browser` + `@tegmentum/wasmos-host-js` are the packages. Consuming them from elena-wasm doesn't require re-wrapping them.
- **Not building a component unbundler.** `wasmos-host-js` handles component-model instantiation via its `Component` / `ComponentInstance` resource classes; unbundling is under-the-hood.
- **Not shipping our own WASI polyfill.** `wasmos-host-js`'s `buildDefaultPolyfill` + `DEFAULT_WASI_INTERFACES` cover it.
- **Not touching wit-js-bindgen for this landing.** wit-js-bindgen continues to emit typed JS bindings; those bindings get instantiated via wasmos-host-js instead of via wasi-polyfill.

## What still lives in elena-wasm

Even after retiring jco + wasi-polyfill, elena-wasm continues to own:

- **Application-shape packages** — `@vela/reactive`, `@vela/router`, `@vela/dashboard`, `@vela/rich-text`, `@wasmos/dataset`, `@wasmos/blob-store`, `@wasmos/notifications`, `@wasmos/rich-text-doc`, `@wasmos/host-component`, `@wasmos/dataset-ducklink`, `@wasmos/dataset-duckdb-wasm` — the Vela framework.
- **WIT interfaces** — `wasmos:dataset`, `wasmos:blob-store`, `wasmos:notifications`, `wasmos:rich-text-doc`, `wasmos:auth/*`, `wasmos:viz`, `wasmos:log`, `browser-ui`. These are elena-wasm's contribution.
- **Vela components** — `wasmos-ui-*`, `counter*` guests, `form-workspace-component`, `terminal-component`, `data-table-component`, `settings-pane-component`, `task-list-component`.
- **Rust runtime crates** — `wasmos-ui-runtime`, `wasmos-ui-runtime-core`, `wasmos-ui-provider`, `wasmos-ui-ssr` (native execution, wasmtime-backed; parallel to `adapter-wasmtime` in `~/git/wasmos`).
- **Decisions D-001..D-019 + plan docs** — architectural work.

**Only the browser-side wasm-execution machinery moves out.** That's the layer that wasmos ships; we were mistakenly reinventing it.

## Cross-links

- [D-019 JavaScript host components](./decisions.md#d-019) — the "WIT is the contract" thesis these rewires strengthen.
- [`~/git/wasmos`](../../wasmos/README.md) — the runtime layer + `adapter-js.wasm`.
- [`~/git/wasmos-host-js`](../../wasmos-host-js/README.md) — `@tegmentum/wasmos-host-js` shared host protocol.
- [`~/git/wit-js-bindgen/examples/wasmos-browser`](../../wit-js-bindgen/examples/wasmos-browser/README.md) — `@tegmentum/wasmos-browser` boot scaffold.
- [`PLAN.md §14.21`](../PLAN.md) — the ducklink landing that surfaced the retirement question.

## Session outcome (August 2026)

**Landing sequence complete.** W1a→W6 all shipped. Both Node smoke boots pass end-to-end:

- `@wasmos/dataset-ducklink` — `SELECT 1 -> ok`
- `@wasmos/host-component` portable-wasm — `write -> ok`

**Browser milestone reached (2026-08-14).** DuckLink-backed data actually renders in Chrome. Playwright probe against `examples/vela-dashboard` post-Wall-A returns `bootStatus: ready`, `readyAttrSet: true`, three dashboard panels rendered (Latency p99, Error rate, Top errors), and six wasm fetches succeeded. The end-to-end path — `@tegmentum/wasmos-browser` boot scaffold → runtime-guest driver → `@wasmos/runtime-guest-bridge` → `@wasmos/dataset-ducklink` → dashboard — is live in a real browser, not just Node.

**Browser probe PASSES (2026-08-14).** After Wall C cleared at `2934fe0`, the Playwright probe now returns `pageErrorCount: 0` alongside `bootStatus: ready`, three panels rendered with data, and the previously red `browser-smoke` CI job flips green. The full elena-wasm test suite (32/32) also passes. This is the first run where the browser boot completes with zero page errors — every visible runtime wall on the DuckLink → dashboard path is down.

**Consumer surface state.** Zero source imports of `@bytecodealliance/jco` or `@tegmentum/wasi-polyfill` in elena-wasm consumer packages. Leftover hits are documented under SC3/SC4 (bridge internals + doc references + `pnpm-lock.yaml` transitive entries). Wasi-polyfill retirement path clarified: `nh4` investigation established that `@tegmentum/wasmos-host-js` is not a drop-in replacement for the bridge's polyfill plugin usage; retiring wasi-polyfill from the bridge itself is a separate re-architecture, not a consumer-surface concern.

**Follow-up storm (not in original plan) shipped.**

- Bridge/emitter dispatch and error plumbing — B2 resource-op dispatch (`41121eb` + `d10e5fe`), B3 duckerror shim (`3d4f15c`), F1 dashboard boot unblock (`a667d25` warmup/knobs cleanup), F2 imported `[resource-drop]` cleanup (`83b1c84`), F3 driver `registerRouter` method (`9bf776d` + `1c8c10e`).
- Boot unblocks — table-stream-host stub (`35238c2`), host-component JSPI flip (`5e663eb`), storage-host stub (`a183a2c`), instance-handle await fix (`ec5f1e0`), Vite static-import wiring (`7de0b42`), polyfill iface-key rekey (`bde3260`), streams result-shape wrapper (`86c4af1`), bindings regen unblock (`a839be7`), smoke-boot await + shim prune (`589007f`).
- Post-smoke browser-wall sweep — `5681a8a fix(dataset-ducklink): await instantiateWithImports Promise under JSPI` (nfr4 — same class of Promise-await bug as `ec5f1e0`, now on the DuckLink side), `603229b fix(dataset-ducklink): swap dynamic imports to literal specifiers for Vite` (Wall B fix — Vite's static analyser rejected the bridge's dynamic-import specifier shape), `88a1d0f docs(example-vela-dashboard): browser-boot probe + Wall B fingerprint` (nfr1 — landed the probe script + captured the failing browser fingerprint), `b316a82 docs(example-vela-dashboard): Wall B cleared, Wall A now the probe fingerprint` (ni3 — rolled the probe forward once Wall B fell so Wall A became the next visible wall).
- Post-Wall-C follow-ups — `nk1` on wit-js-bindgen main (`09ae475 fix(runtime-guest): wrap .d.mts return types in Promise<T> to match emitted async`) closed the emitter-side of the `.d.mts`/`async` drift class permanently; elena-wasm consumed the fix via `ae645c9 fix(dataset-ducklink): regen runtime-guest bindings with Promise<T> return types`. `nk2` mirrored `nj2`'s per-instance promise-chain proxy onto `@wasmos/host-component`'s driver at `008c774 fix(host-component): serialize driver.callExport in portable-wasm loader` so subscribe/poll patterns on the portable-wasm loader can't reintroduce the concurrent-`callExport` half of Wall C. `nl2` then refined the install site at `3d80e7c fix(host-component): install callExport proxy after boot sequence` — the proxy now installs past the boot handshake so the runtime-guest's own boot-time calls run un-proxied, and the commit body captured two lessons for the retrospective (stale `dist` as a failure mode; installing behavioural wrappers on the abstraction rather than on each callChain).

**Wall-by-wall progression.**

| Wall | Fingerprint | Cleared by | Landed |
|---|---|---|---|
| Wall B | Vite `TypeError` on runtime-guest-bridge module specifier (dynamic-import path) | `603229b fix(dataset-ducklink): swap dynamic imports to literal specifiers for Vite` | on elena-wasm main |
| Wall A | `>8MB` main-thread synchronous compile rejected by Chromium | `284852b fix(wasmos-browser): default jspi to auto so browsers clear Wall A` on wit-js-bindgen main — flips `bootRuntimeGuest`'s `jspi` default to `"auto"`, routes through the existing JSPI async-compile branch, adds an actionable diagnostic when a caller pins sync mode on a >8MB module (ni1, merged by nj1) | on wit-js-bindgen main |
| Wall C (cross-instance-nesting) | `CrossInstanceNesting` (`ReentrancyGuard::try_enter` at `wasm-cm/crates/wasmcm-runtime/src/reentrancy.rs:257`) — two coupled bugs in `packages/dataset-ducklink/src/ducklink-store.ts`: (1) dataset-ducklink drove the raw driver's `callExport` directly, and panel `subscribe()` polls in the same microtask flush issued overlapping calls that tripped the guard under JSPI; (2) `wrapEmittedDatabase` did a synchronous return-shape check on an emitted-async return (`r.tag` was undefined → `#prepare: slot 0 out of bounds` cascade) | `2934fe0 fix(dataset-ducklink): serialize driver.callExport + await async bindings` (nj2) — adds a per-instance promise-chain proxy on `driver.callExport` (mirrors the `LiveInstance.callChain` pattern in `packages/sdk/src/instantiate.ts:115`), widens the emitted-database wrapper to `MaybePromise<T>` with `async` methods threading `await` | on elena-wasm main |

**Regression protection.**

- Node smoke boots — `166a9f7 ci(smoke): aggregate the two Node smoke boots behind pnpm smoke + workflow` (nfr2) wires `pnpm smoke` (`scripts/run-smokes.sh`) + `.github/workflows/smoke-boot.yml`, propagating 0 / 77 / other exit-code semantics so a regression in either boot fails CI distinctly from a harness break. `pnpm smoke` remains the single entry point for this class of regression; both boots pass on current main after the nk-series and nl2 post-Wall-C follow-ups. `nl2`'s install-site refinement (`3d80e7c`) itself was flushed out by the smoke — the initial proxy install broke the boot handshake, `pnpm smoke` failed, the fix moved the install past boot. That's the honest signal: even a subtle proxy-interaction regression on top of an already-passing browser probe was caught locally before shipping.
- Stale `dist` as a failure mode — `nl2` also surfaced an unusual class where the source has the fix but the compiled `dist/` doesn't, because a `pnpm -r build` was skipped between edit and probe. Recommend routinely running `pnpm -r build` after any nfr/nl-class regression report to rule out stale artifacts before chasing a phantom bug in code that already got the fix.
- Browser probe — `f93cdae ci(smoke): add browser-smoke wrapper for vela-dashboard boot probe` (nj3) wires `scripts/run-browser-smoke.sh` + a `browser-smoke` job in `.github/workflows/smoke-boot.yml` (opt-in: push-to-main + nightly schedule + `workflow_dispatch`, not per-PR). The job stayed intentionally red on Wall C's `pageErrorCount: 12` and now flips green post-`2934fe0`.

**Cross-repo landings.**

- **wasm-cm** main at `9eab2dc` — marshal-walker scope-threading (`9eab2dc`) atop `Alias::Outer` inliner (`374c4ba`) and safety-net cycle-guard (`f2e931f`).
- **wit-js-bindgen** main at `09ae475` — B2 emitter (`66cb965`), F3 driver method (`2ee625f`), JSPI-gate (`e725590`), nf3 `Error`-shadowing (`36aee6a`), nh2 snapshot bless (`c1b3e90`), ng3 all-writer diagnostic (`b65e9c8`), nfr3 JSPI-affected driver typing widening (`f37bf31`, via ni2), ni1 Wall A default-`jspi: auto` fix (`284852b`, merged by nj1), nk1 emitter-side Promise<T> return-type widening (`09ae475`) closing the `.d.mts`/`async` drift class permanently.

**Known remaining walls.** No runtime walls are currently blocking. Wall C (cross-instance-nesting) cleared at `2934fe0`; post-Wall-C follow-ups (`nk1`/`nk2`/`nl2` — see the follow-up storm bullet above) closed the `.d.mts`/`async` type-drift class at the emitter and mirrored driver-serialization onto the portable-wasm loader; the browser probe passes with `pageErrorCount: 0` and the elena-wasm test suite is 32/32 green. Remaining items are pure coordination, not runtime blockers, and the list has not grown since the nk3 sweep: (1) the wasm-cm 21-commit branch (`feat/runtime-guest-extern-type-imports`) carrying the FuncType-mismatch fix is ready for merge to wasm-cm main (user's judgment); (4') DuckLink's `wasmos-wjs-bindgen` branch is ready for merge to DuckLink main (user's judgment).

**Emitter type-drift retrospective.** The `.d.mts declares T while .mjs returns Promise<T>` type-drift class was hit three times this session — first by agent `e` (`ec5f1e0 fix(host-component): await instantiateWithImports Promise under JSPI`), then by `nfr4` (`5681a8a fix(dataset-ducklink): await instantiateWithImports Promise under JSPI`), then by `nj2` in the sync-vs-async half of Wall C (`wrapEmittedDatabase` did a sync return-shape check on an emitted-async return). Each occurrence surfaced as a different downstream symptom (Node smoke boot hang, browser boot hang, `#prepare: slot 0 out of bounds` cascade), but the root cause was always the same: wit-js-bindgen's emitter widening a signature to `async` on the runtime side without widening the corresponding `.d.mts` declaration. **`nk1` SHIPPED** the emitter-side fix on wit-js-bindgen main at `09ae475 fix(runtime-guest): wrap .d.mts return types in Promise<T> to match emitted async` — the emitter now widens both sides in lock-step. Elena-wasm consumed the fix via `ae645c9 fix(dataset-ducklink): regen runtime-guest bindings with Promise<T> return types`. Observation: the type system now enforces at compile-time what the runtime was already doing at runtime — a caller that omits the `await` on an emitted-async method is surfaced as a `.d.mts` type error before it can hang a boot path, so this class cannot silently recur. **`nk2` SHIPPED** the portable-wasm serialization mirror at `008c774 fix(host-component): serialize driver.callExport in portable-wasm loader` — the same per-instance promise-chain proxy `nj2` installed on the DuckLink side, applied to `@wasmos/host-component`'s driver so subscribe/poll patterns layered on the portable-wasm loader can't reintroduce the concurrent-`callExport` half of Wall C. **`nl2` SHIPPED** the install-site refinement at `3d80e7c fix(host-component): install callExport proxy after boot sequence` — pushes the proxy install past the boot handshake so the runtime-guest's own boot-time calls run un-proxied; the commit body also captured two follow-on lessons (stale `dist` as a failure mode; installing behavioural wrappers on the abstraction rather than on each callChain) that inform the `Regression protection` and coordination notes below.

**Parallel-in-flight work (as of this sweep).** Two follow-on agents were spawned alongside this doc pass and have not yet landed commits: `nm1` is extracting the callChain-serialization helper into `@wasmos/runtime-guest-bridge` so DuckLink's `nj2` proxy, host-component's `nk2` proxy, and any future consumer share one implementation (branch `nm1-bridge-callchain-helper`, no commits ahead of main at write time); `nm3` is landing the F2 resource-drop callback surface across `wasm-cm` + `wasmos-browser` (branch `nm3-driver-drop-hook` on wit-js-bindgen, no commits ahead at write time). Neither is a runtime blocker — both consolidate patterns already shipped on both sides of the boundary.

**Session close.** With `nk1` on wit-js-bindgen main, `nk2`/`nl2` on elena-wasm main, and the browser probe green on `pageErrorCount: 0`, the runtime-side of this landing is complete: every wall on the DuckLink → dashboard path has been named, fingerprinted, cleared, and either regressed against by `pnpm smoke` / `browser-smoke` or eliminated at the emitter so it cannot recur. What remains is user-coordination (wasm-cm 21-commit branch merge; DuckLink `wasmos-wjs-bindgen` merge) plus the two in-flight consolidations above. This doc is now the historical record; further landings should follow as new decision docs or a fresh plan.

## Historical note

An earlier draft of this doc (committed as `5807418` then rewritten to this version) proposed building `packages/wasmos-runtime-browser/` + `crates/wasmos-component-unbundler/` inside elena-wasm. That was wrong on both counts — the runtime and the unbundler both live in the Tegmentum stack already. The rewrite reflects the shipped reality: we consume, we don't reimplement.
