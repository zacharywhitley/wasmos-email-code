# Phase C design — adversarial migration + compat review

Companion to [design-async-phase-c.md](./design-async-phase-c.md).
Migration and compatibility gaps grouped by category.

Concrete migration/compat gaps in the Phase C plan, prioritized by source-breakage / silent-behavior-change risk:

---

**1. C1 contradicts "sync-only worlds: no output change" — SILENT SNAPSHOT REGRESSION for 30+ fixtures.**

(a) The plan says both:
   > "**Sync-only worlds (fixtures 03-39, 50-72, 80+): no output change.** … Every existing sync fixture must snapshot-match byte-for-byte after Phase C lands."
   
   and:
   
   > "**C1 — waitables extraction.** Move `_futureTable` / `_streamTable` / `_errCtxTable` out of unconditional `JS_RUNTIME` (`src/marshal.rs:116-118`) into a gated `JS_P3_WAITABLES` constant. Emit only when `ctx.async_surface_seen`. No behaviour change. … Snapshots: pure-sync fixtures unchanged"

(b) Ground truth in the tree: `src/marshal.rs:116-156` lives inside the unconditional `JS_RUNTIME` string emitted at `src/emit/js.rs:40` and `src/emit/transpile.rs:203`. Every existing sync-only golden file contains those definitions — e.g. `tests/expected/03-string-in/w.mjs` has 13 matches on `_futureTable`/`_streamTable`/`_liftFuture`/`_lowerFuture`/etc. Gating them behind `ctx.async_surface_seen` **removes ~40 lines from every sync-only fixture**. The C1 snapshot promise is false; the "sync-only fixtures snapshot-match byte-for-byte" claim earlier in the doc is false.

(c) Impacted: CI (mass unexpected re-bless), reviewers (30+ snapshot diffs with no explanation), downstream users who grep the emitted module for `_futureTable`/`_liftFuture` (unlikely, but the "no output change" promise let them think they were safe).

(d) Fix: reconcile — either (i) explicitly plan the mass re-bless of sync-only fixtures in C1 and delete the "no output change" claim, calling out ~30 fixture diffs with a size-reduction rationale, or (ii) keep the primitives in `JS_RUNTIME` and gate only the NEW P3-shaped table storage inside the existing helpers. The plan needs to pick one.

---

**2. `--async-abi=none` on any WIT that currently transpiles (broken but shape-stable) with `future<T>`/`stream<T>` becomes a HARD BUILD ERROR — no escape hatch to the pre-Phase-C bytes.**

(a) Plan:
   > "`--async-abi=none  # force off; error at emit if WIT uses async surface`"
   > and: "**`none` explicit** — escape hatch during rollout, for the size-conscious sync-only migration, and for bisecting broken downstream consumers."

(b) The plan positions `--async-abi=none` as a rollback lever, but "async surface" as the plan defines it (`FunctionKind::Async*` + `TypeDefKind::{Future, Stream}` + `CanonicalOption::Async`) includes ANY use of `future<T>` or `stream<T>` — even under today's already-broken `_lowerFuture`-into-Promise-table shape. Anybody currently shipping a WIT with `future<T>` (fixtures 40, 44 etc. attest this is a supported input today) has ZERO way to keep the current bytes post-Phase C: `--async-abi=none` errors out, `--async-abi=p3` gives them the new shape, `--async-abi=auto` gives them the new shape.

(c) Impacted: any downstream shipping a WIT with `future<T>`/`stream<T>` who was tolerating the current shape's brokenness (e.g. they only use it in a Promise-passthrough way) — Phase C removes their ability to lock the old emit while diagnosing the new one. Also breaks git-bisect on such users' repos.

(d) Fix: split "async surface" into "P3-required surface" (`async func`, `CanonicalOption::Async`) vs "waitable-only surface" (`future<T>`/`stream<T>` as fields without `async func` at the boundary). Only the first should be rejected by `--async-abi=none`. Or: keep the old emitter path reachable as a deprecated `--async-abi=legacy` for one release cycle before removing.

