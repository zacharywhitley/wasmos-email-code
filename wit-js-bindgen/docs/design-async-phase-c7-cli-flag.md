# Phase C C7 — CLI `--async-abi` Flag (distilled)

Scope-focused distilled excerpt from `docs/design-async-phase-c.md` §CLI surface + §Sequencing C7 for the C7 PR. Follows C6d (`docs/design-async-phase-c6d-bridge-endpoint.md`) — the C6 arc's final substrate landing — as its prerequisite. Sibling to in-flight C6e (Task #30 walker enhancements on branch `phase-c-c6e`). Feeds C8 (`docs/design-async-phase-c8-wasmtime-round-trip.md` — not yet drafted).

## 1. Executive summary

Add a `--async-abi=<off|on|dual>` CLI flag that lets a user force the emitter's P3 scaffolding decision instead of relying on the ambient `ctx.async_surface_seen` WIT-driven auto-detect landed at C1. Three landings: (1) a new `AsyncAbi` enum in `src/emit/mod.rs` (parallel to the C-arc-established `AsyncFallback` pattern) plus an `async_abi: AsyncAbi` field on `EmitOptions` — the enum ships `Off` (default), `On`, and a fail-loud `Dual` stub arm deferred to a follow-up per Deviation §5; (2) `--async-abi` argument on `LegacyArgs` and the `Transpile` subcommand in `src/bin/wit-js-bindgen.rs` (actually `src/main.rs` — the CLI has never been moved under `src/bin/` on this tree, verified below), parsed via `AsyncAbi::parse` and threaded through the same wire `--async-fallback` uses at `src/main.rs:309`/`L363`/`L398-400`; (3) a fail-loud UX at `Ctx::build_with` (`src/emit/mod.rs:295`) that hard-errors when `AsyncAbi::On` is combined with a world whose `async_surface_seen` classifier returns `false`. Two Layer-1 tests (`p3_c7_async_abi_off_default_matches_pre_c6d_behavior`, `p3_c7_async_abi_on_fails_loud_on_sync_only_world`) plus a snapshot-drift fence rerun `cargo test --test snapshots` unsupplied to prove the ~35 sync-only fixtures stay byte-identical under `AsyncAbi::Off`. No emit-time behaviour change under `Off` = default; `On` is a strict-mode CI guard.

## 2. Baseline / anchors (verified against worktree tip `c1a65e8`)

Baseline: `main` at tip `c1a65e8 merge(async): Phase C C6d cross-scope _bridgeEndpoint + composed-async fixture 45 + FutureNew/StreamNew payload scaffolding + CANCELLED_* subtask activation`. Worktree: `/Users/zacharywhitley/git/wit-js-bindgen/.claude/worktrees/phase-c-c7/`. Verify baseline commit: `git -C .claude/worktrees/phase-c-c7 log --oneline main -1` returns exactly `c1a65e8 ...`.

### CLI-side anchors (verified with `rg -n`)

- `src/main.rs:1-11` — imports; `use wit_js_bindgen::{... AsyncFallback, AsyncImports, EmitOptions, Role};` at L7-11. C7 adds `AsyncAbi` to that import list.
- `src/main.rs:41` (`struct LegacyArgs`) — the historical flat CLI surface consumed by `run_generate`.
- `src/main.rs:60-77` (`--async-imports` docstring + `#[arg]`) — the docstring parent doc §2018-2035 rewords in C7 (Deviation §4 keeps the reword in scope but treats it as a small doc-only change).
- `src/main.rs:79-100` (`--async-fallback` docstring + `#[arg(long = "async-fallback", default_value = "none")]`) — the prior-art flag whose signature/ergonomics C7's `--async-abi` mirrors verbatim.
- `src/main.rs:99` — the exact `#[arg(long = "async-fallback", default_value = "none")] async_fallback: String,` on `LegacyArgs`. C7 adds an analogous `#[arg(long = "async-abi", default_value = "off")] async_abi: String,` immediately below (L101-adjacent, before the `--typed-client` arg at L109).
- `src/main.rs:158-192` (`Transpile` subcommand); `--async-fallback` at L190-191. C7 adds `--async-abi` at the same relative offset inside the `Transpile` struct.
- `src/main.rs:243-266` — `match cli.command { ... }` dispatch. C7 threads `async_abi` through both the `Transpile { async_abi }` destructure at L245-250 and the `None => run_generate(cli.legacy)` legacy path (`LegacyArgs.async_abi` flows through `args` at L329).
- `src/main.rs:299-327` (`run_transpile`) — parses `AsyncFallback` at L309, sets `options.async_fallback` at L319. C7 mirrors: parse `AsyncAbi` next to L310, set `options.async_abi` next to L319-320.
- `src/main.rs:329-432` (`run_generate`) — parses `AsyncFallback` at L363, sets `options.async_fallback` at L400. C7 mirrors the same three insertions: signature/args, parse call, options assignment.
- `src/main.rs:447-488` (`warn_if_fallback_unimplemented`) — prior-art warn helper. C7 does NOT extend it; the fail-loud path for `AsyncAbi::On` on a sync-only WIT lives one layer down in `Ctx::build_with` (Deviation §2) so `run_generate` / `run_transpile` are not the only guard. That layering matches the parent doc's positioning of `--async-abi` as WIT-driven ("the WIT is definitive"; `docs/design-async-phase-c.md:1962-1966`).

### Library-side anchors (verified with `rg -n`)

- `src/lib.rs:19` — `pub use emit::{AsyncFallback, AsyncImports, EmitOptions, Role};` — C7 extends this re-export to include `AsyncAbi`.
- `src/emit/mod.rs:43-128` — `pub enum AsyncFallback { None, Asyncify, Dual }` + `impl AsyncFallback { fn parse, needs_asyncify_transform, ships_both_module_variants, as_str }` + `impl std::fmt::Display`. The paragon C7 clones for `AsyncAbi`.
- `src/emit/mod.rs:83-93` — exact `impl AsyncFallback::parse` shape: takes `&str`, returns `Result<Self>`, matches `"none" | "asyncify" | "dual"`, else `Err(anyhow!("unknown --async-fallback \`{other}\` (expected \`none\`, \`asyncify\`, or \`dual\`)"))`. C7's `AsyncAbi::parse` mirrors this exact shape with `"off" | "on" | "dual"`.
- `src/emit/mod.rs:115-121` — `as_str` returns `&'static str` mapping each variant to its lowercase CLI token. C7 mirrors.
- `src/emit/mod.rs:124-128` — `impl std::fmt::Display for AsyncFallback` delegating to `as_str()`. C7 mirrors verbatim.
- `src/emit/mod.rs:137-144` — `#[non_exhaustive] pub struct EmitOptions { ... }`. The `#[non_exhaustive]` attribute landed at C0 preflight explicitly to unblock C7's field addition; verified in the doc comment at L138 ("C-series PRs can add fields — notably `async_abi: AsyncAbi` in Step C7"). C7 adds `pub async_abi: AsyncAbi,` after `async_fallback` at L170.
- `src/emit/mod.rs:173-190` — `impl EmitOptions { should_auto_wrap_exports }`. C7 does NOT add a helper on `EmitOptions` for `async_abi` — the classification lives one call site over on `Ctx` (Deviation §3).
- `src/emit/mod.rs:238-267` — `pub struct Ctx<'a>` including `pub options: EmitOptions` (L255) and `pub async_surface_seen: bool` (L266). The two fields together are the load-bearing pair Ctx-side gates read.
- `src/emit/mod.rs:290-434` — `Ctx::build (L291) / Ctx::build_with (L295-434)`. The `async_surface_seen` computation ends at L411 with the value assigned into the struct at L432. C7 inserts a fail-loud check between L411 and L413 (Step 3 §Anchors).

### Gate-site anchors (touched only for verification, not modified)

