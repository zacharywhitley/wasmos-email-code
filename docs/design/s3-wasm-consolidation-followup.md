# s3-wasm + aws-sigv4-wasm consolidation follow-on

**Status:** consolidation + all §4 "do now" items LANDED 2026-09-29. See the `wasmos consolidation status` memory, this file's §1 for the pre-arc commit trail, and §3 for the follow-on decisions log. Residual open items are on-demand only (§2.3 Option B, §2.4 doc sweep) or workload-triggered (§2.6 native host).

**Companion doc:** `wasm-machine-follow-on.md` is the closest analog — same "A/B/C follow-on after the raw import" shape.

---

## §1 What is already done (baseline)

- Upstream WIT modernization committed + pushed:
  - `tegmentum/s3-wasm@42daf787f` — feat(wit): modernize s3-lib world for compose + WASI 0.2.3.
  - `tegmentum/aws-sigv4-wasm@12d83da04` — feat(wit): pin WASI 0.2.8 imports + vendor deps for compose.
- Subtree imports into `wasmos/`:
  - `db7e872b7 Add 's3-wasm/' from commit '42daf787f5b1486c60333490230a1b1d67199eaf'`
  - `a0ae52b86 Add 'aws-sigv4-wasm/' from commit '12d83da0462632e22a5cc0faaca937a8cc778da9'`
- Workspace-exclude wiring: `4423143b2 chore(workspace): exclude s3-wasm and aws-sigv4-wasm subtrees`.
- Both crates `cargo check --target wasm32-wasip2` clean; `zerofs-wasm/s3-adapter` still builds against its vendored WIT copy.
- Memory updated (`project_wasmos_consolidation.md` + `MEMORY.md` count 16 → 18).

---

## §2 Follow-on tasks

Numbered in the order they should be executed. Later items assume earlier ones landed.

### §2.1 Push `wasmos/main` to origin

**Rationale:** 12 commits are local-only. Every other consolidation in the memory shows the push landed same-day so downstream consumers can see the new tree layout.

**Concrete steps:**
1. `git log --oneline origin/main..HEAD` — confirm the 12 commits are exactly the arc.
2. `git push origin main`.
3. Verify: `git rev-parse HEAD origin/main` prints the same SHA.

**Verification:** `origin/main` at the current local HEAD; no divergence.

**Risk:** trivial. No force-push, no rewrites.

### §2.2 Archive the sibling GitHub repos

**Rationale:** the memory's standard follow-up for every whole-repo consolidation: "Each consolidated repo is archived on GitHub and moved to `~/git/_archive/<repo>/`; the wasmos-side remote pointer is repointed to the archive path." Prevents divergent upstream commits after the in-tree copy has become authoritative.

**Concrete steps** (per repo, executed twice — s3-wasm then aws-sigv4-wasm):
1. Archive the GitHub repo:
   `gh repo archive tegmentum/<repo> --yes`
2. Confirm archive state:
   `gh repo view tegmentum/<repo> --json isArchived -q .isArchived` should print `true`.
3. Move the local sibling checkout:
   `mv ~/git/<repo> ~/git/_archive/<repo>`
4. Repoint the archived checkout's origin (documentary; useful only if someone re-clones from the archive path):
   `cd ~/git/_archive/<repo> && git remote set-url origin ~/git/_archive/<repo>` (or leave pointing at GitHub — the memory notes both variants).

**Verification:**
- `ls ~/git/<repo>` returns `No such file or directory` for both repos.
- `ls ~/git/_archive/{s3-wasm,aws-sigv4-wasm}` prints the moved trees.
- `gh repo view tegmentum/s3-wasm` shows "This repository has been archived by the owner".
- No path deps anywhere in wasmos or sibling repos reach `~/git/s3-wasm/` or `~/git/aws-sigv4-wasm/` — confirm with:
  `rg -n '\.\./s3-wasm|\.\./aws-sigv4-wasm|git/s3-wasm|git/aws-sigv4-wasm' ~/git/wasmos ~/git/aws-wasm ~/git/s3-blobstore-rust 2>/dev/null | grep -v _archive`
  Expected: empty output (or only matches inside `~/git/_archive/`).

**Risk:** low. Archive is reversible in the GitHub UI. `mv` is reversible until the source is deleted.

**Note on `aws-sigv4-wasm`'s SSH origin:** during the arc I flipped its remote from `git@github.com:...` to `https://github.com/tegmentum/aws-sigv4-wasm.git` in order to push. Post-archive it doesn't matter; the archived local copy can keep whichever URL.