---

**3. Phase C's Promise-resolution semantics change silently under-the-hood for `async func` exports — behavioral break for existing consumers.**

(a) Plan §"`task.return` semantics":
   > "The task keeps running. … a task may return values and keep running to pump outbound streams; conflating the two would break `stream<T>` semantics"
   
   and today at `tests/expected/40-future-scalar/w.mjs:361-363`:
   ```js
   _exports["do-work"] = async (...args) => { return _liftFuture(_instance.exports["do-work"]()); };
   ```

(b) Today the returned Promise resolves when the wasm returns; under Phase C the Promise resolves at `task.return` and the task may keep pumping streams AFTER resolution. Any downstream consumer relying on "when the Promise resolves the guest is fully done" (a reasonable read of today's shape) sees post-return activity. This is a real behavioural change for the same `.d.ts` signature. Also: today's `.d.ts` for 40-future-scalar declares `doWork: () => Promise<number>` — but the current emit of 40-future is *broken* (Report 4 §2 acknowledges this), so behaviour changes for broken shapes are inevitable — worth flagging in migration notes.

(c) Impacted: users who currently `await inst.doWork()` and then `inst.dispose()` on the assumption everything is quiesced.

(d) Fix: add explicit migration notes in the design "Public API unchanged" section: (i) `Promise` resolves at `task.return`, not at task teardown; (ii) an `await scheduler.drain()` hook or equivalent is needed to observe complete quiescence; (iii) update the compat guarantee wording from "public API unchanged" to "public *types* unchanged; observable timing of Promise settlement changes for async exports."

---

**4. `--async-imports` × `--async-abi` interaction table is missing — silent policy collision.**

(a) Plan:
   > "Do not overload `--async-imports`. That flag names a distinct problem (sync-declared WIT, async JS impl) and its mechanism (JSPI or Asyncify) is orthogonal to the P3 scheduler."

(b) The plan never covers: (i) `--async-imports foo:iface#bar` where `bar` in the WIT is actually declared `async func` (naming collision — both flags claim the emission for `bar`); (ii) `--async-abi=none --async-imports foo` on a WIT that has both `async func` and a sync-declared-with-async-impl import (does `--async-abi=none` reject at emit while `--async-imports` still emits JSPI wraps on other functions? Yes probably, but the plan doesn't say); (iii) `--async-abi=p3` on a WIT with `--async-imports foo` where `foo`'s enclosing world is sync-only (Phase A path only, `p3` errors because "WIT has no async surface" — but the user did request P3, contradiction).

(c) Impacted: CI configs that pass `--async-imports` unconditionally regardless of WIT contents, downstream consumers migrating a mixed world.

(d) Fix: add an "flag combinations" table to the CLI section: hard-error the naming collision (`--async-imports` name matches an `async func`); silently allow `--async-imports foo` alongside `--async-abi=p3` when `foo` is a sync-import (row 6/7 of the decision tree); reject `--async-abi=p3` on a WIT with no async surface even if `--async-imports` was set (or downgrade `p3` to `auto`).

---

**5. `instantiate()` third param `extraImports` — plan is silent on it.**

(a) Plan §"Migration & compat":
   > "**Public API unchanged.** `instantiate()` return shape, `Imports` / `Exports` types — all preserved."

(b) Today's actual signature at `tests/expected/40-future-scalar/w.mjs:344` is `instantiate(module, imports = {}, extraImports = {})` — three params — but the emitted `.d.ts` only declares two (`instantiate(module, imports?): Promise<Exports>`, `w.d.ts:12`). Phase C proposes scheduler options (`SchedulerOptions.backpressureQueueMax`, `.streamBufferSize`, `.callback`, `.postReturn`, `.memory`, `.realloc`). Where do users pass these? A new fourth param? Overloading `extraImports`? A new `schedulerOptions` param? The plan does not say. If Phase C silently repurposes the third param slot, or adds a fourth without updating the `.d.ts`, downstream callers passing positional args break silently.

(c) Impacted: any downstream calling `instantiate(mod, imps, extras)` positionally; any TypeScript consumer whose `.d.ts` gains/loses a param.

(d) Fix: add explicit sub-section to §"Migration & compat" spelling out the new signature. If passing `SchedulerOptions`, prefer a named property on `imports` (like `imports.$scheduler`) or a keyword object on a new named param so positional args don't shift.

---

**6. `createImportBag`'s `memoryProvider` contract silently gains per-call scheduler construction — hidden state loss.**

(a) Plan §"Implementer role":
   > "`createImportBag` grows a second contract on `memoryProvider`: expose a `scheduler` method or accept `null` and construct a fresh scheduler bound to the current call-site's task context."
   > ```js
   > const _scheduler = _mp.scheduler ?? _makeScheduler(null, {...});
   > ```

(b) `emit_create_import_bag` (`src/emit/js.rs:748-762`) currently requires `memoryProvider.memory()` + `.realloc`. If a P3 implementer passes only the two existing methods, `_mp.scheduler` is undefined and the emitter **constructs a fresh scheduler per-callsite** — meaning tasks, waitable sets, backpressure counters, and future/stream endpoint tables are per-call, not shared. A future handed back from call A cannot be resolved by a write on call B (different endpoint tables). This is a silent behavioural corruption for P3 implementer-role users who don't know they were supposed to supply a `.scheduler`.

(c) Impacted: every existing implementer-role downstream that upgrades to Phase C without touching their `memoryProvider`.

(d) Fix: either (i) require `.scheduler` on `memoryProvider` when the WIT has a P3 surface (hard-fail at load with a clear "createImportBag: this WIT requires memoryProvider.scheduler for P3 async" message, matching today's `.memory`/`.realloc` throw at line 755-759), or (ii) memoise the fresh scheduler on the `_mp` closure so at least there is one scheduler per `createImportBag()` invocation. Plan should pick, not present two options.

---

**7. Semver / release story completely unaddressed — but observable-behavior changes justify a major.**

(a) Plan §"Migration & compat" mentions "add a `CHANGELOG.md` entry" for the `_futureTable` reach-in break. Nothing else on versioning.

(b) The crate is `version = "0.0.1"` (`Cargo.toml:3`), so technically zero SemVer contract, but downstream users pin somehow. Phase C combines: (i) emitted-code shape change on all async fixtures, (ii) sync-only fixture shape change per gap #1, (iii) trap-vs-silent-leak divergence from jco (`subtask.drop before resolved`, `backpressure overflow` — plan §"Interop with wasmtime"), (iv) library-API changes (`EmitOptions` gains `async_abi: AsyncAbi`, `AsyncFallback` per Phase B, memoryProvider contract, possibly `instantiate` signature). None of this is called out as needing a version bump or pre-release track.

(c) Impacted: any downstream consumer pinning to `wit-js-bindgen = "0.0.X"` or the git ref for this repo.

(d) Fix: add §"Release" to the plan naming the target version (0.1.0? 1.0.0-alpha?), whether Phase C ships behind a Cargo feature during rollout, and a pre-release beta track (e.g. `0.1.0-p3.1`) so downstream can opt-in early.

---

**8. Docs enumeration is incomplete — silent stale references.**

(a) Plan §"Interaction with Phase A + B" lists only `docs/design.md:230-286` as needing rewrite. `docs/design-async-phase-b.md` gets a "narrative rename" note (Phase B docs, not code).

(b) `docs/design.md` referenced elsewhere: line 274 ("Suspending inherits ambient async behavior"), the whole §"Async surface" (230-286) plus §"Error-context" at 286-288 which references `_errCtxTable` explicitly (that moves in C1). Not touched: rustdoc on `pub fn generate_with_options`, `pub fn transpile_component_with_options`, `pub struct EmitOptions` in `src/lib.rs` and `src/emit/mod.rs` (all mention `--async-imports` semantics), `src/marshal.rs:1-6` module comment, README (not checked but likely mentions async), any example under `examples/`, `CHANGELOG.md`, `src/main.rs:71-72,142-151` doc comments on the CLI flags. `docs/design-async-phase-b.md` itself is on-disk and Phase C's arrival changes its introduction. `docs/wasmcm-interpreter-replacement-option-e-phase2k.md` is referenced from `src/lib.rs:179`.

(c) Impacted: users who read the rustdoc; PR reviewers who consult the design docs for context.

(d) Fix: expand §"Interaction with Phase A + B" with an enumerated "docs to update in C7" checklist covering rustdoc on public library entry points, `src/marshal.rs` module comment, `docs/design-async-phase-b.md` introduction paragraph, `README.md`, and `CHANGELOG.md`.

---

**9. Test toolchain (`wasm-tools`, `wit-bindgen` P3) — no version pins named, breaks CI reproducibility.**

(a) Plan §"Test plan" says:
   > "Bumping CI to the P3-inclusive `wasm-tools` release is the only toolchain change required."
   
   and:
   > "Pin the wit-bindgen version that matches the wasmparser 0.254 vintage (roughly the 0.4x-era release) in CI."

(b) "Roughly the 0.4x-era release" is not a pin. Neither the `wasm-tools` version nor a specific `wit-bindgen` release is named. CI reproducibility depends on pinning these; hand-authored .wat fixtures under `tests/fixtures/wat/p3/` (Layer 2) are the primary contract until Layer 3 is ready, meaning `wasm-tools` version is load-bearing for the Phase C sign-off.

(c) Impacted: CI stability, future maintainers reproducing a Phase C bug report.

(d) Fix: name a concrete `wasm-tools` version (e.g. `1.220+`) and concrete `wit-bindgen` tag known to emit P3-async fixtures with the wasmparser 0.254 opcode set. Pin them in CI configuration referenced from the design doc, or at minimum in a follow-up `.tool-versions` / `rust-toolchain.toml`-style artifact.

---

**10. Snapshot mass re-bless expectations for Phase C series steps C2/C4/C5a/C5b — no expected diff counts.**

(a) Plan §"Sequencing" says C4 rebless "40-44 in an intermediate state that swaps table contents but keeps the wrapper shape — one shape-diff per fixture", C5a/C5b "re-bless 40-44 (final async export/import shape)".

(b) C4 re-blesses 5 fixtures, C5a re-blesses 5 fixtures, C5b re-blesses 5 fixtures = same 5 fixtures re-blessed 3 times across three PRs. Fine, but the plan does not mention: (i) does adding the gated `JS_P3_SCHEDULER` and `JS_P3_WAITABLES` prelude (C3) also touch existing fixtures? (C3 says "Static JS only; no emit-side wiring yet" but if the constant is appended to the emit output regardless, at least the async fixtures grow), (ii) C2 canonical-option extension might change output for any WIT whose canon-lift/lower currently silently drops PostReturn (are any current fixtures affected?), (iii) the `.d.ts` output for async fixtures: does it change? Plan says it doesn't but doesn't verify against 40-44 `.d.ts` byte-content.

(c) Impacted: reviewers of each PR in the C-series, CI diff churn.

(d) Fix: for each C-step, add "Expected fixture delta:" enumerating file count and diff-line-range estimates. Verify C2 does not silently change any current fixture — 03-string-in has `postReturn` never; but what about the reactor/start-shim fixtures? Explicit check needed.

---

**11. Cargo `component-model-p3-extended` feature gate — no testing story.**

(a) Plan §"When the spec moves under us":
   > "Gate any *behaviour* change on 0.3.x additions behind a `component-model-p3-extended` Cargo feature (off by default) so downstream users pin to 0.3.0 semantics deterministically."

(b) A Cargo feature that changes emitted-code behaviour bifurcates the test surface. The plan says nothing about (i) CI running with feature on AND off, (ii) snapshot storage under feature-on (does `tests/expected/40-future-scalar/` gain a `feature-p3-extended/` sibling?), (iii) how downstream consumers determine which feature set they need.

(c) Impacted: future maintainers landing 0.3.x additions, downstream consumers not knowing which feature to enable.

(d) Fix: name the feature-off and feature-on CI matrix explicitly; state fixture-storage strategy; state that documentation of when to enable will live in the crate's Cargo.toml comment.

---

**12. `--async-imports` on library-API surface — plan promises "kept" but new `--async-abi` requires a new `EmitOptions` field.**

(a) Plan §"CLI surface" keeps `--async-imports`; §"Sequencing" C7 introduces `--async-abi={auto|p3|none}`. Plan §"Coordination points":
   > "The `AsyncFallback` enum on `EmitOptions` (Phase B) and the `--async-abi` flag (C7) both live on the same options struct."

(b) `EmitOptions` (`src/emit/mod.rs:29-42`) is `#[derive(Default, Clone)]` and public. Adding new fields is backward-compatible for struct-update-syntax callers (`EmitOptions { async_imports: x, ..Default::default() }`) but breaks callers using positional struct literal or exhaustive matches (unlikely on a struct, more likely on pattern matches). Plan doesn't mark `EmitOptions` as `#[non_exhaustive]` — should have been done in earlier phase; if not done, every field addition is a SemVer major for callers using exhaustive patterns. Also: the `async_imports: AsyncImports` field currently exists; a new `async_abi: AsyncAbi` field's default should preserve current behaviour (which is the "broken" `_lowerFuture` shape until C4/C5, then the P3 shape). If a library caller does `EmitOptions::default()` today and expects it to be a stable knob, the *runtime behaviour* of `default()` changes across the C-series without any type signature diff.

(c) Impacted: library-crate consumers using `generate_with_options` / `transpile_component_with_options`.

(d) Fix: mark `EmitOptions` `#[non_exhaustive]` in a preparatory PR before C-series; state explicitly in §"Migration & compat" that `EmitOptions::default()` runtime behaviour changes at each C-series milestone and enumerate what changes when.

---

**13. Existing `.d.ts` for async fixtures — no verification the types match Phase C emit.**

(a) Plan §"Migration & compat":
   > "The `.d.ts` outputs already declare `Promise<number>` / `AsyncIterable<T>` returns (e.g. `tests/expected/40-future-scalar/w.d.ts:4-10`); the JS shape catches up to the types."

(b) Two `.d.ts` claims to verify but not verified in the plan: (i) `tests/expected/41-stream-bytes/w.d.ts:7` declares `readFile: (path: string) => Promise<AsyncIterable<number>>` — under Phase C, the P3 scheduler's `awaitReadableStream` returns AsyncIterable; the outer `Promise<...>` comes from `callAsyncExport`. So the type shape matches. Good. (ii) `tests/expected/43-async-cancel/w.d.ts:7` declares `slowOp: (timeoutMs: number) => Promise<string>` — under Phase C with a scheduler task, does `slowOp`'s Promise resolve at `task.return` with a string value? Plan's `callAsyncExport` returns `t.returnPromise` which resolves with `values` (an array from `taskReturn(values)`). Does the emitter unwrap array-of-one to a scalar? Plan doesn't say. If not, the `.d.ts` type is wrong (should be `Promise<[string]>`). This is a MIGRATION-visible break: consumers who currently do `const s = await inst.slowOp(1000)` and get a string may get `[string]`.

(c) Impacted: every consumer of the async-fixture-shaped exports.

(d) Fix: state explicitly in the plan that `callAsyncExport` unwraps single-return-value to a scalar for TS compatibility with the current `.d.ts`. Verify against each of 40/43/44's expected `.d.ts`.

---

**14. `--async-imports` docstring reframe is code-touching but classified as "docs only".**

(a) Plan §"Interaction with Phase A + B":
   > "The `_SUSPENSION_BACKENDS` → `_SYNC_LOWER_BACKENDS` narrative rename (docs only) lands in whichever PR the Phase B docs are next touched."
   
   and §"CLI surface":
   > "reframe `--async-imports` copy as 'lower sync-declared imports with async JS impls'"

(b) The `--async-imports` "reframe" isn't docs-only — `src/main.rs:142-151` has the doc-comment on the CLI arg, and users see it via `--help`. Rewording the `--help` text is a user-visible change (CI scripts that grep help output for the string "JSPI" break). The `_SUSPENSION_BACKENDS` rename is claimed to have no code impact but is a Phase B *design* thing — if Phase B is still design and this rename affects the identifier chosen, that IS a code decision made in the Phase C review that should be reflected in Phase B's design PR.

(c) Impacted: users who rely on `--help` text, Phase B design maintainers.

(d) Fix: add explicit "help text will change from … to …" quote, plus "if Phase B has not yet named the identifier, it should be named `_SYNC_LOWER_BACKENDS` from day one" as an amendment to Phase B design.

---

**15. Emitter header comment `// jspi: --async-imports supplied` — no parallel `// p3: async surface detected` header proposed.**

(a) `src/emit/js.rs:36-38` currently emits a comment at the top of every module when `--async-imports` was passed. Plan proposes new C1/C4/C5 emission-differentiation but never mentions a parallel comment for Phase C activation.

(b) Debugging a Phase C emit failure requires knowing whether the scheduler is active. Without a comment header, downstream users diffing `.mjs` outputs across `wit-js-bindgen` versions have to grep for `_scheduler` to detect activation.

(c) Impacted: users triaging Phase C emit changes.

(d) Fix: add "emit a `// p3: async surface detected` header when `ctx.async_surface_seen` flips" to C5a. Minor but zero-cost.

---

**16. Runtime primitives reach-in break — CHANGELOG entry acknowledged, but no deprecation window.**

(a) Plan §"Migration & compat":
   > "**Runtime primitive reach-in broken.** Downstream code that reached into the emitted `.mjs`'s module scope to grab `_futureTable` etc. breaks — those primitives move into the gated prelude and their values change shape. This is a legitimately breaking change; add a `CHANGELOG.md` entry."

(b) These primitives are prefixed with `_` (a soft-private convention) so downstream reach-in is out-of-contract, but the plan gives no deprecation window and no way to detect at consumer-side that a Phase C module is loaded (no version comment on `.mjs`, no exported constant).

(c) Impacted: downstream tooling that inspects the emitted module (test harnesses, bundler plugins).

(d) Fix: keep the old symbol names as no-op stubs / aliases for one release cycle when `ctx.async_surface_seen`, log a `console.warn` on access via a getter, then remove. OR: add an exported `export const __wit_js_bindgen_version = "0.1.0"` and `export const __wit_js_bindgen_async_abi = "p3"` so downstream can detect.

---

**17. `wit-parser` version separate from `wasmparser` version — plan only defends wasmparser.**

(a) Plan §"Cargo.toml impact" (implicit — plan says "**No dep bump needed to start.**") only verifies wasmparser 0.254 exposes the P3 surface.

(b) `Cargo.toml:18` pins `wit-parser = "0.254"`. Plan mentions `wit-parser-0.254.0/src/lib.rs:972-1029` already carries `FunctionKind::{AsyncFreestanding,AsyncMethod,AsyncStatic}`. Verified. But nothing says whether `wit-parser 0.254` handles `future<T>`/`stream<T>` in every position Phase C needs (e.g. inside `list<future<T>>`, inside record fields, as method returns). If Phase C hits a `TypeDefKind::Future` where the current tree bails, that's a runtime failure not caught at emit time.

(c) Impacted: user WITs with future/stream in unusual positions.

(d) Fix: explicit "wit-parser 0.254 handles Future/Stream in {N} positions, verified" statement, or a preparatory step in C0 to sweep the `bail!` sites (like `src/emit/runtime_guest.rs:701-708` which the plan does mention).

---

**18. Backward-compat with the Report 4 `.d.ts` claim — `.d.ts` emit for `future<T>` outside export return position.**

(a) Plan carries forward the "future/stream still surfaces as Promise<T>/AsyncIterable<T>" contract, and §"Test plan" mentions "40-future-scalar" and "41-stream-bytes" are shape-changing.

(b) Not covered: what happens to `future<T>`/`stream<T>` when they appear as a **field of a record** or **element of a list**? Today `_lowerFuture` at `src/marshal.rs:141-144` can be called anywhere; the `.d.ts` for such a WIT is unclear. Phase C's `wrapWritableFuture` requires an `elemLower` closure — the record/list helper would need to call the scheduler synchronously from within a lift helper, which may or may not have access to the scheduler binding. Plan §"future<T> and stream<T>" only walks scalar future / bytes-stream examples.

(c) Impacted: downstream WITs (unknown how many) using future/stream inside aggregate types.

(d) Fix: worked example for `record { fut: future<u32> }` or explicit "aggregate-embedded future/stream is deferred; emit a `bail!` at emit for now with a clear message."

---

**19. Plan cites `docs/design-async-phase-b.md` extensively but Phase B has not landed — architectural bet.**

(a) Plan repeatedly assumes Phase B artifacts exist (`_SUSPENSION_BACKENDS`, `_drivers[i]`, `AsyncFallback`, `--async-fallback`, `_driver.invoke(_startFn)` at `transpile.rs:5199-5268`). Phase C's coordination-point statements ("do the `driver_ci` extraction once") assume Phase B is co-landing.

(b) Ground truth: no Phase B code exists yet. If Phase C ships first, the "keep" tags in §"Interaction with Phase A + B" table describe things not present to keep; if Phase B never ships, half the compat statements are moot. Plan says "Phase C ships without Phase B. Confirmed." but doesn't explain what the compat matrix becomes if Phase B is abandoned.

(c) Impacted: sequencing decisions, roadmap risk.

(d) Fix: add explicit "Compat matrix if only Phase C ships" — restate the "Keep" column for the Phase-C-only world (in which the Phase A JSPI wrap for `--async-imports` continues to be the only sync-import-async-impl story, no Asyncify fallback exists, users on non-JSPI hosts with `--async-imports` still hit the loud-fail guard).

---

**20. `Bundle size for sync-only users: no growth` — asymmetric with actual C1 change.**

(a) Plan:
   > "**Bundle size for sync-only users: no growth.** The scheduler is gated. The waitable tables move to the gated prelude too."

(b) This is technically a *reduction* (removing `_futureTable` et al. shrinks sync-only emit), which is a good thing but a source-shape change. Downstream users measuring bundle size in CI (baseline snapshots) see an unexpected reduction and treat it as a regression. Also: async-using users' bundle size grows substantially (scheduler is "roughly 500 lines in flesh" per plan) — plan doesn't mention the growth number.

(c) Impacted: bundle-size CI checks on both sides.

(d) Fix: state numeric shrinkage estimate for sync-only (~40 lines / ~1-2 KB) and growth estimate for async-using (~500 lines / ~15 KB uncompressed) so downstream can pre-adjust bundle-size baselines.

---

Files consulted: `/Users/zacharywhitley/git/wit-js-bindgen/docs/design.md`, `/Users/zacharywhitley/git/wit-js-bindgen/src/marshal.rs`, `/Users/zacharywhitley/git/wit-js-bindgen/src/emit/js.rs`, `/Users/zacharywhitley/git/wit-js-bindgen/src/emit/transpile.rs`, `/Users/zacharywhitley/git/wit-js-bindgen/src/emit/mod.rs`, `/Users/zacharywhitley/git/wit-js-bindgen/src/lib.rs`, `/Users/zacharywhitley/git/wit-js-bindgen/src/main.rs`, `/Users/zacharywhitley/git/wit-js-bindgen/Cargo.toml`, `/Users/zacharywhitley/git/wit-js-bindgen/tests/expected/{03-string-in,40-future-scalar,41-stream-bytes,43-async-cancel,44-error-context}/{w.mjs,w.d.ts}`.