- `src/emit/js.rs:87-98` — `if ctx.async_surface_seen { out.push_str(JS_P3_WAITABLES); ... out.push_str(JS_P3_SCHEDULER); }` (Consumer + Implementer preamble).
- `src/emit/js.rs:1003-1020` — Consumer `_makeScheduler(_instance, {...})` binding, gated on `ctx.async_surface_seen`.
- `src/emit/js.rs:1267-1278` — Implementer `_mp.scheduler ?? _makeScheduler(null, {...})` binding, gated on `ctx.async_surface_seen`.
- `src/emit/transpile.rs:120` — `use crate::marshal::{JS_P3_SCHEDULER, JS_P3_WAITABLES, JS_RUNTIME, JS_SUSPENSION_REGISTRY};`.
- `src/emit/transpile.rs:331-343` — transpile-role P3 prelude emission gated on `ctx.async_surface_seen`.
- `src/emit/transpile.rs:5358-5390` — transpile-role `_schedulers = new Map(); ...; _schedulers.set(_instances[{g}], _makeScheduler(_instances[{g}], {...}));` — the C6a per-instance scheduler map. All C7-in-scope scaffolding sites are covered by this gate.

### `ctx.async_surface_seen` classifier — the "async surface" the CLI flag talks about

- Definition: `src/emit/mod.rs:266`.
- Computation: `src/emit/mod.rs:371-411`.
- Two triggers per L358-370:
  1. Any typedef in the reachable closure has `TypeDefKind::Future(_)` or `TypeDefKind::Stream(_)` (L372-378).
  2. Any function surface has `FunctionKind::AsyncFreestanding` / `AsyncMethod(_)` / `AsyncStatic(_)` via `is_async_fn_kind` at L566-573 (L379-411 loop).

C7 does NOT change how `async_surface_seen` is computed — the classifier is C1-established, load-bearing for the ~35 sync-only fixtures' byte-identical invariant, and outside C7's scope. C7 only adds a POST-classification hard-error branch on the boolean.

### Existing prospective references to `--async-abi`

- `src/emit/js.rs:52` — the preamble banner already reads `// p3: async surface detected (--async-abi={auto|p3})`. Emitted at C5a. **Not touched by C7** — the banner's `{auto|p3}` alternation is aspirational (parent doc `docs/design-async-phase-c.md:1948-1949`) and the C7 landing uses the task-text-defined `{off|on|dual}` naming (Deviation §1). Reconciling the banner's alternation with the C7 tokens is deferred to C8 or a follow-up doc-drift PR; the banner is informational, not asserted by any snapshot on main.
- `src/emit/mod.rs:138` — the `EmitOptions` doc-comment at L137-141 already reads "C-series PRs can add fields — notably `async_abi: AsyncAbi` in Step C7". This anchors C7's intent inside the codebase; the comment stays as-is.
- `docs/design-async-phase-c.md:1943-2075` — the parent-doc `## CLI surface` section. Enumerates a FOUR-value `auto|p3|none|legacy` flag; C7 lands a THREE-value `off|on|dual` per task-text scope. Deviation §1 documents the naming divergence.
- `docs/design-async-phase-c-critique-migration.md:27-70` — the migration critique catalogues nine flag-interaction rows for the parent doc's four modes. Reduced under C7's three-mode simpler scope to two rows (Fence §6).

No partial implementation exists in the tree today. `rg -n '(?:async[_-]abi|AsyncAbi)' src/` returns exactly two hits: `src/emit/mod.rs:138` (the doc-comment placeholder) and `src/emit/js.rs:52` (the banner alternation). Neither is behaviourally live; both are text-only.

## 3. Design deviations from parent doc / task text

Numbered; each states the spec + the divergence + the reason.

**§1. Three-mode flag `off|on|dual` per task #31, NOT the parent doc's four-mode `auto|p3|none|legacy`.** Parent `docs/design-async-phase-c.md:1948-1957` specifies four modes with distinct semantics: `auto` (WIT-driven default), `p3` (force-on with error), `none` (force-off on P3-required surface only), `legacy` (rollout escape hatch preserving pre-Phase-C `_lowerFuture` bytes). Task #31 scope is a three-value `off|on|dual`. Distilled C7 follows task text — the four-mode parent design is a Phase C conclusion doc; the C7 landing is the minimal viable CLI surface (add the enum, wire it, prove no sync drift). `legacy` is not shipped because there is no legacy code path to preserve — every async lift/lower on main already emits the C-arc P3 scheduler shape gated on `async_surface_seen`; a "legacy" mode would need to un-emit that, which would be a full second emit path. `auto` semantics collapse into `off` because the ambient `async_surface_seen` classifier already delivers WIT-driven activation of the scheduler; `off` mode does not disable that classifier, it only refuses to add an extra force-on branch. Rename mapping for future rehydration: task `off` ≈ parent `auto` (WIT-driven, do-what-C6d-does); task `on` ≈ parent `p3` (force-on with fail-loud); task `dual` = parent doc has no exact parallel — parent `dual` on `--async-fallback` is a two-blob transpile mode; C7 `AsyncAbi::Dual` is reserved for a "emit both a WIT-driven and a force-on path" side-by-side stretch goal (Deviation §5).

**§2. Fail-loud on `AsyncAbi::On` when `!async_surface_seen` fires inside `Ctx::build_with`, NOT inside `run_generate` / `run_transpile`.** The CLI-side prior-art `warn_if_fallback_unimplemented` at `src/main.rs:447` emits a stderr WARNING (not an error) and only for the CLI verbs. That model fits `--async-fallback=dual on --role=runtime-guest` (a policy misuse the CLI already knows about at parse time from the string alone). For `--async-abi=on` the mismatch requires knowledge of the WIT's classifier result — computed at `src/emit/mod.rs:371-411` inside `Ctx::build_with`, one layer below both `run_generate`/`run_transpile` and any library-API caller of `generate_with_options` / `transpile_component_with_options`. Placing the fail-loud in `Ctx::build_with` covers both (a) CLI users and (b) library callers who pass `EmitOptions { async_abi: AsyncAbi::On, .. }` programmatically. Fail-loud shape: `Err(anyhow!("--async-abi=on requires an async surface; world `{world_name}` has no `async func` boundary and no reachable `future<T>` / `stream<T>` typedef. Drop the flag to fall back to WIT-driven detection (`--async-abi=off`, the default), or add an async surface to the WIT."))`. Anchor: bail returned at `src/emit/mod.rs:412` (new line inserted between the classifier's end at L411 and the `let resources = collect_resources(...)` at L413). Matches the parent doc's "Error at emit: `--async-abi=p3 requires an async surface; WIT has none`" (`docs/design-async-phase-c.md:2007`) verbatim except for the mode name (Deviation §1).

**§3. No `EmitOptions::should_emit_p3_scaffolding` helper — the classifier stays on `Ctx`.** `EmitOptions` currently has one classifier helper `should_auto_wrap_exports` at `src/emit/mod.rs:187`. A parallel `should_emit_p3_scaffolding(&self) -> bool` would need to consult `async_surface_seen` — a `Ctx` field, not an `EmitOptions` field — so its signature would need `(&self, ctx: &Ctx) -> bool` which breaks the "options struct stands alone" invariant. Distilled C7: the fail-loud check is inlined into `Ctx::build_with` (one place), the emit-site gate stays exactly the current `if ctx.async_surface_seen { ... }` in `emit::js` / `emit::transpile` (untouched), and the `Ctx` struct itself gains ZERO new fields. This preserves fence #4's byte-identity invariant on every fixture the flag is absent from.

**§4. Reword the `--async-imports` docstring per parent doc §"Help text change" but keep the CLI-help TEXT change to one PR-scoped tweak.** Parent `docs/design-async-phase-c.md:2018-2035` prescribes an exact reword of `src/main.rs:60-77` (the `--async-imports` doc-comment) to add the sentence "Orthogonal to --async-abi, which governs `async func` (P3) emission." C7 lands the reword verbatim; test coverage is a `--help | rg '--async-abi'` invocation exercised in Step 5. NO other help text touches are in scope. The `--async-fallback` docstring at `src/main.rs:79-98` is unchanged. The `--async-abi` docstring is NEW; its shape mirrors `--async-fallback`'s (verb-headline + per-mode indented block + trailing "See `docs/design-async-phase-c.md`."). Both flag doc-comments live on BOTH the `LegacyArgs` struct and the `Transpile` subcommand struct — Step 2 lands two copies of each per clap's field-level doc-comment convention (verified: current `--async-fallback` is duplicated at L79-100 and L184-191 with slightly different wording).