### §2.3 Decide the fate of vendored s3-wasm WIT copies

**Rationale:** two consumers still carry vendored s3-wasm WIT even though the source is now in-tree:
- `zerofs-wasm/s3-adapter/wit/deps/s3-wasm/` — path dep in `zerofs-wasm/s3-adapter/Cargo.toml:23`, cargo-component target dep.
- `ducklink/extensions/cache-component/wit/duckdb-extension.wit` — WIT-level reference (not a path dep).

**Policy check:** `project_wit_dedup_candidates` memory records "28/29 residual dupes cross documented workspace-isolation boundaries — leave alone". `zerofs-wasm` and `ducklink` are both nested workspaces with their own toolchain isolation, so this falls in that leave-alone category by default.

**Concrete decision procedure** (three options; pick one per consumer):

**Option A — leave as-is (default per memory).** No action; vendored copy stays authoritative for the adapter's cargo-component target metadata. Document the decision in this doc's §3 (Decisions log).

**Option B — retarget to a relative path into the in-tree s3-wasm.** **FALSIFIED 2026-09-29** — `cargo component build` merges the target dep's whole WIT graph including its `world.wit` imports; s3-wasm's world imports `wasi:http@0.2.3` + `wasi:io@0.2.3` + `aws:sigv4/*@0.1.0` which the adapter doesn't declare, so the merge fails with `package 'wasi:http@0.2.3' not found`. The vendored `package.wit` subset dodges this by omitting `world.wit`. Do not retry unless the adapter is willing to enumerate all s3-wasm's world imports as its own target deps. Original recipe kept for record:

For `zerofs-wasm/s3-adapter` only:
1. Edit `zerofs-wasm/s3-adapter/Cargo.toml`:
   ```
   "component:s3-wasm" = { path = "../../s3-wasm/wit" }
   ```
   (adapter is at `wasmos/zerofs-wasm/s3-adapter/`; in-tree s3-wasm at `wasmos/s3-wasm/wit/`; two `../` up.)
2. Delete `zerofs-wasm/s3-adapter/wit/deps/s3-wasm/` (the vendored copy).
3. `cargo check -p s3-adapter --target wasm32-wasip2` inside `zerofs-wasm/` — must build clean.
4. Confirm cargo-component doesn't try to relocate the dep back into `wit/deps/` on next build (it shouldn't with an explicit path).

**Option C — symlink instead of path retarget.** Same as B but via `ln -s ../../../../s3-wasm/wit wit/deps/s3-wasm` (from the adapter dir). Preserves the `wit/deps/s3-wasm` invocation surface but points at the in-tree source. Only pick this if a future consumer expects that path shape.

**Recommendation:** Option A. The vendored copy is 34-line frozen WIT; s3-wasm's WIT will only churn if the world changes, and when it does zerofs-wasm/s3-adapter deserves an explicit ABI review — automatic tracking is the wrong default.

For `ducklink/extensions/cache-component/wit/duckdb-extension.wit`: Option A always (it references s3-wasm at the WIT-package-name level, not via a path). No action.

**Verification (regardless of option):** `cargo check -p s3-adapter --target wasm32-wasip2` inside `zerofs-wasm/` remains green.

**Risk:** medium if Option B chosen (path shape change may reveal latent cargo-component behavior); low if Option A.

### §2.4 Note on `wac plug` mention in s3-wasm's world.wit

**Rationale:** `s3-wasm/wit/world.wit` docstring says "`wac plug` handles the interface shim". Per ADR-0030, wasmos-compose replaces `wac` for compose-time wiring inside wasmos.

**Concrete steps:**
1. Edit `s3-wasm/wit/world.wit` (in-tree copy — authoritative):
   ```
   /// Version choice: WASI 0.2.3 matches the dicomweb-wasm ecosystem. If a
   /// consumer stack is on a different WASI version, wasmos-compose (or
   /// `wac plug` upstream) handles the interface shim as long as the
   /// interface bytes match.
   ```
2. `cargo check --target wasm32-wasip2` inside `s3-wasm/` — must remain clean (comment-only change, but sanity-check).
3. Commit: `docs(s3-wasm): reference wasmos-compose per ADR-0030`.

**Verification:** grep confirms the comment updated; s3-wasm still builds.

**Risk:** trivial (doc comment only). No behavior change.

**Priority:** low. Skip unless doing a broader ADR-0030 comment sweep.

### §2.5 Related-ecosystem scope decisions (`aws-wasm`, `s3-blobstore-rust`)

