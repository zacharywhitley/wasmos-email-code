# Phase 5.5a Findings — Fold layout mapping (litert-wasm → cognition)

Inventory + placement strategy for folding `~/git/litert-wasm/` into
`~/git/cognition/`. **This lane proposes no moves.** It fixes the target
path for every artifact currently in litert-wasm root, flags name
collisions with existing cognition paths, guards peer WIP that fold
tooling must not step on, and orders the moves so downstream lanes
(5.5b build integration, 5.5c WIT/component surface) can proceed
against a stable target shape.

Compiled 2026-08-23 against litert-wasm `HEAD` (three phase-5.4 findings
docs on top of `main`) and cognition `HEAD = origin/main = b833a8d`
(post phase-5.1 XNNPACK compose + 5.3 wasmtime-AOT bench + M15 WebGPU
migration).

## Prior fold state

The runtime crates were **already lifted** — this is not a first fold.
Cognition's `crates/litert-runtime-native/Cargo.toml` (Phase-4 lift)
records:

> Sourced from the tegmentum-owned litert-wasm repo … Phase 4 lifted
> this crate into cognition; the litert-wasm copy stays alongside its
> bench harness for phase-development reference … drift MUST stay
> bidirectional.

So the still-unfolded surface is: patches, scripts, cmake, `docs/PHASE_*`,
the wasm-side `litert-runtime-component` crate, the `litert-bench-native`
harness, the top-level `Cargo.toml` / `Cargo.lock` / `justfile` /
`.gitignore` / `README.md`, and the `wit/deps/` triple (already mirrored
in cognition — subsumed).

Bidirectional-drift crates (`litert-runtime-native`,
`inference-provider-litert`, `wasi-nn-litert-component`) need a
diff/reconcile pass, NOT a re-copy: cognition holds the canonical
version by policy, litert-wasm's copies are dev fixtures.

## Layout mapping table

Rows are litert-wasm paths (as of `HEAD`) → cognition disposition +
rationale. Disposition legend: **MOVE** = new to cognition, move
verbatim; **RENAME+MOVE** = move with path rename to fit convention;
**MERGE** = duplicate already in cognition, diff+reconcile (cognition
canonical); **SUBSUME** = already covered by cognition, delete
litert-wasm copy on fold; **DROP** = discard, obsoleted by cognition's
equivalent; **STAY** = peer repo continues (none in this fold — full
fold intent).