**§5. `AsyncAbi::Dual` ships as a fail-loud stub arm, deferred to a follow-up task.** Task #31: `dual` is a "stretch goal; may defer to follow-up. If deferred, note explicitly and provide a stub CLI enum arm that fail-louds." Distilled C7 ships the enum arm — every match on `AsyncAbi` becomes exhaustive without a wildcard, so the deferred wiring is a type-safe hole the compiler surfaces. `AsyncAbi::parse` accepts `"dual"` and returns `Ok(AsyncAbi::Dual)`; the fail-loud fires inside `Ctx::build_with` next to the `On` fail-loud with message `"--async-abi=dual is deferred to a follow-up task (see docs/design-async-phase-c.md §CLI surface); currently the emitter cannot produce both a WIT-driven and a force-on emission side by side. Use --async-abi=off or --async-abi=on."`. Follow-up task target: the next task after C8 (name TBD; likely "C7-Dual"). Justification for shipping the enum arm today rather than rejecting `"dual"` in `parse`: preserves CLI grammar stability across the follow-up landing (users won't see "unknown --async-abi `dual`" then later "OK" — the transition is fail-loud → work).

**§6. C7's fail-loud UX does NOT thread through `--async-imports`.** Parent doc §"Flag interaction table" (`docs/design-async-phase-c.md:1997-2016`) catalogues nine rows of `--async-abi` × `--async-imports` interaction. Distilled C7 lands only the two rows the three-value flag covers under the C6d substrate: (row A) `--async-abi=off` with any `--async-imports` = do exactly what today does (WIT-driven scheduler + JSPI wraps on named imports); (row B) `--async-abi=on` with any `--async-imports` = fail-loud iff `!async_surface_seen`, else do exactly what today does. Rows involving `--async-abi` × `async func` name collision detection with `--async-imports` names are OUT OF SCOPE for C7; they need a walker pass over the WIT's function names AND matcher parse tree that lives naturally next to C6e's walker changes (MERGE-ORDER note §11).

## 4. Fence discipline (SCOPE_NOTE)

C7 MUST NOT touch (numbered — cite by number in commits):

**#1. `ctx.async_surface_seen` computation at `src/emit/mod.rs:371-411` UNCHANGED.** No new triggers, no reordered branches, no early-outs. C7's fail-loud reads the boolean AFTER it is computed; the classifier itself is C1's contract with every downstream fixture. Tripwire: `git diff src/emit/mod.rs | rg -c 'async_surface_seen'` at the `Ctx::build_with` body must show only the new fail-loud reads, never a computation-branch edit.

**#2. Every emit-site gate on `ctx.async_surface_seen` UNCHANGED.** The 40+ call sites listed in §2 stay byte-identical. C7 does NOT flip any `if ctx.async_surface_seen` to `if ctx.async_surface_seen || ctx.options.async_abi == AsyncAbi::On`. Tripwire: `git diff src/emit/js.rs src/emit/transpile.rs | rg -c 'async_surface_seen'` returns zero after Step 5.

**#3. `AsyncFallback` enum + wiring UNCHANGED.** No new variants, no shared parse machinery, no shared helper extraction. The two flags are peers; sharing surface across them would fold the two policy axes into one hidden coupling. Tripwire: `rg -n "pub enum AsyncFallback" src/emit/mod.rs` returns exactly one line at L43; the surrounding `impl AsyncFallback` blocks (L83-122) show a zero-line diff.

**#4. Sync-only snapshots (~35 in `tests/expected/03*`, `05*`, `06*` … `39*`, `50-*`, `60-*`, `70-72*`, `80-*`, `9*` per §"Snapshot drift matrix") stay BYTE-IDENTICAL when the flag is absent.** This is the C-arc invariant; C7 restates it as a testable fence. Tripwire: `cargo test --test snapshots` (no `BLESS`, no `--async-abi` in any test) returns green with zero fixture diffs. If any sync fixture drifts, C7 has a defect — likely a mis-placed default that leaks `AsyncAbi::On` semantics into the default emit path.

**#5. Async-fixture snapshots (`tests/expected/40-*` through `45-*`) stay BYTE-IDENTICAL when the flag is absent.** Even the async fixtures — which emit the C-arc scheduler substrate under `async_surface_seen = true` — must not drift because C7 adds no bytes to any emitted string constant. Tripwire: `cargo test --test snapshots future_scalar stream_bytes stream_record async_cancel error_context composed_async` returns green with zero fixture diffs.

**#6. `EmitOptions` `#[non_exhaustive]` attribute + existing fields UNCHANGED.** `src/emit/mod.rs:143` stays as `#[non_exhaustive]`; the three existing fields (`async_imports`, `auto_alias_wasi`, `async_fallback`) stay at their current byte offsets in the source. C7 appends `async_abi: AsyncAbi` after `async_fallback` at L170 — new field at the END of the struct. Tripwire: `rg -n "^\s+pub async_imports:|^\s+pub auto_alias_wasi:|^\s+pub async_fallback:" src/emit/mod.rs` line numbers stay stable post-C7.

**#7. `main.rs`'s `warn_if_fallback_unimplemented` helper at L447-488 UNCHANGED.** C7 does not extend it to cover `--async-abi`. Fail-loud UX for `--async-abi=on` lives one layer down in `Ctx::build_with` (Deviation §2), so the CLI-side warn helper is not the guard. Tripwire: `git diff src/main.rs | rg -c 'warn_if_fallback_unimplemented'` returns zero (the helper is neither renamed nor extended).

**#8. Sub-arc C6e's walker changes are OUT OF SCOPE.** C7 lands independently on `main @ c1a65e8`. If C6e adds a `walker_saw_async_intrinsic: bool` on `Ctx` (per Task #30 hints), C7 does NOT read it — the fail-loud discriminator is exclusively `async_surface_seen`. See MERGE-ORDER note §11 for the case where C6e lands first.

**#9. `docs/design-async.md` §Phase C roadmap doc UNCHANGED.** The parent doc's four-mode CLI section (`docs/design-async-phase-c.md:1943-2075`) stays intact even though C7 lands three modes. Deviation §1 documents the divergence in-scope; retrofitting the parent doc to match the shipped three-mode CLI is a separate documentation PR (Follow-up §13).

**#10. `src/emit/js.rs:52` preamble banner `// p3: async surface detected (--async-abi={auto|p3})` UNCHANGED at C7.** The banner's `{auto|p3}` alternation refers to parent-doc mode names; C7 ships `{off|on}` mode names. The banner is text-only (no snapshot asserts on it beyond the string literal in the fixtures' `// p3: async surface detected ...` line at L52 of every 40-45 fixture's `w.mjs`). Reconciling the banner to `{off|on}` would drift fixtures 40-45's snapshots — out of scope. Documented as a known drift in Follow-up §13.

**#11. No `todo!()` / `unimplemented!()` / `panic!()` in production paths.** `AsyncAbi::Dual`'s fail-loud stub uses `anyhow::bail!(...)` returned from `Ctx::build_with`, not a panic. Tripwire: `rg -n 'todo!|unimplemented!|panic!' src/emit/mod.rs` returns exactly the pre-C7 count.

## 5. Anchors table

Every planned C7 edit, one row per anchor. Line numbers are pre-C7 offsets on `c1a65e8`.