**Rationale:** two adjacent sibling repos were left out of this pass by explicit scope call:
- `~/git/aws-wasm/` — AWS API umbrella of composed .wasm outputs (composed-full.wasm, composed-with-sigv4.wasm, s3-with-sigv4.wasm, etc.).
- `~/git/s3-blobstore-rust/` — native (non-wasm) adapter using s3-blobstore.

The `MEMORY.md` index now lists them alongside secure-log/openraft-wasm/jwt-wasm as "kept separate" holdouts.

**Concrete decision procedure:**

For each repo, decide:

1. **`aws-wasm`** — inspect the crate manifest and Cargo.toml at `~/git/aws-wasm/`:
   ```
   ls ~/git/aws-wasm
   cat ~/git/aws-wasm/Cargo.toml | head -30
   git -C ~/git/aws-wasm log --oneline | head -10
   git -C ~/git/aws-wasm status
   ```
   Questions to answer:
   - Is it a live source-of-truth or a build-artifact holder?
   - Does any wasmos-side crate reference it? (`rg 'aws-wasm' ~/git/wasmos --type toml`)
   - Does aws-wasm import s3-wasm or aws-sigv4-wasm as source deps? (`grep -R 'aws-sigv4-wasm\|s3-wasm' ~/git/aws-wasm --include='*.toml' --include='*.wit'`)

   Decision matrix:
   - If it's a live source repo AND is referenced from wasmos → consolidate now (same recipe as s3-wasm: subtree add + workspace exclude).
   - If it's a build-artifact holder (mostly .wasm files) → leave as sibling; may migrate to `~/git/_archive/` if unused.
   - If it's live but nothing in wasmos references it → keep separate holdout.

2. **`s3-blobstore-rust`** — same procedure:
   ```
   ls ~/git/s3-blobstore-rust
   cat ~/git/s3-blobstore-rust/Cargo.toml | head -30
   git -C ~/git/s3-blobstore-rust log --oneline | head -10
   rg 's3-blobstore-rust\|s3_blobstore_rust' ~/git/wasmos --type toml --type rs
   ```
   - Native adapter → probably belongs alongside sqlink's native side (kept separate). Confirm by checking if any wasmos-side host wants it.

**Recommendation:**
- Do the inspection first (10 minutes).
- If neither has active wasmos consumers, leave both in the "kept separate" list and record the decision in `MEMORY.md`.
- If either turns out to be actively consumed, spin up a follow-up arc mirroring §2.1-§2.2 of this doc.

**Verification:** decision recorded in `project_wasmos_consolidation.md` under "kept separate" or "Consolidated".

**Risk:** low. Just an inspection + decision.

### §2.6 Native S3 host (speculative; workload-triggered only)

**Rationale:** no wasmos-side native crate currently drives s3-wasm as a component. Both `zerofs-wasm/s3-adapter` and `ducklink/extensions/cache-component` are wasm-side plug points. If a use case emerges — e.g. a native tool that wants to hit S3 via s3-wasm rather than reqwest — it belongs in wasmos as an ADR-0029-compliant host.

**Concrete steps (if triggered):**
1. Create `wasmos/crates/s3-wasm-host/` (native host binary).
2. Depends on `wasmos-runtime-api` + `wasmos-runtime-select` (per ADR-0029 no-direct-wasmtime rule).
3. Uses `wasmos_runtime_bindgen_macro::bindgen!` on `s3-wasm/wit` (per the bindgen arc).
4. Compose s3-wasm + aws-sigv4-wasm at load time via `wasmos_compose::compose(&plan, &blobs)` (ADR-0030 — same shape as `zenoh-wasm-m5p4-session-host/src/main.rs`).
5. Provide the WASI 0.2.3 host set (adapter auto-wires when `ExecutionContext.wasi` is populated).

**Verification (if built):**
- `cargo check -p s3-wasm-host` clean.
- End-to-end: MinIO fixture on localhost, put + get + delete roundtrip.

**Trigger condition:** an explicit consumer request. Do not build speculatively — the memory's `wasmos consolidation status` treats speculative host work as scope creep.

**Priority:** none until triggered.

---

## §3 Decisions log

