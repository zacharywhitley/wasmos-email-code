# wasmos browser runtime — follow-up designs

**Status:** design, 2026-08-15
**Depends on:** [`docs/vela-wasmos-browser-runtime.md`](./vela-wasmos-browser-runtime.md), [D-020](./decisions.md#d-020)

The runtime-guest lane is validated end-to-end (both Node smoke boots + browser probe green as of `2127165`). D-020 §Follows-from lists four categorical follow-ups. This doc sharpens three of them into concrete designs a fresh subagent can execute:

- [FU-1](#fu-1--iface-resource--typeidx-resolver): `(iface, resource) → typeIdx` resolver — activates the `wireDropDispatchers` stub landed in no1 (`2127165`). **Elena-wasm side shipped 2026-08-15** at `e9af0bd`; cross-repo branches `fu1-emit-typeidx` (`38737d6` in wasm-cm) + `fu1-driver-introspect` (`2801bf2` in wit-js-bindgen) ready for user coordination.
- [FU-2](#fu-2--wasi-polyfill-full-retirement-from-the-bridge): full `@tegmentum/wasi-polyfill` retirement from the bridge — removes the last runtime dep at bridge internals. **Shipped 2026-08-15** (`189e9fa`..`2ce3af4`): new `@wasmos/wasi-plugins` package; `pnpm-lock.yaml` wasi-polyfill entries → 0.
- [FU-4](#fu-4--general-result-shape-adapter): general result-shape adapter — eliminates the per-function-name-curated table in `result-shape-adapter.ts` — **interim Path C shipped 2026-08-15** (see [D-020 §Follows-from](./decisions.md#d-020))

FU-3 (wasm-cm walker family completeness — extend scope-threading to 6 remaining `marshal.rs` sites) is the most mechanical of the group; it is documented in [D-020 §Follows-from](./decisions.md#d-020) and doesn't need a design sketch here. If a repro surfaces post-instantiate, adopt agent 1's pattern from wasm-cm commit `9eab2dc` verbatim.

## FU-1 — `(iface, resource) → typeIdx` resolver

**Status:** vela-wasm-side shipped 2026-08-15 at `e9af0bd` (feature-probed via `typeof driver.introspect === "function"` — absent-method falls through to the no1 stub with no regression). Cross-repo branches `fu1-emit-typeidx` (wasm-cm, `38737d6`) + `fu1-driver-introspect` (wit-js-bindgen, `2801bf2`) ready for user coordination — merge those two and the introspect-driven resolver activates automatically for every consumer.

### Problem

no1 (vela-wasm commit `2127165`) adopted `wireDropDispatchers` in `@wasmos/dataset-ducklink` and `@wasmos/host-component`, but both consumers ship a stub `resolveTypeIdx: () => undefined`. Every `(iface, resource)` pair lands in `wireResult.unresolved`; no observers register; imported-resource polyfill state (`wasi:io/streams`, `wasi:filesystem/types`, etc.) leaks at drop time.

`wasmcm_instance_introspect` (`wasm-cm/crates/wasmcm-runtime-guest/src/exports.rs:1442`) returns WIT-source-text JSON via `wasmcm_tools_core::component_json::emit_json`. Each imported instance's `signature` field is a rendered `interface { resource <name>; ... }` string — the resource *names* are recoverable via string parsing, but the component-level `TypeIdx` the observer registration requires is NOT in the JSON.

### Approach options

- **(A) Enrich `component_json::emit_json` to emit typeIdx per resource.** Add a `resources: [{name, typeIdx}]` array alongside `signature` on each `kind: "instance"` import entry. Consumers parse the JSON on the JS side and build the map. Wasm-cm-side change; small.
- **(B) New wasm-cm FFI export `wasmcm_instance_imported_resource_typeidx(iface, res)`.** One export per-lookup. Chatty at boot but no JSON parsing. Larger export surface.
- **(C) Emit a static typeIdx table alongside bindings from `wit-js-bindgen --role runtime-guest`.** Requires the emitter to know component-level typeIdx at emit time — only possible when driving from a built wasm binary (F1's pattern), not from WIT source. Cross-repo wit-js-bindgen; medium.
- **(D) Consumer-owned hand-authored map.** No cross-repo work but fragile — typeIdx changes when the WIT source changes (add/remove/reorder imported resource types). Silent drift possible.

### Recommendation

**Path (A).** Reasoning:
- Smallest total surface area — one small `wasmcm-tools-core` change + one small `wasmos-browser` driver method addition + one small bridge helper.
- Wasm-cm already parses the component and knows typeIdx for every import; emitting it in JSON is trivially additive to `emit_json`.
- Introspect is per-instance so the map is naturally instance-scoped, matching `driver.onImportedResourceDrop`'s signature.
- Callers of `wireDropDispatchers` get a one-liner: `resolveTypeIdx: buildResolverFromIntrospect(await driver.introspect(instanceHandle))`.

### Concrete work

**wasm-cm** (branch `fu1-emit-imported-resource-typeidx`):
- `crates/wasmcm-tools-core/src/component_json.rs` — extend `classify_import`'s `ExternType::Instance` arm. The instance body already exposes each `Import` with its `ExternType`; for `ExternType::Type` imports (which represent resource type imports), extract the resource name + resolve the `TypeIdx`. Emit alongside `signature`:
  ```json
  { "name": "wasi:io/streams@0.2.9", "kind": "instance",
    "signature": "interface { resource input-stream { ... } }",
    "resources": [{"name": "input-stream", "typeIdx": 42}, {"name": "output-stream", "typeIdx": 43}] }
  ```
- `crates/wasmcm-runtime-guest/tests/componentize.rs` — refresh `EXPECTED_TASK36_SHA` + `PRE_WASM_OPT_SHA` (adding JSON emission surface shifts the guest wasm bytes).
- Unit test in `wasmcm-tools-core` asserting the emitted JSON has the resources array for a fixture component that imports a resource-carrying interface.

**wit-js-bindgen** (branch `fu1-driver-introspect-method`):
- `examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs` — add `driver.introspect(instanceHandle) → parsed JSON` (wraps `wasmcm_instance_introspect` + `JSON.parse`). Handles the u32-length-probe protocol already documented in the FFI. Fire-and-forget on parse errors (throws a targeted `Error` naming the FFI).
- `examples/wasmos-browser/src/wasmcm-runtime-guest-loader.d.mts` — declare `introspect(instanceHandle: number) → ComponentIntrospection` on `RuntimeGuestDriverBase`. Type shape mirrors the JSON emitted by (A).

**vela-wasm** (branch `fu1-bridge-resolver-helper`):
- `packages/runtime-guest-bridge/src/wasi-provider.ts` — new helper `buildResolveTypeIdxFromIntrospect(introspect: ComponentIntrospection): (iface, res) => number | undefined`. Builds a `Map<string, Map<string, number>>` at construction; O(1) lookup per (iface, res).
- Export from `src/index.ts`.
- Unit tests for the helper covering: fixture with multiple imports/resources, unknown iface, unknown resource, corrupted introspect (defensive `undefined` returns).
- Update `packages/dataset-ducklink/src/ducklink-store.ts` (no1's stub site): swap `resolveTypeIdx: () => undefined` for `resolveTypeIdx: buildResolveTypeIdxFromIntrospect(await driver.introspect(instanceHandle))`. Same for `packages/host-component/src/loader.ts`.
- Verify by re-running `pnpm smoke` + browser probe. No "unresolved" warnings; observers register; drop-time cleanup fires.

### Verification

- wasm-cm: `cargo test -p wasmcm-runtime-guest guest_blob_sha_matches_task36_receipt` after SHA refresh, plus new unit test.
- wit-js-bindgen: `cargo test --workspace`; node smoke package parses introspect JSON without error.
- Elena-wasm: `pnpm smoke` shows both boots pass AND neither smoke logs a `wireDropDispatchers … unresolved` warning; observer register-and-fire probe (extend the F2 test scaffold in `runtime-guest-bridge/src/__tests__/wasi-provider.test.ts` if you want per-instance drop-fires-through assertion).

### Rough size

- wasm-cm change: 50-100 lines + tests
- wit-js-bindgen change: 30 lines + type surface
- Elena-wasm change: 80-120 lines including tests
- Landings coordinate: wasm-cm first (guest wasm needs rebuild) → wit-js-bindgen (needs new guest wasm) → vela-wasm (needs new wasmos-browser via pnpm mirror)

## FU-2 — `@tegmentum/wasi-polyfill` full retirement from the bridge

**Status:** shipped 2026-08-15 via Path A. Landing commits: `189e9fa` scaffold, `b04f4fb` io plugin, `40796a5` cli plugin, `78ea867` clocks plugin, `337f4fa` filesystem plugin, `3027cfb` random plugin, `74ac062` tests + preopens auto-override, `2ce3af4` bridge rewire. `pnpm-lock.yaml` wasi-polyfill entries: 0. Bridge test 89/89 (post-rewire), new `@wasmos/wasi-plugins` 20/20. Filesystem `impl-{opfs,idb,overlay}` intentionally not ported — runtime-guest lane doesn't exercise them; adding later is a copy from upstream.

**Path B decision (2026-08-28): stay put (option C from the Aug-19 investigation).** A Phase-1 audit of `~/git/wasmos` found it's a Rust-first Cargo workspace with no pnpm tooling and one JS package (`@tegmentum/wasmos-deployment-boot`) under a custom esbuild content-addressing pipeline; the README points JS-side plumbing at a separate repo `github.com/tegmentum/wasmos-host-js` which isn't cloned locally. Neither landing target (`~/git/wasmos` with a new pnpm-workspace, or `wasmos-host-js` requiring a fresh clone + publish story) is a clean copy-move, and `@wasmos/wasi-plugins` sitting in vela-wasm today is not causing correctness or maintenance pressure. Revisit if/when `wasmos-host-js` becomes the canonical home for browser-lane WASI plumbing.

### Problem

`@wasmos/runtime-guest-bridge` sources WASI plugin implementations from `@tegmentum/wasi-polyfill/wasip2/plugins/{cli,clocks,io,filesystem,random}`. jco footprint is at zero source imports (D-020 §Consequences), but wasi-polyfill remains as the bridge's implementation source. W4/W5 explicitly deferred this as a "major re-architecture."

nh4's investigation ruled out `@tegmentum/wasmos-host-js` as a drop-in — it WRAPS wasi-polyfill and returns a jco-compat imports bag (`{jcoCompat: true}`), the exact shape the byte-frame provider protocol avoids.

### Approach options

- **(A) Inline the plugins into vela-wasm.** New package `@wasmos/wasi-plugins` (or a set of per-interface packages) reimplements the specific plugin logic the bridge needs. Deletes the wasi-polyfill file link. Elena-wasm-only landing.
- **(B) Move plugin implementations upstream into `~/git/wasmos`.** wasmos owns WASI plumbing directly; bridge sources from `~/git/wasmos` (new package or subpath export). Cross-repo, wasmos-side landing. Larger blast radius but consolidates the WASI story where D-020 says it should live long-term.
- **(C) Upstream `@tegmentum/wasi-polyfill` lean-package split.** wasi-polyfill grows a `@tegmentum/wasi-polyfill-plugins-only` subpath (or a peer package) that carries only the plugin implementations — no jco peer, no `RuntimeBindgen`. Bridge switches to the lean subpath. wasi-polyfill-side landing.

### Recommendation

**Path (A) as first landing; (B) as follow-up when `~/git/wasmos` is ready to own the WASI plumbing.**

Reasoning:
- (A) is the smallest total change — no new sibling repo, no cross-repo coordination. Elena-wasm ships a single package that provides the specific plugin capabilities the bridge exercises.
- (B) is architecturally cleaner (matches D-020's "wasmos owns the runtime layer" thesis) but requires wasmos-side commitment. Doing (A) first proves the shape; (B) can be a lift-and-shift later.
- (C) requires convincing the wasi-polyfill maintainers to ship a lean-package split. If wasi-polyfill were still under active co-maintenance this would be smallest, but "sibling package we don't control day-to-day" tips the calculus toward (A).

### Concrete work

**Elena-wasm** (branch `fu2-inline-wasi-plugins`):
- New package `packages/wasi-plugins/` — TypeScript, `type: module`, `sideEffects: false`. Public API:
  - `createStdIoPlugin(): CliIoPlugin` — implements `wasi:cli/stdin` / `stdout` / `stderr` / `terminal-*` / `environment` / `exit` at bridge-consumable shape
  - `createClocksPlugin(): ClocksPlugin` — `wasi:clocks/monotonic-clock` / `wall-clock`
  - `createIoPlugin(): IoPlugin` — `wasi:io/streams` / `wasi:io/poll` / `wasi:io/error`
  - `createFilesystemPlugin({preopens, mkdirs}): FilesystemPlugin` — `wasi:filesystem/preopens` / `wasi:filesystem/types`, in-memory backend
  - `createRandomPlugin(): RandomPlugin` — `wasi:random/random` / `wasi:random/insecure-seed`
- Structural shape: each plugin exposes the same `[method]resource.method` / freestanding function entries wasi-polyfill's plugins do today. Bridge's `buildWasiImpls` walker (already curated per-fn per-interface) reads them the same way.
- Copy implementation from `~/git/wasi-polyfill/dist/wasip2/plugins/*` verbatim (permissive license) — this is the minimum-viable path. Optionally clean up / typescriptify later.
- Update `packages/runtime-guest-bridge/src/wasi-provider.ts` — replace static imports from `@tegmentum/wasi-polyfill/wasip2` with imports from `@wasmos/wasi-plugins`. Remove the `@tegmentum/wasi-polyfill` file dep from `packages/runtime-guest-bridge/package.json`.
- Update `packages/runtime-guest-bridge/src/result-shape-adapter.ts` — the per-fn map may need review if plugin return shapes differ (they shouldn't since we're copying).
- Verify: `pnpm smoke` both PASS; `pnpm --filter @wasmos/runtime-guest-bridge test` stays 89+/89+; `git grep '@tegmentum/wasi-polyfill'` in vela-wasm returns only doc mentions.

### Verification

- `pnpm smoke` PASS.
- Browser probe PASS.
- No `wasi-polyfill` in `packages/runtime-guest-bridge/package.json`; no source imports from it.
- New `@wasmos/wasi-plugins` package has vitest coverage for each plugin's core operations (stream read/write, filesystem stat/open, clocks now, random bytes).
- `pnpm-lock.yaml` diff shows `@tegmentum/wasi-polyfill` and `@bytecodealliance/jco` transitive entries GONE (final jco footprint check).

### Rough size

- New package skeleton: 100 lines
- Plugin implementations (copied verbatim from wasi-polyfill): ~2000 lines total (subject to what plugins actually use)
- Bridge rewire: 30 lines
- Test coverage: 200-400 lines
- Total: substantial (multi-day for a fresh agent). Order-of-magnitude larger than any single landing this session.

### PLAN.md entry

This should get its own PLAN.md §14.N section describing the extraction + a checklist of the plugins to port. Landing sequence: extract stubs → port one plugin at a time (`clocks` first — smallest surface) → swap bridge imports → retire wasi-polyfill file dep. Each ported plugin can be its own commit for auditability.

## FU-4 — general result-shape adapter

**Status:** interim Path C shipped 2026-08-15. `packages/runtime-guest-bridge/src/result-shape-adapter.ts` now structurally detects `{tag,val}`-shaped returns and folds bare returns / throws at wrap time. Per-fn curation drops from 13 entries to 3 total (1-entry `RESULT_ADAPTED_INTERFACES` opt-in + 2-entry `SHOULD_NOT_WRAP` for `own<T>`-returning `subscribe` fns). `RESULT_SHAPE_ADAPTERS` retained as a deprecated empty export for BC. `wrapResultReturningFn` signature unchanged. Bridge tests 103/103, dataset-ducklink 32/32, host-component 173/173 — zero regressions. Long-term Path B (emitter-emitted per-binding shape map) remains open when a future consumer wants the last curated interface-flag gone.

Historical design retained below.


### Problem

`packages/runtime-guest-bridge/src/result-shape-adapter.ts` (nh1's landing, `86c4af1`) carries a per-function-name-curated map of `wasi:io/streams` result-returning functions (13 entries) that wraps wasi-polyfill's `Promise<value> | throws` convention into `{tag, val}`. Any wasi-polyfill function that returns `result<T, E>` and isn't in the map is either:
- Not wrapped (breaks when the guest actually invokes it)
- Or manually added to the map post-hoc

The map is a maintenance burden and only covers what dataset-ducklink + host-component happen to exercise today.

### Approach options

- **(A) WIT-parser at runtime.** Bridge grows a wit-parser dependency; at boot, parses the WIT for every registered interface + builds the map dynamically. Runtime cost + parser dep bloat.
- **(B) Emitter-emitted per-binding shape map.** `wit-js-bindgen --role runtime-guest` emits a `resultReturningFuncs: {iface: {func: {tag, val}-shape-descriptor}}` map alongside `bindRuntimeGuest`. Bridge consumes the map at boot. Cross-repo wit-js-bindgen; medium.
- **(C) Structural detection at wrap time.** Wrap every impl; on invocation, if impl throws, produce `{tag: "err", val}`; if resolves to bare value that's not `{tag,val}`-shaped, promote to `{tag: "ok", val}`. Detects at runtime without upfront knowledge. Introduces a fast-path check per call.
- **(D) Keep the hand-curated map; grow it as needed.** Status quo. Zero design change; explicit tests when a consumer adds a new WASI surface.

### Recommendation

**Path (B) as long-term direction; (C) as bridge-side interim if (B) is blocked.**

Reasoning:
- (B) is the architecturally right home — the emitter already knows every function's return shape (that's the whole point of typed bindings). Emitting a companion map is cheap and eliminates the runtime cost.
- (C) is a smaller landing (bridge-only) that unblocks any new consumer today. Runtime cost is one property-check per call — negligible.
- (A) pulls a substantial dep (`wit-parser`, transitively) into the bridge at runtime. Bloat cost, and any consumer that ships to browsers pays the download cost. Rejected.
- (D) is the current state. Fine for the current consumer set but grows unboundedly as WASI surface expands.

### Concrete work

**Interim: Path (C)** (vela-wasm branch `fu4-structural-result-detection`):
- `packages/runtime-guest-bridge/src/result-shape-adapter.ts`: replace the per-fn map with a "wrap every polyfill fn that could return `result<T, E>`" default. Detection: after the impl resolves, if the value is a plain object with exactly `tag` + `val` keys where `tag` is `"ok" | "err"`, pass through. Otherwise wrap as `{tag: "ok", val}`. On throw, wrap as `{tag: "err", val: <error-payload>}` using the same error-recovery machinery `recoverErrorVariant` uses today.
- Preserve the `own<T>`-returning-fn exclusion — the current map's exclusion list (input-stream.subscribe / output-stream.subscribe) becomes the ONLY curated entry, keyed on interface-prefix + fn name.
- Keep `RESULT_SHAPE_ADAPTERS` export shape backward-compat for anyone importing it directly.
- Update tests to cover: pass-through of already-shaped `{tag,val}`, wrap of bare values, wrap of thrown errors, exclusion of `own<T>` returns.

**Long-term: Path (B)** (wit-js-bindgen branch `fu4-emit-result-shape-map`):
- `src/emit/runtime_guest.rs`: at emit time, walk the WIT for every function whose return is `result<T, E>`. Emit an export `resultShape` on the `.mjs`:
  ```js
  export const resultShape = {
    "wasi:io/streams@0.2.9": {
      "[method]input-stream.read": { ok: /* T descriptor */, err: /* E descriptor */ },
      // …
    },
  };
  ```
- The descriptor shape is small — just enough to reconstruct the `{tag, val}` shape (mostly for the err payload, which for `stream-error` is a variant).
- Bridge switches from its per-fn map to consuming `resultShape` from the emitted binding module.
- Snapshot rebless required.

### Verification

- Interim (C): `pnpm --filter @wasmos/runtime-guest-bridge test` — extend existing `result-shape-adapter.test.ts` cases; `pnpm smoke` PASS both consumers.
- Long-term (B): wit-js-bindgen `cargo test --workspace` with new snapshots; vela-wasm bridge tests confirm the emitted `resultShape` is consumed correctly; smoke still PASS.

### Rough size

- Interim (C): 60-100 lines in bridge + 30-50 lines in tests. Small.
- Long-term (B): 100-200 lines in emitter + snapshot rebless + 30 lines in bridge to consume. Medium cross-repo.

## Coordination

All three FUs are independent — no ordering constraint between them. If landing in parallel via subagents:

- FU-1 is 3-repo but each repo change is small; a single agent can carry all three or split into 3 sub-agents coordinating through stash-merge-pop.
- FU-2 (path A) is vela-wasm-only but multi-day; probably its own long-running agent per plugin ported.
- FU-4 is 1-repo (interim C) or 2-repo (long-term B); interim is the smaller landing.

Each FU should land its own D-entry cross-reference back to D-020 §Follows-from noting completion.

## Cross-links

- [D-020](./decisions.md#d-020) — the runtime-guest architecture decision
- [`docs/vela-wasmos-browser-runtime.md`](./vela-wasmos-browser-runtime.md) — landing sequence + session outcome
- [PLAN.md](../PLAN.md) — where FU-2's per-plugin porting checklist should live when FU-2 landing starts