| # | File:line | Symbol | Purpose |
|---|---|---|---|
| A1 | `src/emit/mod.rs:43` (post-L128 insertion) | `pub enum AsyncAbi { Off, On, Dual }` (NEW) | Three-mode enum parallel to `AsyncFallback`. |
| A2 | `src/emit/mod.rs:128` (immediately after) | `impl AsyncAbi { parse, as_str }` + `impl Display` (NEW) | Parse `"off"/"on"/"dual"`; `as_str` returns lowercase token; `Display` delegates to `as_str`. |
| A3 | `src/emit/mod.rs:170` (append after `async_fallback`) | `pub async_abi: AsyncAbi,` (NEW field on `EmitOptions`) | C7's load-bearing option knob. `#[non_exhaustive]` at L143 makes the addition source-compatible. |
| A4 | `src/emit/mod.rs:411` (insert before L412 `let resources = collect_resources(...)`) | fail-loud branch on `options.async_abi == AsyncAbi::On && !async_surface_seen` (NEW) | Per Deviation §2. Also handles `AsyncAbi::Dual` per Deviation §5. |
| A5 | `src/lib.rs:19` | `pub use emit::{... AsyncAbi ...};` (extend the re-export tuple) | Library API surface. Downstream `EmitOptions { async_abi: AsyncAbi::On, .. }` callers need this. |
| A6 | `src/main.rs:9-11` | `use wit_js_bindgen::{... AsyncAbi ...};` (extend) | CLI-side import. |
| A7 | `src/main.rs:99-100` (post-`--async-fallback` on `LegacyArgs`) | new `#[arg(long = "async-abi", default_value = "off")] async_abi: String,` field + docstring block (NEW ~30 lines) | CLI surface for `run_generate`. Docstring shape mirrors `--async-fallback` at L79-98. |
| A8 | `src/main.rs:190-191` (post-`--async-fallback` on `Transpile` subcommand) | analogous `--async-abi` field + docstring (NEW ~20 lines) | CLI surface for `run_transpile`. Second-shape docstring (shorter — the `Transpile` `--async-fallback` at L184-191 is one-liner style; C7 mirrors that condensation). |
| A9 | `src/main.rs:60-77` (`--async-imports` docstring reword) | one-sentence append: "Orthogonal to `--async-abi`, which governs `async func` (P3) emission. See `docs/design-async-phase-c.md`." (NEW ~2 lines) | Per Deviation §4 + parent doc §"Help text change" (`docs/design-async-phase-c.md:2018-2035`). |
| A10 | `src/main.rs:245-250` (Transpile match arm destructure) | destructure `async_abi` from the `Transpile { ... }` variant, thread through to `run_transpile(..., &async_abi)` | Wire from clap parse to the transpile-verb runner. |
| A11 | `src/main.rs:299-327` (`run_transpile`) | parse `AsyncAbi::parse(async_abi)?` at L310-adjacent; assign `options.async_abi = ...` at L320-adjacent | Wire library options. |
| A12 | `src/main.rs:329-432` (`run_generate`) | parse + assign symmetric to A11; consume `args.async_abi` from `LegacyArgs` | Wire library options for the legacy verb. |
| A13 | `src/emit/mod.rs:917-935` (post-existing test module) | 2-3 unit tests on `AsyncAbi::parse` + `as_str` round-trip (mirror the `ships_both_module_variants_only_true_for_dual` shape at L921-926) | Table-tested enum sanity per prior-art convention. |
| A14 | `src/emit/mod.rs:2120` (append to `mod tests`, after final `}` of C6d's `p3_c6d_*` block) | Layer-1 tests: `p3_c7_async_abi_off_default_matches_pre_c6d_behavior` + `p3_c7_async_abi_on_fails_loud_on_sync_only_world` + `p3_c7_async_abi_on_ok_when_async_surface_seen` (NEW ~90 lines) | Per §"Layer-1 test list". |
| A15 | `README.md:157` (post-`--async-fallback=asyncify` note) | new `--async-abi` mention with cross-reference to `docs/design-async-phase-c.md` (NEW ~10 lines) | User-facing surface. |
| A16 | `docs/design-async-phase-c7-cli-flag.md` (this file, NEW) | 500-line design doc | Distilled scope for the C7 PR. |

## 6. Step-by-step plan (5 commits)

### Step 1 — `AsyncAbi` enum + `EmitOptions.async_abi` field + library re-export

**Files:**
- `src/emit/mod.rs` — anchors A1, A2, A3, A13 (unit tests).
- `src/lib.rs` — anchor A5.

**LoC estimate:** ~55 lines Rust (enum + parse + as_str + Display + field + tests + re-export).

Code sketch (post-C6d L128 insertion):

```rust
/// Phase C C7 — controls whether the emitter's P3 canonical-async
/// scaffolding (`_bridgeEndpoint`, `_makeScheduler`, `_lookupScheduler`,
/// `JS_P3_WAITABLES`, `JS_P3_SCHEDULER`) is emission-gated on the
/// WIT-driven [`Ctx::async_surface_seen`] classifier (default) or
/// force-required by CLI opt-in.
///
/// Orthogonal to [`AsyncFallback`]: `AsyncFallback` picks JSPI vs
/// Asyncify vs Dual-blob suspension backends for `--async-imports`;
/// `AsyncAbi` picks whether an `async func` / `future<T>` /
/// `stream<T>` surface MUST be present for the scaffolding to emit.
///
/// See `docs/design-async-phase-c7-cli-flag.md` and
/// `docs/design-async-phase-c.md` §CLI surface.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum AsyncAbi {
    /// WIT-driven emission (the C1-established default). The P3
    /// scaffolding emits iff `ctx.async_surface_seen` flipped. No
    /// error on WITs without an async surface — they simply do not
    /// receive the scaffolding. Byte-invariant with every fixture on
    /// main pre-C7.
    #[default]
    Off,
    /// Force-required emission. `ctx.async_surface_seen` must be
    /// `true`; if not, `Ctx::build_with` bails at emit time with a
    /// message pointing users at `--async-abi=off` (the default) or at
    /// adding an `async func` / `future<T>` / `stream<T>` surface to
    /// the WIT. CI guard for repositories that expect every generated
    /// module to be P3-shape.
    On,
    /// (Stretch / deferred to follow-up.) Ship both a WIT-driven and
    /// a force-on emission side-by-side. Currently fail-louds inside
    /// `Ctx::build_with`; the wiring lands in a follow-up task after
    /// C8. See design doc Deviation §5.
    Dual,
}

impl AsyncAbi {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "off" => Ok(AsyncAbi::Off),
            "on" => Ok(AsyncAbi::On),
            "dual" => Ok(AsyncAbi::Dual),
            other => Err(anyhow!(
                "unknown --async-abi `{other}` (expected `off`, `on`, or `dual`)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            AsyncAbi::Off => "off",
            AsyncAbi::On => "on",
            AsyncAbi::Dual => "dual",
        }
    }
}

impl std::fmt::Display for AsyncAbi {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
```

EmitOptions field addition (append after L170, before the closing `}` at L171):

```rust
    /// Phase C C7 — force-toggle for the P3 scaffolding gate. `Off`
    /// (default) delegates to `Ctx::async_surface_seen`; `On` requires
    /// the classifier to flip and hard-errors otherwise; `Dual` is
    /// deferred. See `docs/design-async-phase-c7-cli-flag.md`.
    pub async_abi: AsyncAbi,
```

Unit test (append to `mod tests` at L917):

```rust
#[test]
fn async_abi_parse_roundtrip() {
    for &(s, want) in &[
        ("off",  AsyncAbi::Off),
        ("on",   AsyncAbi::On),
        ("dual", AsyncAbi::Dual),
    ] {
        assert_eq!(AsyncAbi::parse(s).unwrap(), want);
        assert_eq!(want.as_str(), s);
    }
    assert!(AsyncAbi::parse("legacy").is_err(),
        "reserved parent-doc token must not accidentally parse");
    assert_eq!(AsyncAbi::default(), AsyncAbi::Off);
}
```

Library re-export at `src/lib.rs:19`:

```rust
pub use emit::{AsyncAbi, AsyncFallback, AsyncImports, EmitOptions, Role};
```

**cargo check:** green — enum is additive; `#[non_exhaustive]` at `src/emit/mod.rs:143` makes the field-add backward-compatible for struct-update-syntax callers (verified: `tests/prepare_asyncify.rs:38` uses `EmitOptions::default()` + `.async_fallback = ...` mutation pattern; `tests/asyncify.rs:48` etc. same).

**cargo test:** the new `async_abi_parse_roundtrip` passes. Every existing test stays green because `AsyncAbi::default() = Off` is a semantic no-op (Deviation §3 keeps the emit-site gates on the pre-existing `async_surface_seen` alone).

**Commit subject:** `feat(async-c7): Step 1 — AsyncAbi enum + EmitOptions.async_abi field`

### Step 2 — CLI flag wiring (`--async-abi` on `LegacyArgs` + `Transpile`)

**Files:** `src/main.rs` — anchors A6, A7, A8, A9, A10, A11, A12.

**LoC estimate:** ~85 lines Rust total across the four insertions (2 arg-struct fields with docstrings ~30 + ~20 lines; 3 wire-through insertions ~5 lines each; docstring reword ~2 lines).

**Anchor A7 — `LegacyArgs` field insertion (post-L100, before L109 `--typed-client`)**:

```rust
/// Emitter-side switch for the Phase C P3 canonical-async ABI
/// scaffolding (`_bridgeEndpoint`, `_makeScheduler`,
/// `_lookupScheduler`, `JS_P3_WAITABLES`, `JS_P3_SCHEDULER`).
///
///   `off`  (default) — Emit scaffolding when the WIT's async
///                      surface (`async func`, `future<T>`,
///                      `stream<T>`) triggers `Ctx::async_surface_seen`
///                      (the C1-established classifier). Byte-
///                      compatible with every pre-C7 fixture.
///   `on`   — Require the WIT to have an async surface; hard-error
///            at emit time if none. CI guard for downstream repos
///            that expect every generated `.mjs` to be P3-shape.
///   `dual` — (deferred) Would ship both a WIT-driven and a
///            force-on emission side by side. Currently hard-errors
///            with a pointer to the follow-up task; see
///            `docs/design-async-phase-c7-cli-flag.md` §Deviation 5.
///
/// Orthogonal to `--async-fallback` (which picks JSPI vs Asyncify
/// vs two-blob backends for `--async-imports`). See
/// `docs/design-async-phase-c.md` §CLI surface for the full
/// four-mode roadmap that C7 lands the three-mode initial cut of.
#[arg(long = "async-abi", default_value = "off")]
async_abi: String,
```

**Anchor A8 — `Transpile` subcommand field insertion (post-L191)**:

```rust
/// Emitter-side P3 scaffolding switch. See the same-named flag on
/// the `generate` verb for the full mode description.
#[arg(long = "async-abi", default_value = "off")]
async_abi: String,
```

**Anchor A9 — `--async-imports` docstring reword (append to L75)**:

```rust
/// ...pointing at `--async-fallback=asyncify` as the fix.
/// See `docs/design-async-phase-b.md`.
///
/// Orthogonal to `--async-abi`, which governs `async func` (P3)
/// emission. See `docs/design-async-phase-c.md`.
```

**Anchor A10 — `Command::Transpile` match arm at L245-250**:

```rust
Some(Command::Transpile {
    component,
    out,
    async_imports,
    async_fallback,
    async_abi,
}) => run_transpile(&component, &out, &async_imports, &async_fallback, &async_abi),
```

**Anchor A11 — `run_transpile` signature + body (L299-327)**:

```rust
fn run_transpile(
    component: &std::path::Path,
    out: &std::path::Path,
    async_imports: &[String],
    async_fallback: &str,
    async_abi: &str,
) -> Result<()> {
    let bytes = fs::read(component)
        .with_context(|| format!("failed to read component: {}", component.display()))?;
    let async_imports = AsyncImports::from_specs(async_imports.iter())
        .context("failed to parse --async-imports")?;
    let async_fallback = AsyncFallback::parse(async_fallback)
        .context("failed to parse --async-fallback")?;
    let async_abi = AsyncAbi::parse(async_abi)
        .context("failed to parse --async-abi")?;
    warn_if_fallback_unimplemented("transpile", None, async_fallback, async_imports.is_empty());
    let mut options = EmitOptions::default();
    options.async_imports = async_imports;
    options.async_fallback = async_fallback;
    options.async_abi = async_abi;
    options.auto_alias_wasi = false;
    let js = transpile_component_with_options(&bytes, options)
        .with_context(|| format!("transpile failed for: {}", component.display()))?;
    fs::write(out, js.as_bytes())?;
    eprintln!("wrote {}", out.display());
    Ok(())
}
```

**Anchor A12 — `run_generate` (L329-432)**: mirror A11 — parse `AsyncAbi::parse(&args.async_abi)?` next to L364, assign `options.async_abi = ...` next to L400.

**cargo check:** green — clap derives handle the new field; every downstream call site is updated in the same commit.

**cargo test:** every pre-existing CLI test stays green; no new CLI-integration tests in this step (Step 5 lands library-level Layer-1 tests that are stronger than shelling-out `cargo run -- --async-abi=on`).

**Commit subject:** `feat(async-c7): Step 2 — --async-abi CLI flag on LegacyArgs + Transpile`

### Step 3 — Fail-loud UX inside `Ctx::build_with`

**File:** `src/emit/mod.rs` — anchor A4.

**LoC estimate:** ~30 lines Rust (two-branch match + error messages + brief doc-comment).

**Anchor A4 — insert between L411 (end of `async_surface_seen` classifier) and L413 (`let resources = collect_resources(...)`)**:

```rust
        // Phase C C7 — `--async-abi=on` fail-loud. The classifier
        // above computed `async_surface_seen` from the WIT alone; this
        // branch upgrades a false to a hard error when the caller
        // explicitly opted into P3-required emission. Mirrors the
        // parent design's "Error at emit: `--async-abi=p3 requires an
        // async surface; WIT has none`" verbatim except for the mode
        // name (C7 ships `off|on|dual` per task #31 — see
        // docs/design-async-phase-c7-cli-flag.md §Deviation 1). Lives
        // in Ctx::build_with (not run_generate / run_transpile) so
        // library-API callers of generate_with_options /
        // transpile_component_with_options also get the guard.
        //
        // `Dual` is reserved for a follow-up task and fail-louds
        // unconditionally at this site — see §Deviation 5.
        let world_name = &resolve.worlds[world].name;
        match options.async_abi {
            AsyncAbi::Off => {}
            AsyncAbi::On if !async_surface_seen => {
                return Err(anyhow!(
                    "--async-abi=on requires an async surface; world `{world_name}` has no \
                     `async func` boundary and no reachable `future<T>` / `stream<T>` typedef. \
                     Drop the flag to fall back to WIT-driven detection (`--async-abi=off`, \
                     the default), or add an async surface to the WIT."
                ));
            }
            AsyncAbi::On => {}
            AsyncAbi::Dual => {
                return Err(anyhow!(
                    "--async-abi=dual is deferred to a follow-up task \
                     (see docs/design-async-phase-c7-cli-flag.md §Deviation 5 and \
                     docs/design-async-phase-c.md §CLI surface); the emitter cannot \
                     yet produce both a WIT-driven and a force-on emission side by \
                     side. Use --async-abi=off or --async-abi=on."
                ));
            }
        }
```

Note: `resolve.worlds[world].name` — the `world: WorldId` param passed into `Ctx::build_with` at L295. Verified reachable — `world_ref()` at L440 already dereferences the same map.

**cargo check:** green.

**cargo test:** every pre-existing test uses `EmitOptions::default()` = `AsyncAbi::Off`, so the new `match` falls through to the no-op arm. Zero drift.

**Commit subject:** `feat(async-c7): Step 3 — Ctx::build_with fail-loud on --async-abi=on/dual mismatch`

### Step 4 — README.md + design-doc cross-references

**Files:** `README.md`, `docs/design-async.md` (parent-doc cross-ref, one-line append per Follow-up §13 — but held out of this commit if the parent-doc drift is deferred; see Deviation §1).

**LoC estimate:** ~15 lines Markdown (README section; the parent-doc touch is Follow-up §13 not landed here).

**Anchor A15 — README.md, insert after the existing `--async-fallback=asyncify` section at L157-168** (verify via `rg -n 'async-fallback=asyncify' README.md`):

````markdown
### `--async-abi` (Phase C C7)

Force the emitter's P3 canonical-async scaffolding decision:

```
--async-abi=off   # (default) WIT-driven — scaffolding emits iff the WIT has an
                  # `async func` / `future<T>` / `stream<T>` surface. Byte-
                  # compatible with every pre-C7 output.
--async-abi=on    # Require an async surface; hard-error at emit if none.
--async-abi=dual  # (deferred stretch goal) fail-louds today; see the
                  # design doc's Deviation §5 for the follow-up task.
```

Orthogonal to `--async-fallback`. See `docs/design-async-phase-c.md`
§"CLI surface" and `docs/design-async-phase-c7-cli-flag.md`.
````

**cargo check:** green — no Rust change.

**Commit subject:** `docs(async-c7): Step 4 — README section for --async-abi`

### Step 5 — Layer-1 tests (`p3_c7_*` block)

**File:** `src/emit/mod.rs` — anchor A14.

**LoC estimate:** ~90 lines Rust across three tests.

**Anchor A14 — insert after L2120 (final `}` of C6d's `p3_c6d_composed_async_fixture_45_snapshot_emits_bridge_site`) and before the mod's closing `}` at L2121**:

```rust
// ── Emitted-body inspection: Phase C C7 CLI --async-abi flag.
// Load-bearing for docs/design-async-phase-c7-cli-flag.md §Steps 1-3.
// Uses EmitOptions programmatically (mirrors tests/asyncify.rs
// pattern at L48) — the CLI parse layer is unit-tested separately
// via `async_abi_parse_roundtrip` in this same test module.