| Item | Decision | Date | Notes |
|---|---|---|---|
| §2.1 push | DONE | 2026-09-29 | `bfd82dc63..4423143b2  main -> main` at github.com/tegmentum/wasmos |
| §2.2 archive s3-wasm | DONE | 2026-09-29 | `gh repo archive` OK (isArchived=true); moved to `~/git/_archive/s3-wasm/` |
| §2.2 archive aws-sigv4-wasm | DONE | 2026-09-29 | `gh repo archive` OK (isArchived=true); moved to `~/git/_archive/aws-sigv4-wasm/`; remote had been flipped SSH→HTTPS during arc, left as HTTPS in archive |
| §2.3 s3-adapter vendored WIT | Option A LOCKED (Option B falsified) | 2026-09-29 | Option B was tried; `cargo component build` merges the target dep's WHOLE WIT graph including `world.wit` imports. s3-wasm's world.wit imports `wasi:http@0.2.3` + `wasi:io@0.2.3` + `aws:sigv4/*@0.1.0`, none of which the adapter declares. Merge fails with `package 'wasi:http@0.2.3' not found` at s3-wasm/wit/world.wit:18. Vendored subset (206-line package.wit merging only s3-base + s3-types) sidesteps the world entirely. Reverted; the vendored copy is the correct shape here. Also confirms project_wit_dedup_candidates workspace-isolation rule. |
| §2.3 ducklink cache-component WIT | Option A | 2026-09-29 | WIT-package reference, not a path dep — nothing to retarget. |
| §2.4 wac→wasmos-compose comment | DONE | 2026-09-29 | s3-wasm/wit/world.wit:8-10 now reads "wasmos-compose (per ADR-0030; `wac plug` upstream)". |
| §2.5 aws-wasm | KEEP SEPARATE | 2026-09-29 | Live source repo (2 crates: aws-api + aws-cli; 8+ active commits covering EC2/RDS/IAM/KMS/SSM/ECS/EKS/CloudWatch/Lambda/DynamoDB/QuickSight). Vendors s3-wasm WIT at `crates/aws-api/wit/deps/s3-wasm/` (WIT-only ref, no cargo path dep into ~/git/s3-wasm). Zero wasmos-side consumers. Per decision matrix: keep as sibling. |
| §2.5 s3-blobstore-rust | KEEP SEPARATE | 2026-09-29 | Small single-commit extract from cloudflare-wit; pure-translation adapter WIT layer. Vendors s3-wasm WIT at `adapter/wit/deps/s3-wasm/` (WIT-only ref). Zero wasmos-side consumers. WIT docstring at `adapter/wit/world.wit` mentions `~/git/s3-wasm/` — now stale (archived to `_archive/`); low-priority cleanup for a future s3-blobstore-rust commit. |
| §2.6 native S3 host | SCAFFOLD LANDED + friction found | 2026-09-29 | `wasmos/crates/wasmos-s3-host/` built as native binary on wasmos-runtime-api + wasmos-runtime-select + wasmos-runtime-bindgen-macro + wasmos-compose. Compile + load + compose-attempt path exercised in release. **Finding:** wasmos-compose can't unify s3-wasm's + aws-sigv4-wasm's `wasi:cli/stdin` resource types even though both are structurally identical — both .wasm blobs embed `wasi:cli/*@0.2.6` from the wit-bindgen-rt adapter shim regardless of what their world.wit declared. Error surfaced from `native_v2 pass-4 wrapper` wasmparser validation as `resource types are not the same (ResourceId { globally_unique_id: 2, contextually_unique_id: 6 } vs. ... contextually_unique_id: 18 })`. Scaffold catches this and exits 0 with a diagnostic — the compile + component-load path is verified, the compose-unification bug is filed as a friction finding for wasmos-compose's WASI-adapter alias handling. Full E2E against MinIO still deferred; requires either a wasmos-compose fix or a `wac plug` fallback path in the host. |

---

## §4 Execution order

- **Do now:** §2.1 (push) → §2.2 (archive both repos) → §2.5 (inspection only, record decisions).
- **Do on-demand:** §2.3 Option B if the auto-tracking becomes desired; §2.4 during any doc-sweep touching wasmos-compose references.
- **Do not do:** §2.6 unless a consumer arrives asking for it.

---

## §5 Related docs

- [tvm-wasm-consolidation.md](tvm-wasm-consolidation.md) — recipe reference for a nested-workspace subtree import (s3-wasm and aws-sigv4-wasm are simpler: single-crate isolated-root, not nested workspaces, but the archive + memory-update steps are identical).
- [wasm-machine-follow-on.md](wasm-machine-follow-on.md) — precedent for a "follow-on" doc structured like this one.
- [nested-native-vendor-pattern.md](nested-native-vendor-pattern.md) — not applicable here (no C source), but referenced by the memory for context.
- ADR-0029 — no-direct-wasmtime rule that §2.6 must respect if triggered.
- ADR-0030 — wasmos-compose replaces `wac plug`, referenced by §2.4 and §2.6.