| litert-wasm path | Disposition | Cognition target | Rationale |
|---|---|---|---|
| `crates/litert-runtime-native/` | MERGE | `crates/litert-runtime-native/` | Cognition canonical (Phase-4 lift). Diff litert-wasm side for hunks cognition doesn't have; port forward; delete litert-wasm copy on fold. |
| `crates/inference-provider-litert/` | MERGE | `crates/inference-provider-litert/` | Cognition canonical. litert-wasm has extra `wit/` subdir (worth checking against cognition's world.wit satisfier before deletion). |
| `crates/wasi-nn-litert-component/` | MERGE | `crates/wasi-nn-litert-component/` | Cognition canonical (holds LITERT_DELEGATE env override at `src/lib.rs:435-443` per Phase-5.4b). Same reconcile discipline. |
| `crates/litert-runtime-component/` | MOVE | `crates/litert-runtime-component/` | Wasm-side runtime component (has `world.wit` + `wit/` + `build.rs` + `src/`). Parallels cognition's `crates/tvm-runtime-component/`. Phase-5.4b names this as the candidate mount for `litert-runtime-component-webgpu` world. Not present in cognition yet. |
| `crates/litert-bench-native/` | MOVE | `crates/litert-bench-native/` | Native bench harness (emits `BENCH:` line — same shape as cognition's `executorch-bench-native`, `ort-bench-native`, `inflect-bench-native`). Sibling slot open. |
| `patches/0001-tflite-c-cmakelists-litert-layout.patch` … `0010-pthreadpool-wasi-threads-real-impl.patch` (10 patches) | RENAME+MOVE | `patches/litert/0001-…patch` … `0010-…patch` | Cognition has no `patches/` dir today; introduce namespaced-by-provider (`patches/litert/`) so ExecuTorch and ORT future patches can coexist. Preserves `patches/README.md`'s `# X-Apply-In: <dep>` metadata routing verbatim. |
| `patches/README.md` | RENAME+MOVE | `patches/litert/README.md` | Same-directory sibling of the 10 patches. Documents the `git --git-dir=/dev/null apply` discipline; carries forward. |
| `scripts/build-tflite-c.sh` | RENAME+MOVE | `scripts/build-litert-tflite-c.sh` | Cognition's `scripts/` uses `{action}-{provider}-{lane}` naming (`bench-wasi-nn-litert-cpu.sh`, `compose-wasi-nn-litert-*.sh`). Rename inserts `litert-` disambiguator. |
| `scripts/build-wasi-sdk.sh` | RENAME+MOVE | `scripts/build-litert-wasi-sdk.sh` | Same rename rule. Content update needed (5.5b): patch-apply paths shift to `patches/litert/`, cmake toolchain paths shift to `cmake/litert/`. |
| `scripts/download-fixture.sh` | DROP → merge into `scripts/fetch-ci-models.sh` | (see rationale) | Cognition already has `scripts/fetch-ci-models.sh` as the single CI fixture entrypoint (fetches nomic-embed / e5 / yolov8n via `curl -fL --retry 3`). Add a `mobilenet_v2_1.0_224.tflite` clause (target `$MODELS_ROOT/mobilenet_v2/`) rather than carrying a second downloader script. Preserves the "one place to look for CI fixtures" invariant. |
| `cmake/CMakeLists.txt` | RENAME+MOVE | `cmake/litert/CMakeLists.txt` | Cognition has no `cmake/` dir. Namespace by provider (`cmake/litert/`) — same rationale as `patches/litert/`. |
| `cmake/wasi-sdk-toolchain.cmake` | RENAME+MOVE | `cmake/litert/wasi-sdk-toolchain.cmake` | Kept under `cmake/litert/` initially. **5.5b decision point:** if the ExecuTorch-wasm sibling (peer repo) needs the same wasi-sdk toolchain, hoist to `cmake/wasi-sdk-toolchain.cmake` (top-level shared) and leave a stub in `cmake/litert/` pointing at it. Deferred — no ExecuTorch consumer today. |
| `cmake/wasi-sdk-toolchain-threads.cmake` | RENAME+MOVE | `cmake/litert/wasi-sdk-toolchain-threads.cmake` | Same hoist-later rule (threaded variant used by patch 0010's `PTHREADPOOL_WASI_THREADS` path). |
| `docs/PHASE_1_FINDINGS.md` … `docs/PHASE_5_4C_FINDINGS.md` (14 files) | MOVE | `docs/litert-wasm-phases/PHASE_*_FINDINGS.md` | Cognition has 101 docs in `docs/` root; folding 14 flat siblings would drown provenance. Group under `docs/litert-wasm-phases/` sub-dir. New `docs/litert-wasm-phases/README.md` (one file) becomes the phase-history index (single link back to canonical crates, patches path, bench-line contract). |
| `wit/deps/host-litert-runtime/host-litert-runtime.wit` | SUBSUME | (already at) `wit-packages/host-litert-runtime/wit/litert-runtime.wit` + `wit/deps/host-litert-runtime/` | Cognition already carries the package in **both** conventions (source-of-truth in `wit-packages/`, composed-root mirror in `wit/deps/`) per its ExecuTorch/ORT/TVM/browser-webgpu discipline. Delete litert-wasm's copy on fold; verify byte-identity before delete (should be — Phase-4 lift moved this alongside `litert-runtime-native`). |
| `wit/deps/tegmentum-ai/*.wit` | SUBSUME | (already at) `wit/world.wit` + `wit/inference.wit` | The `tegmentum:ai` package is declared in cognition's `wit/world.wit` itself. litert-wasm's copy is a vendor pull for standalone build. Subsumed. |
| `wit/deps/wasi-nn/*.wit` | SUBSUME | (already at) `wit/deps/wasi-nn/` | Cognition mirror exists. Byte-identity check on fold. |
| `Cargo.toml` (workspace root) | DROP | (subsumed by) cognition's `Cargo.toml` | Cognition's `[workspace] members = ["crates/*"]` picks up the moved crates automatically. `[workspace.package]` values match. `[profile.wasm-release]` matches (both mirror wasmos root). Nothing to carry. |
| `Cargo.lock` | DROP | (subsumed by) cognition's `Cargo.lock` | Cognition Cargo.lock is authoritative; regenerated on next `cargo check --workspace` after fold. |
| `justfile` | DROP | (subsumed by) cognition Makefile + `scripts/` matrix | Cognition uses `Makefile` + shell-script matrix (see 45 `scripts/*.sh` entries). Convert litert-wasm justfile's `build`/`check`/`validate` recipes into a `crates/wasi-nn-litert-component/README.md` command block (per-crate build recipe) or into `Makefile` targets (`litert-wasi-nn-cpu`, etc.). No new `justfile` in cognition — one recipe runner. |
| `.gitignore` | DROP | (subsumed by) cognition `.gitignore` | The LiteRT-specific `examples/*/build/` + `*.tflite` lines are stale — no `examples/` dir populated in litert-wasm today. `target/`, `Cargo.lock` (workspace-root include), `bindings.rs` are all covered by cognition's `.gitignore`. |
| `README.md` (11 KB) | RENAME+MOVE (extracted) | `docs/litert-wasm-phases/README.md` (dev history) + potential §"LiteRT lane" block in cognition's `README.md` (short summary) | Preserve provenance in the phase-history sub-dir; add a paragraph to cognition's top-level README under the existing per-provider section pattern. Content extraction is a 5.5c task, not this lane's. |
| `target/` | DROP | (git-ignored) | Build cache; N/A. |

## Conflicts

| Path in litert-wasm | Path in cognition | Nature of collision | Resolution |
|---|---|---|---|
| `crates/litert-runtime-native/` | `crates/litert-runtime-native/` | Same crate, bidirectional-drift policy | MERGE — cognition canonical (per crate-comment declaration); diff litert-wasm side; port unique hunks; then delete litert-wasm copy. |
| `crates/inference-provider-litert/` | `crates/inference-provider-litert/` | Same crate; litert-wasm has extra `wit/` subdir | MERGE — audit `wit/` subdir contents against cognition's satisfier world; if it's a stub-local WIT for standalone build, drop; if it carries pinned surface cognition doesn't have, port. |
| `crates/wasi-nn-litert-component/` | `crates/wasi-nn-litert-component/` | Same crate; LITERT_DELEGATE env override lives in cognition side | MERGE — cognition canonical (env override at `src/lib.rs:435-443` is authoritative); port any litert-wasm-side hunks; delete. |
| `wit/deps/host-litert-runtime/` | `wit-packages/host-litert-runtime/` + `wit/deps/host-litert-runtime/` | Cognition splits vendor-source (`wit-packages/`) from composed-root mirror (`wit/deps/`); litert-wasm keeps only the mirror | SUBSUME — verify byte-identity of the WIT file, then drop litert-wasm's `wit/deps/host-litert-runtime/`. |
| `patches/` (10 patches + README) | (none — no `patches/` dir in cognition) | New top-level dir | Introduce as `patches/litert/` — namespaced-by-provider, leaves room for ExecuTorch / ORT future patches. **Not a hard collision — a convention-establishing decision.** |
| `cmake/` (CMakeLists.txt + 2 toolchain files) | (none — no `cmake/` dir in cognition) | New top-level dir | Introduce as `cmake/litert/`. Same namespace-by-provider rule. Hoist toolchain files to `cmake/wasi-sdk-toolchain*.cmake` (top-level) only when a second consumer needs them. |
| `justfile` | `Makefile` + `scripts/*.sh` matrix | Different recipe runners | DROP litert-wasm's justfile; recipes migrate into Makefile / per-crate READMEs. Prevents having two runners cognition-side. |
| `scripts/build-*.sh`, `scripts/download-fixture.sh` | `scripts/bench-wasi-nn-litert-*.sh`, `scripts/fetch-ci-models.sh`, etc. | Same directory, different naming conventions | RENAME the three litert-wasm scripts to `{action}-litert-{lane}` shape; fold `download-fixture.sh` into the existing `fetch-ci-models.sh` (see mapping row). |

## Peer-WIP guard

Fold tooling must not touch these paths (peer uncommitted work per
stored session discipline, verified against current `git status` output
in cognition):

- `crates/executorch-runtime-native/README.md` — peer Lane-2 f16 WIP, untracked
- `web/src/embed/` — peer Lane-2 WIP, untracked
- `web/src/embed-e5/` — peer Lane-2 WIP, untracked
- `web/public/runtime/gliner-reference_gliner.json` — untracked

None of these overlap the fold-target paths above (fold targets:
`crates/litert-*`, `patches/litert/`, `cmake/litert/`, `docs/litert-wasm-phases/`,
plus 3 renamed scripts under `scripts/`). Fold moves are peer-safe as
mapped.

Additional read-only guards (external repos — DO NOT modify per stored
discipline):

- `~/git/executorch-wasm/` — read-only reference for the WebGPU pathway frame (5.4c)
- `~/git/executorch/` — peer's uncommitted MLX scaffold on detached HEAD
- `~/git/LiteRT/` — read-only upstream (patches apply-and-revert per 0001-0010 discipline)

## Ordering

Moves have a partial order. Correct sequence for a single-pass fold:

1. **Foundation dirs** (no cross-crate refs; safe to introduce first)
   - Create `patches/litert/` and move all 11 files (10 patches + README) verbatim.
   - Create `cmake/litert/` and move 3 files verbatim.
   - Create `docs/litert-wasm-phases/` and move 14 findings + write new sub-README.

2. **WIT vendor mirror verification** (prerequisite for crate moves)
   - Byte-diff `wit/deps/host-litert-runtime/host-litert-runtime.wit` (litert-wasm) vs `wit-packages/host-litert-runtime/wit/litert-runtime.wit` (cognition). If identical, delete-in-place happens with the crate moves in step 5.
   - Same check for `wit/deps/wasi-nn/` and `wit/deps/tegmentum-ai/`.

3. **Script rename+move** (depends on step 1 paths being final)
   - Move `scripts/build-tflite-c.sh` → `scripts/build-litert-tflite-c.sh`, edit patch-apply and cmake-toolchain paths to point at `patches/litert/` and `cmake/litert/`.
   - Move `scripts/build-wasi-sdk.sh` → `scripts/build-litert-wasi-sdk.sh`, same edits.
   - Merge `scripts/download-fixture.sh` content into `scripts/fetch-ci-models.sh` as a new `mobilenet_v2_1.0_224.tflite` fetch clause; delete the standalone script.

4. **Duplicate-crate reconciliation** (before any new-crate move — new crates may transitively depend on the shared runtime crate; keep cognition consistent first)
   - Diff `crates/litert-runtime-native/` (litert-wasm) vs cognition. Port unique hunks INTO cognition; delete litert-wasm copy.
   - Same for `crates/inference-provider-litert/` (with extra `wit/`-subdir audit).
   - Same for `crates/wasi-nn-litert-component/` (LITERT_DELEGATE env override stays cognition-authoritative).

5. **New-crate moves** (depends on step 4 — new wasm-side crates transitively `use` the reconciled Layer-1 primitive WIT + import the reconciled `host:litert-runtime` package)
   - Move `crates/litert-runtime-component/` verbatim (parallels `crates/tvm-runtime-component/`).
   - Move `crates/litert-bench-native/` verbatim (parallels `crates/executorch-bench-native/`).

6. **Top-level cleanup**
   - Delete `Cargo.toml`, `Cargo.lock`, `justfile`, `.gitignore`, `README.md` (after content-extraction to `docs/litert-wasm-phases/README.md` and cognition top-level README paragraph).
   - Delete `target/` (git-ignored, but the physical dir gets removed as part of the fold clean-up).

7. **litert-wasm repo disposition**
   - Post-fold, litert-wasm root is empty except `.git/`. Options: archive as `~/git/archived/litert-wasm-<date>/` (preserves history for reference) or leave in place with a top-level `FOLDED_INTO_COGNITION.md` pointer. Recommendation: archive — matches the "canonical copy in cognition" invariant and prevents accidental future edits. **Decision deferred to 5.5c** (WIT/component-surface lane is the last to certify the fold is complete).

## What this lane deliberately did NOT do

- No script content edits (5.5b — path shifts inside `build-litert-wasi-sdk.sh`, patch-apply argument routing, cmake toolchain arg passing, Makefile target additions).
- No WIT world / satisfier wiring (5.5c — `crates/litert-runtime-component/world.wit` needs the browser:webgpu@0.8.0 import mirror per Phase-5.4b step 1, and cognition's world/composition wiring needs the `litert-runtime-component-webgpu` variant slot).
- No actual moves — the fold has not started. This lane produces the target layout; steps 1-7 above are the execution plan.
- No litert-wasm read-only conversion or archival — deferred until 5.5c confirms all surface migrated cleanly.

## Cross-refs

- Phase-5.4b findings — cognition-side seam readiness ([[phase_5_4b]]); confirms `browser:webgpu@0.8.0` mount for the wasm runtime component.
- Phase-4 lift (crate-comment provenance in cognition's `crates/litert-runtime-native/Cargo.toml`) — establishes bidirectional-drift policy the MERGE rows above operationalize.
- Patches README.md (`patches/README.md` in this repo) — `# X-Apply-In: <dep>` metadata routing survives verbatim under `patches/litert/`.