const P3_C7_SYNC_ONLY_WIT: &str = r#"
    package local:demo;
    world w { export log: func(msg: string); }
"#;

const P3_C7_ASYNC_WIT: &str = r#"
    package local:demo;
    world w { export do-work: async func() -> future<u32>; }
"#;

#[test]
fn p3_c7_async_abi_off_default_matches_pre_c6d_behavior() {
    // Explicit AsyncAbi::Off must produce the same emission as the
    // C6d-blessed default. Cross-check: emit sync-only fixture 03
    // shape with default options and with AsyncAbi::Off explicitly;
    // the two must be byte-identical.
    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str(std::path::Path::new("t.wit"), P3_C7_SYNC_ONLY_WIT)
        .expect("parse WIT");
    let world = resolve.packages[pkg].worlds.values().next().copied().unwrap();

    let js_default = crate::emit::js::emit_with_options(
        &resolve, world, Role::Consumer, EmitOptions::default()
    ).expect("default emit");

    let mut opts = EmitOptions::default();
    opts.async_abi = AsyncAbi::Off;
    let js_explicit_off = crate::emit::js::emit_with_options(
        &resolve, world, Role::Consumer, opts
    ).expect("explicit-off emit");

    assert_eq!(
        js_default, js_explicit_off,
        "AsyncAbi::Off must be byte-identical to EmitOptions::default() — \
         any drift means Step 3's fail-loud leaked into the default path."
    );
    // Positive fence: no P3 scaffolding in the sync-only output.
    for needle in ["_bridgeEndpoint", "_makeScheduler", "_lookupScheduler",
                   "JS_P3_WAITABLES", "JS_P3_SCHEDULER"] {
        assert!(!js_default.contains(needle),
            "sync-only fixture must not contain `{needle}` under --async-abi=off");
    }
}

#[test]
fn p3_c7_async_abi_on_fails_loud_on_sync_only_world() {
    // Per §Deviation 2 + §Anchors A4: `On` on a sync-only WIT must
    // hard-error at Ctx::build_with, NOT silently emit scaffolding
    // (fence #2) and NOT succeed with an empty scheduler.
    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str(std::path::Path::new("t.wit"), P3_C7_SYNC_ONLY_WIT)
        .expect("parse WIT");
    let world = resolve.packages[pkg].worlds.values().next().copied().unwrap();

    let mut opts = EmitOptions::default();
    opts.async_abi = AsyncAbi::On;

    let err = crate::emit::js::emit_with_options(
        &resolve, world, Role::Consumer, opts
    ).expect_err("AsyncAbi::On on sync-only world must bail");

    let msg = format!("{err:#}");
    assert!(msg.contains("--async-abi=on requires an async surface"),
        "expected mode-name error prefix, got: {msg}");
    assert!(msg.contains("`w`"),
        "expected world-name interpolation, got: {msg}");
    assert!(msg.contains("--async-abi=off"),
        "error must point at the escape hatch, got: {msg}");
}

#[test]
fn p3_c7_async_abi_on_ok_when_async_surface_seen() {
    // Positive-path counterpart to the fail-loud test: `On` on a WIT
    // that DOES flip `async_surface_seen` must succeed with the same
    // bytes as the `Off` emission (fence #5).
    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve
        .push_str(std::path::Path::new("t.wit"), P3_C7_ASYNC_WIT)
        .expect("parse WIT");
    let world = resolve.packages[pkg].worlds.values().next().copied().unwrap();

    let mut opts_off = EmitOptions::default();
    opts_off.async_abi = AsyncAbi::Off;
    let js_off = crate::emit::js::emit_with_options(
        &resolve, world, Role::Consumer, opts_off
    ).expect("off emit on async WIT");

    let mut opts_on = EmitOptions::default();
    opts_on.async_abi = AsyncAbi::On;
    let js_on = crate::emit::js::emit_with_options(
        &resolve, world, Role::Consumer, opts_on
    ).expect("on emit on async WIT");

    assert_eq!(js_off, js_on,
        "AsyncAbi::On and AsyncAbi::Off must produce identical bytes when \
         async_surface_seen is already true — the flag is a guard, not a \
         switch that adds bytes.");
    assert!(js_on.contains("JS_P3_WAITABLES") || js_on.contains("_bridgeEndpoint"),
        "expected P3 scaffolding in the async WIT emission");
}

#[test]
fn p3_c7_async_abi_dual_fails_loud_unconditionally() {
    // Per Deviation §5: Dual ships as a fail-loud stub with a message
    // pointing at the follow-up task. Test both a sync-only and an
    // async WIT to prove the branch is order-independent of
    // async_surface_seen.
    for wit in [P3_C7_SYNC_ONLY_WIT, P3_C7_ASYNC_WIT] {
        let mut resolve = wit_parser::Resolve::default();
        let pkg = resolve.push_str(std::path::Path::new("t.wit"), wit).unwrap();
        let world = resolve.packages[pkg].worlds.values().next().copied().unwrap();

        let mut opts = EmitOptions::default();
        opts.async_abi = AsyncAbi::Dual;
        let err = crate::emit::js::emit_with_options(
            &resolve, world, Role::Consumer, opts
        ).expect_err("Dual must fail-loud");
        let msg = format!("{err:#}");
        assert!(msg.contains("--async-abi=dual is deferred"),
            "expected deferred-follow-up message, got: {msg}");
    }
}
```

**cargo check:** green.

**cargo test:** four new tests pass. `cargo test --test snapshots` (no `BLESS`) stays green with ZERO fixture diffs — this is the §"Snapshot drift matrix" invariant.

**Commit subject:** `test(async-c7): Step 5 — Layer-1 p3_c7_* shape tests`

## 7. Snapshot drift matrix (CRITICAL for C7)

C7's central invariant: **when the `--async-abi` flag is absent from the CLI (or `AsyncAbi::Off` is set programmatically), EVERY fixture in `tests/expected/` must be byte-identical to the pre-C7 blessed output.**

| Fixture family | Count | Expected drift under `AsyncAbi::Off` (default) | Reason | Verifying test |
|---|---|---|---|---|
| Sync-only Consumer (`03-*`, `05-*` … `39-*`, `50-*`, `60-*`) | ~15 | **ZERO** | `async_surface_seen = false`; every emit-site gate short-circuits at L87-98 of `emit/js.rs` and L331-343 of `emit/transpile.rs`. C7 adds no code path that fires when `AsyncAbi::Off && !async_surface_seen`. | `cargo test --test snapshots` (no BLESS) |
| Sync-only Implementer (`70-*`, `71-*`, `72-*`) | 3 | **ZERO** | Same gate at `emit/js.rs:1267`. | `cargo test --test snapshots impl_*` |
| Sync-only runtime-guest (`rg_*` — `03/05/06/07/08/09/10/12/14/20/21/22/23/30/31/32/33/34/35/80/81`) | 21 | **ZERO** | Runtime-guest role has no P3 substrate (`emit::runtime_guest` never inlines `JS_P3_WAITABLES` / `JS_P3_SCHEDULER`; the byte-frame codec is orthogonal). C7 does not touch `emit::runtime_guest`. | `cargo test --test snapshots rg_*` |
| Async Consumer (`40-*`, `41-*`, `42-*`, `43-*`, `44-*`) | 5 | **ZERO** | `async_surface_seen = true`; scheduler substrate emits identically under `AsyncAbi::Off` (default) and `AsyncAbi::On` per Layer-1 test `p3_c7_async_abi_on_ok_when_async_surface_seen`. C7 adds no bytes. | `cargo test --test snapshots future_scalar stream_bytes stream_record async_cancel error_context` |
| Async transpile (`45-*`) | 1 | **ZERO** | Same as above; the fixture-45 blessed snapshot at `tests/expected/45-composed-async/root.mjs` includes the full C6d substrate but no C7-added bytes. | `cargo test --test snapshots composed_async` |
| Transpile-role real components (`60-*`, `61-*`, `62-*`, `63-*`) | 4 | **ZERO** | All four are sync-only via `wasm_wit_pkg_*` at `tests/snapshots.rs:115-118`; `async_surface_seen = false`; no P3 substrate emitted pre- or post-C7. | `cargo test --test snapshots wasm_*` |
| INCLUDE-family (`50-*`, `51-*`, `52-*`, `53-*`) | 4 | **ZERO** | Sync-only WIT-`include` fixtures; classifier stays false. | `cargo test --test snapshots include_*` |
| `.d.ts` fixture files (every world's `*.d.ts`) | ~35 | **ZERO** | `emit::ts` never reads `options.async_abi`; typescript emission is not touched by C7. | `cargo test --test snapshots` (any TS drift would surface here) |

**Cumulative rebless count at C7 landing: 0 fixtures.**

Adversarial check: if ANY fixture drifts under `cargo test --test snapshots` after C7 Step 3 lands, the implementer has (a) mis-placed the fail-loud check inside a code path that runs for `AsyncAbi::Off`, (b) accidentally toggled a `ctx.async_surface_seen` gate to also key on `options.async_abi`, or (c) added bytes to an unconditionally-emitted string constant. Fence #4 mandates: STOP the commit, revert Step 3, and re-diagnose.

## 8. Layer-1 test list (assertion strategy)

Each test's non-vacuous refutation strategy:

1. **`async_abi_parse_roundtrip`** (Step 1 unit test) — Non-vacuous. A naive `impl Display for AsyncAbi` that stringified via `Debug` (yielding `"Off"` capitalized) would pass `parse("off") -> Off` but fail `Off.as_str() == "off"`. Also refutes the temptation to accept `"legacy"` for parent-doc-parity reasons (the assertion `AsyncAbi::parse("legacy").is_err()` locks the three-value scope).

2. **`p3_c7_async_abi_off_default_matches_pre_c6d_behavior`** (Step 5) — Non-vacuous. A regression where Step 3's fail-loud branch fires under `AsyncAbi::Off` on a sync world (e.g. a mis-transcribed `!async_surface_seen` guard collapsing the two arms) would cause `js_default` to error and this test to panic. Also refutes the negative — that `AsyncAbi::Off` accidentally injects P3 scaffolding bytes.

3. **`p3_c7_async_abi_on_fails_loud_on_sync_only_world`** (Step 5) — Non-vacuous. A regression that lets `AsyncAbi::On + !async_surface_seen` succeed silently (Step 3 misplaced outside `Ctx::build_with`, or the `match` arm order reversed) fails the `expect_err`. The three positive-substring assertions (`"--async-abi=on requires"`, world-name interpolation, escape-hatch pointer) refute a message that fires-but-is-misleading — e.g. `panic!("todo")` would raise but not contain any of the three needles.

4. **`p3_c7_async_abi_on_ok_when_async_surface_seen`** (Step 5) — Non-vacuous. Locks the invariant "`On` is a guard, not a switch". A regression where `AsyncAbi::On` toggled an emit-side gate (fence #2 violation) would produce a longer `js_on` than `js_off` and the `assert_eq!` would fail. The `contains("JS_P3_WAITABLES") || contains("_bridgeEndpoint")` fallback protects against a false-positive equal-empty-strings pass.

5. **`p3_c7_async_abi_dual_fails_loud_unconditionally`** (Step 5) — Non-vacuous. Runs against both sync-only AND async WITs to prove the `Dual` fail-loud is ordering-independent of the `async_surface_seen` classifier. A regression where `Dual`'s fail-loud only fires on sync worlds (misplaced inside the `match arms above the classifier's evaluation) would pass the sync-WIT iteration and fail the async-WIT iteration.

## 9. Explicit non-goals

C7 does NOT:

- Extend the walker to detect additional async-intrinsic categories beyond what `Ctx::async_surface_seen` already covers. **That is C6e's scope** (Task #30, branch `phase-c-c6e`). See MERGE-ORDER note §11.
- Add wasmtime round-trip coverage for any C7 flag combination. **That is C8's scope** (fixture 45 + downstream round-trip harness).
- Ship `AsyncAbi::Dual`'s real semantics (two-blob side-by-side WIT-driven + force-on emission). Deferred per Deviation §5.
- Wire the parent-doc four-mode `--async-abi={auto|p3|none|legacy}` semantics. C7 lands the three-mode task-text scope; reconciliation with the parent doc is documented as a Follow-up §13.
- Rebless ANY fixture. Cumulative rebless count: 0. Every fixture stays byte-identical (see §7).
- Extend `warn_if_fallback_unimplemented` to cover `--async-abi`. Fail-loud lives in `Ctx::build_with` per Deviation §2.
- Rename the C5a preamble banner `// p3: async surface detected (--async-abi={auto|p3})` to reflect the C7 tokens. Fence #10.
- Touch `.d.ts` emission, `emit::ts`, `emit::runtime_guest`, `emit::typed_client`, `emit::async_imports`, or `emit::asyncify`. Every file listed lives outside C7's scope.
- Touch the `--async-imports` docstring beyond the one-sentence append in Anchor A9.
- Change any `AsyncFallback` variant name, `parse` shape, `impl` methods, or field placement. Fence #3.
- Add a `should_emit_p3_scaffolding` helper on `EmitOptions`. Deviation §3.

## 10. Verification plan (Verify agent adversarial checklist)

The Verify agent should probe each concern below and refute the design if any fails:

1. **`AsyncAbi::Off` is source-compatible with existing struct-update-syntax callers.** Verify `tests/asyncify.rs:48` (`opts.async_fallback = fallback;`), `tests/prepare_asyncify.rs:38-101` (`opts.async_fallback = AsyncFallback::Asyncify;`), and every `EmitOptions::default()` call site in the tree continues to compile without touching the C7 field. Refutation: a regression that changed the field order or removed `#[non_exhaustive]` would break at least one downstream `..Default::default()` pattern.

2. **Fail-loud message contents.** `p3_c7_async_abi_on_fails_loud_on_sync_only_world` asserts three substrings but does NOT assert the exact message. If the message drifts to (e.g.) `"async abi on requires..."` (dropped the `--` prefix, dropped the `=`), the CLI-user-friendliness regresses. Verify by inspecting `src/emit/mod.rs:412`-adjacent post-Step-3.

3. **`AsyncAbi::Dual` fail-loud does NOT accidentally short-circuit `async_surface_seen` classifier work.** The classifier computation (L371-411) runs BEFORE the C7 match at the new L412; the match must not return early before that work completes. Refutation: a regression that moved the match to L370 (before the classifier) would still pass the test but skip the walker's own bail (`validate_no_future_stream_in_aggregates` at L343-353) for Dual invocations — a fence violation.

4. **`--async-abi` help text mentions all three modes AND references the design doc.** Manual invocation: `cargo run -- --help | rg 'async-abi'` must print entries containing `off`, `on`, `dual`, and `docs/design-async-phase-c.md`. Same for the transpile subcommand help.

5. **CLI parse error for unknown mode has a clear message.** Invocation: `cargo run -- --async-abi=legacy sync.wit -o /tmp/out` must fail with `"unknown --async-abi \`legacy\` (expected \`off\`, \`on\`, or \`dual\`)"`. Refutation: silent acceptance of `"legacy"` (mistakenly extending `parse`) would let the CLI succeed with a semantically-wrong emission.

6. **Fence #4 tripwire.** Run `cargo test --test snapshots` post-Step-5 (unmodified default flag path); confirm zero fixture drift. Any drift = STOP + revert Step 3 candidate.

7. **`AsyncAbi::On` on fixture 45's WIT (`world root` with async surface) succeeds.** Not covered by the Layer-1 tests (which use synthetic WITs); verify manually or add a Snapshot-adjacent smoke test: `let opts = EmitOptions { async_abi: AsyncAbi::On, .. Default::default() };` on fixture 45's WIT succeeds and produces the same bytes as `Default::default()`.

8. **Library re-export at `src/lib.rs:19` is present.** Refutation: a downstream crate that does `use wit_js_bindgen::AsyncAbi;` must compile. Cover via a `cargo doc` check — the C7 `AsyncAbi` docstring must appear in the crate docs.

9. **No `.wasm` regeneration.** `git diff tests/fixtures/wasm/` post-C7 must be empty. Fence #4 spans binary fixtures too.

10. **CLI arg fields have the same clap attribute shape as `--async-fallback`.** Verify by `rg -nA1 'long = "async-(fallback|abi)"' src/main.rs`: both flags carry `default_value = "..."`; neither carries `value_delimiter`; both are `String`-typed (parsed to enum in the runner). Symmetry breaks (e.g. `AsyncAbi` as `Vec<String>`) surface here.

11. **`EmitOptions::default().async_abi == AsyncAbi::Off`.** Refutation: a regression where the derived `Default` picks the first-declared variant AND the enum ordering flips (e.g. `pub enum AsyncAbi { On, Off, Dual }`) would silently break the default. The `#[default]` attribute on `Off` in Step 1 code sketch locks this.

## 11. MERGE-ORDER note

C7 is designed to land independently of sibling sub-arc C6e (Task #30, branch `phase-c-c6e`). Both branch off the same `main @ c1a65e8` baseline.

- **If C6e lands first:** C7 rebases onto the new tip. C6e's changes are expected to enhance the walker's async-intrinsic detection (per Task #30 hints). C7 does NOT read any C6e-added `Ctx` field; the fail-loud reads only `async_surface_seen` — a C1-established boolean that neither C6e nor C7 mutates. If C6e widens `async_surface_seen`'s trigger set (adds a third or fourth condition), C7's fail-loud continues to work — the invariant "false ⇒ error on `On`" holds regardless of the classifier's input signals. Expected merge conflict scope: possibly `src/emit/mod.rs` near L266 (both branches may touch the `Ctx` struct doc-comment) and near L432 (both may touch the `Ok(Ctx { ... })` construction if C6e adds a field); both are trivial three-way merges.

- **If C7 lands first:** C6e rebases onto the new tip. C6e's walker changes should apply cleanly since C7 makes NO walker changes and adds NO fields to `Ctx`. C7's new `AsyncAbi` enum + `EmitOptions.async_abi` field are additive; C6e never reads them (per §Non-goals #1). Expected merge conflict scope: none in the walker path; possibly `src/emit/mod.rs:412`-adjacent (both branches insert code near the classifier's end).

- **What C7 needs from C6e (nothing):** C7 explicitly does not depend on any C6e-added feature. If C6e delivers a `walker_saw_async_intrinsic: bool` that would be a NATURAL second fail-loud trigger for `AsyncAbi::On`, C7 does not add it — that composition is a follow-up (name it "C7.1-walker-integration" if scheduled).

- **What C7 gives C6e (nothing):** C6e's walker changes are behavioural on the classifier's input side; C7's fail-loud is a policy check on the classifier's output. The two axes do not intersect at the code-diff level.

Merge-order-agnostic invariant: whichever branch lands second, `cargo test --test snapshots` (no BLESS) MUST return green with zero fixture drift. Any drift indicates one of the two branches inadvertently coupled to the other — a fence-#4 or fence-#8 violation.

## 12. Task closeout — Task #31 completion note

When the C7 PR lands on main, write to Task #31's completion note:

```
Phase C C7 LANDED.

Deliverables:
- AsyncAbi enum (src/emit/mod.rs) parallel to AsyncFallback; three
  variants Off (default) / On / Dual; parse + as_str + Display +
  library re-export at src/lib.rs.
- --async-abi CLI flag on LegacyArgs + Transpile subcommand
  (src/main.rs); parsed and threaded through EmitOptions.async_abi;
  --async-imports docstring reworded per parent-doc §Help text change.
- Ctx::build_with fail-loud on AsyncAbi::On + !async_surface_seen
  (src/emit/mod.rs:412); AsyncAbi::Dual fail-louds with follow-up
  pointer.
- README.md section for --async-abi.

Layer-1 tests added: 4 (p3_c7_async_abi_off_default_matches_pre_c6d_
behavior + p3_c7_async_abi_on_fails_loud_on_sync_only_world +
p3_c7_async_abi_on_ok_when_async_surface_seen +
p3_c7_async_abi_dual_fails_loud_unconditionally) + 1 unit test
(async_abi_parse_roundtrip).

Fences held:
- Zero fixture rebless (all 41 fixtures byte-identical under the
  default flag).
- ctx.async_surface_seen classifier unchanged.
- Every emit-site gate on async_surface_seen unchanged.
- AsyncFallback enum unchanged.
- --async-imports semantics unchanged (only docstring reword).

Deviations from parent design-async-phase-c.md §CLI surface:
- Three-mode {off|on|dual} instead of four-mode {auto|p3|none|legacy}
  per task #31 scope.
- Dual fail-louds; real semantics deferred to a follow-up task.
- Parent-doc four-mode section unchanged (Follow-up).

Follow-ups (out of scope for C7):
- C7.1: reconcile parent-doc §CLI surface to the shipped three-mode
  flag naming, OR extend the shipped flag to the four-mode superset.
- C7-Dual: implement AsyncAbi::Dual side-by-side emission.
- C8: wasmtime round-trip harness; --async-abi combinations exercised
  end-to-end against wasmtime 46.
- C7.2 (if C6e enables it): thread C6e's walker signal into the
  AsyncAbi::On fail-loud as a second trigger.
- Rename src/emit/js.rs:52 preamble banner `--async-abi={auto|p3}`
  → `--async-abi={off|on}` (fixture 40-45 drift; batch with a
  planned bless).

Test tally target after C7:
- Default: prior + 5 (4 Layer-1 + 1 unit).
- Snapshots: 41 → 41 (no rebless, no new fixture; C7 is CLI-and-guard
  only).
```

## 13. Follow-up (out of scope for C7)

- **C7.1 — parent-doc reconciliation.** The parent `docs/design-async-phase-c.md` §CLI surface (L1943-2075) still describes the four-mode `{auto|p3|none|legacy}` flag. Either update the parent doc to the shipped `{off|on|dual}` tokens, OR ship the missing three modes (`auto`, `none`, `legacy`) as follow-up sub-arcs. C7 lands the three-mode minimum-viable CLI; the four-mode superset is planned for post-C8.
- **C7.2 — walker integration with C6e.** If C6e adds a walker-side "saw an async intrinsic" signal on `Ctx`, extend `AsyncAbi::On`'s fail-loud to also succeed when the walker flipped that signal (a "loose async surface" that the WIT-parser classifier misses — e.g. a `canon future.new` in a nested component whose WIT world does not itself expose `future<T>`). Requires C6e to have landed.
- **C7-Dual — real `AsyncAbi::Dual` semantics.** Ship a real dual-blob emit that produces both a WIT-driven (`Off`-shape) and a force-on (`On`-shape) `.mjs` for the same input, side-by-side, plus a pre-consume picker. Naturally lives on top of the transpile role (like `AsyncFallback::Dual`'s two-blob shape at `src/emit/mod.rs:80`); a Consumer/Implementer role that would degrade to `On` semantics with a warning per `warn_if_fallback_unimplemented`'s pattern.
- **Rename C5a preamble banner** at `src/emit/js.rs:52` from `--async-abi={auto|p3}` to `--async-abi={off|on}`. Batches naturally with the next planned async-fixture rebless (probably C8's fixture-45 wasmtime coverage).
- **C8 — wasmtime round-trip harness.** Exercise `--async-abi=on` combinations end-to-end against wasmtime 46; fixture 45 becomes the seed.
- **C7.3 — flag-interaction table shipping.** The parent doc's nine-row interaction table between `--async-imports` and `--async-abi` (`docs/design-async-phase-c.md:2002-2012`) is not enforced at C7. Add a CLI-level pre-check that fires when `--async-imports foo` names a function that appears as `async func foo` in the WIT (the "collision" row). Naturally follow-up to walker changes in C6e.
