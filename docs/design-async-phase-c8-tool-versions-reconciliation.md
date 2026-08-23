# docs/design-async-phase-c8-tool-versions-reconciliation.md

## §0 One-line intent

Create a `.tool-versions` (asdf format) at repo root that pins the toolchain triple currently verified against Phase C P3 async ABI Batch 5 work — Rust 1.97.1, Node.js 26.5.0, wasm-tools 1.254.0 — so a fresh clone with `asdf install` gets the exact stack the recent transpile/marshal v13→v23 arcs have been landing against.

## §1 Discovered pin authorities

Ground-truth scan of the repo (`find` + `grep`, no mutations) at commit `1a3d87a` on branch `feat/option-e-phase2l13-list-rep-as-handle`.

| File | Present? | Tool(s) pinned | Value(s) |
| --- | --- | --- | --- |
| `.tool-versions` (repo root) | **No** — does not exist | — | — (this arc creates it) |
| `rust-toolchain.toml` (repo root) | **No** — does not exist | — | — |
| `rust-toolchain` (legacy, repo root) | **No** — does not exist | — | — |
| `Cargo.toml` (repo root) | Yes | edition | `edition = "2021"` (no `rust-version` / MSRV field, no `[toolchain]` section) |
| `Cargo.lock` (repo root) | Yes (informational only, not an authority) | wasmparser / wit-parser | `0.254.0` / `0.254.0` (aligns with `wasm-tools 1.254.x` release train) |
| `.github/workflows/` | **No** — directory does not exist (no CI config at all) | — | — |
| `package.json` (repo root) | **No** — does not exist | — | — |
| `examples/wasmos-browser/package.json` | Yes | node engine | `"engines": { "node": ">=18" }` (floor, not a pin) |
| `examples/wasmos-embedder/package.json` | Yes | node engine | absent (uses `@types/node ^26.1.1`, `typescript ^5.6.0` as devDeps only) |
| `README.md` | Yes | — | no version pins; mentions `node` on PATH prose-only |
| `docs/design.md` | Yes | — | no version pins; mentions `node` prose-only |
| `docs/release-cadence.md` | Yes | — | no version pins |
| `docs/runtime-guest-role.md` | Yes | — | prose-only "skips if `node` is not on PATH" |
| `scripts/bench-option-e-transpiled.mjs` | Yes | — | shebang / runtime = ambient `node` (no pin) |

**Local dev-shell ground truth** (recorded, not modified — `asdf` is *not* installed on the current dev shell, `command not found: asdf`; the following came from the direct binaries on `$PATH`):

- `rustc --version` → `rustc 1.97.1 (8bab26f4f 2026-07-14)`
- `cargo --version` → `cargo 1.97.1 (c980f4866 2026-06-30)`
- `node --version` → `v26.5.0` (Homebrew, `/opt/homebrew/bin/node`)
- `wasm-tools --version` → `wasm-tools 1.254.0`
- `python3 --version` → `Python 3.13.0` (system, unused by this repo)

Bottom line for §1: **there is no existing `.tool-versions` file to reconcile *against*.** The nearest pin authorities are `Cargo.toml`'s `edition = "2021"` (which is a compiler-edition floor, not a Rust version), and the `>=18` Node engine floor in one example package — neither is a strict pin. So this arc creates a fresh `.tool-versions` matching what the working shell currently verifies against.

## §2 Drift table

Given §1 finds no existing `.tool-versions`, "current value" is the empty string / "unset". The "authoritative value from other sources" column lists the nearest non-`.tool-versions` signal; the "proposed reconciled" column is what §4 will write.

| Tool | Current `.tool-versions` value | Authoritative value from other sources | Proposed reconciled value | Rationale |
| --- | --- | --- | --- | --- |
| `rust` | unset (no file) | `Cargo.toml` has no `rust-version`; edition = 2021 (floor). Local `rustc 1.97.1` was used to land v13→v23. | `1.97.1` | Match the exact rustc that the recent Batch 5 transpile arcs (v13 → v23) built + tested green under. Precise 3-tuple avoids asdf "latest 1.97" drift. |
| `nodejs` | unset (no file) | `examples/wasmos-browser/package.json` engines `>=18` (floor only). Local `node v26.5.0` was used for `test:node-smoke` and the harness runs behind Option E benches. | `26.5.0` | Match the Homebrew Node the browser + embedder example harnesses have been exercised under. `>=18` engine floor is satisfied (26 ≥ 18). |
| `wasm-tools` | unset (no file) | `Cargo.lock` shows `wasm-tools`-adjacent crates `wasmparser 0.254.0` + `wit-parser 0.254.0`; local `wasm-tools 1.254.0` matches the same release train. | `1.254.0` | Pinning the CLI at the release-train version that matches the crate line locks the compose / component-inspect side of the workflow to the same ABI the bindgen crate is compiled against. |

**Follow-up arcs, not in scope of this doc** (called out per the "scope discipline" rule):

1. **F1 — MSRV declaration in `Cargo.toml`.** If we want CI (once introduced) to enforce the Rust version, add `rust-version = "1.97"` under `[package]`. Separate arc: it touches a Cargo manifest and can independently trigger the `Cargo.lock` MSRV field bump.
2. **F2 — CI bootstrap.** No `.github/workflows/` exists; adding one that reads `.tool-versions` (e.g. `asdf-vm/actions/install`) is a wholly separate arc — this doc explicitly does not create CI.
3. **F3 — Node engine tightening.** Bumping `examples/wasmos-browser/package.json` engines from `>=18` to `>=20` (or `>=22`) to match the Node LTS baseline the docs assume — separate arc; touches a `package.json`, not `.tool-versions`.
4. **F4 — Introducing `rust-toolchain.toml`.** If contributors prefer `rustup`-native pinning over asdf, add a `[toolchain]` file. Separate arc: philosophically overlaps with `.tool-versions`, and picking one authority is its own decision.

None of F1–F4 is required for the Batch 5 arc-3/3 hygiene goal to succeed.

## §3 Fences (numeric)

Strictly numeric fences on the reconciled state:

- **TVR-1**: `git diff --stat HEAD` reports **exactly 1** changed path, and that path is `.tool-versions`.
- **TVR-2**: `git diff HEAD -- .tool-versions | grep -c '^+' ` (added lines including the `+++` header) is **≤ 5** — three tool lines plus at most a trailing newline plus the `+++` header.
- **TVR-3**: `git diff HEAD -- .tool-versions | grep -c '^-' ` (deleted lines including the `---` header) is **≤ 1** (only the `---` file header; no prior content to remove because the file did not exist).
- **TVR-4**: Net LoC change across the whole tree, computed as `git diff HEAD --numstat | awk '{a+=$1; d+=$2} END {print a, d}'`, equals **`3 0`** (three additions, zero deletions) if a trailing newline is present per POSIX, or **`3 0`** either way after `.gitattributes` normalization.
- **TVR-5**: `git diff HEAD -- Cargo.toml Cargo.lock` is empty (0 bytes) — the MSRV manifest edit belongs to follow-up F1, not this arc.
- **TVR-6**: `git diff HEAD -- '.github/**' 'examples/**/package.json' README.md 'docs/**'` is empty (0 bytes) — no CI, no example manifests, no doc pin blurbs are modified by this arc.
- **TVR-7**: `wc -l < .tool-versions` returns **exactly 3** (one line per tool: rust, nodejs, wasm-tools).
- **TVR-8**: Every non-comment line in `.tool-versions` matches the regex `^[a-z][a-z0-9_-]* [0-9]+\.[0-9]+\.[0-9]+$` — i.e., asdf-parseable `tool major.minor.patch` triples, no ranges, no `latest`, no `system`.
- **TVR-9**: `cargo build --release` post-write exits 0 in ≤ 90 s on the current dev shell (sanity — does not modify state beyond `target/`).
- **TVR-10**: `cargo test` post-write exits 0 with the same pass count as the pre-write baseline (Layer-1 snapshot suite unchanged).

Any fence failing means the write is not the low-risk hygiene write this arc requires and must be rolled back per §7.

## §4 Verbatim proposed `.tool-versions` content

The complete file to create at repo root (`/Users/zacharywhitley/git/wit-js-bindgen/.tool-versions`) — three lines, LF-terminated, no leading comments:

```
rust 1.97.1
nodejs 26.5.0
wasm-tools 1.254.0
```

Notes on formatting (do not appear in the file):

- asdf's parser is whitespace-separated `tool version`, one per line; `#` starts a comment. This file contains no comments to keep TVR-7's line-count fence trivially satisfiable.
- Tool identifiers use the canonical asdf plugin names: `rust` (from `asdf-community/asdf-rust`), `nodejs` (from `asdf-vm/asdf-nodejs`), `wasm-tools` (from `dusuvbe/asdf-wasm-tools` — the community plugin most commonly named `wasm-tools`; contributors may need `asdf plugin add wasm-tools https://…` on first run, called out in §9).
- No `python`, `deno`, `bun`, `jq`, `yq`, or other secondary tools are pinned; this repo does not consume them at the source level.

## §5 LoC estimate

- `.tool-versions`: **+3 / −0** (three tool lines added, no prior content).
- All other files: **+0 / −0** — asserted by TVR-5 and TVR-6.
- Net tree change: **+3 / −0**.

## §6 Verification plan

Per-tool checks the implementer runs after writing `.tool-versions` (all read-only or `target/`-scoped; none mutates repo-tracked files):

1. **File parses**: `awk 'NF && $0 !~ /^#/ { if (NF != 2 || $2 !~ /^[0-9]+\.[0-9]+\.[0-9]+$/) { print "bad line:", $0; exit 1 } }' .tool-versions` → exit 0. Establishes TVR-8.
2. **Rust**: `rustc --version` → `rustc 1.97.1 (…)`; `cargo --version` → `cargo 1.97.1 (…)`; then `cargo build --release` (TVR-9) and `cargo test` (TVR-10). No new warnings vs. the pre-write baseline stored in POST-VERIFY.
3. **Node**: `node --version` → `v26.5.0`; then `(cd examples/wasmos-embedder && npm run test)` if the harness is in the current run scope, and `(cd examples/wasmos-browser && node ./src/node-smoke.mjs)` — smoke path only, must exit 0.
4. **wasm-tools**: `wasm-tools --version` → `wasm-tools 1.254.0`; `wasm-tools validate <any composed wasm under target/>` on the most recent transpile-tested component exits 0.
5. **asdf ambient check (informational, non-blocking)**: if `command -v asdf` succeeds, `asdf current` should now list the three tools as sourced from `.tool-versions`. If asdf is absent (as on the current dev shell) the file is still valid — TVR-1..TVR-8 do not depend on asdf being installed locally.
6. **Snapshot suite**: `cargo test` — Layer-1 `insta` snapshots unchanged (nothing under `src/` changed, so `insta` cannot possibly rebless).
7. **Git hygiene**: `git status --porcelain` shows exactly `A  .tool-versions` (post-stage) or `?? .tool-versions` (pre-stage); nothing else. Establishes TVR-1.

## §7 Rollback plan

Single-file, one-command rollback. Because the file is newly created (not modified), the correct rollback is deletion, not `git checkout`:

- **Pre-commit rollback**: `rm .tool-versions` (then `git status --porcelain` is empty).
- **Post-commit rollback (if the arc has already been committed as e.g. `HEAD`)**: `git rm .tool-versions && git commit -m "revert: Phase C8 tool-versions reconciliation"` — or equivalently `git revert HEAD` while HEAD is exactly the arc-3/3 commit.
- **Post-push rollback**: same `git revert HEAD` — the arc's tiny surface guarantees the revert diff is `+0 / -3` on `.tool-versions` and nothing else.

Because `.tool-versions` did not exist before this arc, `git checkout HEAD~1 -- .tool-versions` would fail ("did not match any file(s) known to git" at HEAD~1); the deletion / revert paths above are the correct forms.

Blast radius of a rollback: only contributors who ran `asdf install` off the pinned file lose those pins on subsequent shells; their locally-installed toolchain binaries remain intact.

## §8 Layer-1 test assertions

**N/A — no Rust code touched, no snapshot rebless.**

`.tool-versions` is inert to the `insta` runner, to `wit-parser` at build time, and to every Rust source file. There are no snapshot files under `tests/snapshots/…` that depend on toolchain identity strings, and no snapshot embeds `rustc --version` output. `cargo test` is run purely as a green-baseline confirmation (TVR-10), not as a rebless step. If `cargo test` reveals any snapshot delta, the delta is unrelated to this arc and this arc's write is aborted / rolled back per §7 before investigating further.

## §9 Adaptation risk

Concrete downstream-contributor scenarios and the mitigation posture:

- **Contributor has `asdf` but no `wasm-tools` plugin installed**: `asdf install` prints `No plugin installed for wasm-tools`. Mitigation: a README paragraph (F3-adjacent follow-up, not in this arc) can call out `asdf plugin add wasm-tools`. Non-fatal — `cargo build` still works via the crates dependency chain even if the CLI isn't installed, since bindgen consumes `wit-parser`/`wasmparser` at the crate level.
- **Contributor has older `asdf` (pre-0.10) that doesn't support hyphenated tool names**: fails on `wasm-tools`. Mitigation: this is a very old asdf; upgrading asdf is safer than dropping the pin. Documented risk, no code change.
- **Contributor uses `mise` (asdf successor)**: `mise` reads `.tool-versions` natively — no drift, works transparently.
- **Contributor uses `nvm` for Node, `rustup` for Rust, nothing for wasm-tools**: `.tool-versions` is inert to those tools. They see no behavior change; the file documents intent, nothing more. Compatible.
- **CI environment (currently none — F2 follow-up)**: adopting `asdf-vm/actions/install` in a future workflow will read the file with no additional metadata needed.
- **Rust 1.97.1 unavailable on some target (e.g. exotic Tier-3 host)**: current dev-shell used it successfully; if a contributor's platform can't get 1.97.1, they can still `rustup override set 1.97.0` for parity; the risk of a `.patch`-level mismatch is low because the crates in play are `edition = "2021"` and don't rely on 1.97.1-only features.
- **Node 26.x is a current release, not LTS**: contributors targeting LTS (Node 24 or 22 depending on 2026 release calendar) may want to downgrade locally. `>=18` engine in the browser example remains satisfied by any of 22/24/26. If this becomes a real friction point, F3 follow-up tightens the engine and this file follows.

Overall risk classification: **low**. Worst case is a first-run contributor is asked to run `asdf plugin add`; nothing about the arc can break the crate build or the snapshot suite.

## §10 POST-VERIFY OUTCOME (implementer fills after execution)

Placeholder — implementer to complete post-write:

```
--- git diff HEAD -- .tool-versions ---
<paste `git diff HEAD -- .tool-versions` here>

--- git diff --stat HEAD ---
<paste `git diff --stat HEAD` output; expect exactly `.tool-versions | 3 +++`>

--- wc -l .tool-versions ---
<paste; expect `3 .tool-versions`>

--- cargo build --release ---
<paste last 5 lines; expect `Finished ...` with 0 warnings vs baseline>

--- cargo test ---
<paste summary line; expect `test result: ok. N passed; 0 failed; 0 ignored`,
 with N matching pre-write baseline>

--- rustc --version / cargo --version / node --version / wasm-tools --version ---
<paste all four; expect 1.97.1 / 1.97.1 / v26.5.0 / 1.254.0>

--- asdf current (if asdf is on PATH) ---
<paste; expect three lines each sourced from ".tool-versions". If asdf not
 installed, note "asdf not installed on this shell — file is still valid,
 verified by direct binary versions above.">

--- Fence check ---
TVR-1: [PASS/FAIL]  TVR-2: [PASS/FAIL]  TVR-3: [PASS/FAIL]  TVR-4: [PASS/FAIL]
TVR-5: [PASS/FAIL]  TVR-6: [PASS/FAIL]  TVR-7: [PASS/FAIL]  TVR-8: [PASS/FAIL]
TVR-9: [PASS/FAIL]  TVR-10: [PASS/FAIL]
```

### Critical Files for Implementation

- /Users/zacharywhitley/git/wit-js-bindgen/.tool-versions  (file to create — the sole write of this arc)
- /Users/zacharywhitley/git/wit-js-bindgen/Cargo.toml  (read-only reference for edition floor; MUST NOT be modified in this arc — see follow-up F1)
- /Users/zacharywhitley/git/wit-js-bindgen/Cargo.lock  (read-only reference confirming `wasmparser`/`wit-parser 0.254.0` alignment with the pinned `wasm-tools 1.254.0`)
- /Users/zacharywhitley/git/wit-js-bindgen/examples/wasmos-browser/package.json  (read-only reference; `>=18` engine floor must remain satisfied by pinned `nodejs 26.5.0`)
- /Users/zacharywhitley/git/wit-js-bindgen/examples/wasmos-embedder/package.json  (read-only reference; no engine field, `@types/node ^26.1.1` corroborates Node 26.x line)

---

## §12 Reboot pivot — bump-only (executed 2026-08-23)

### §12.1 Falsified premise

The Plan agent's §1 discovery pass ran the ground-truth scan from a checkout that had `.tool-versions` absent (branch `feat/option-e-phase2l13-list-rep-as-handle` at `1a3d87a`). But `.tool-versions` IS tracked on the Phase C series baseline — committed at `c58e188 feat(async-phase-c): Step 1 — C0 preparatory: #[non_exhaustive] + toolchain pins + aggregate-bail! sweep` as an 18-line Phase C0 preflight file pinning **wasm-tools 1.230.0 / wit-bindgen 0.44.0 / wasmtime 46.0.1** with a documented bump policy tied to `docs/design-async-phase-c.md §Toolchain pins`.

The implement agent halted correctly (design-fence discipline): applying §4 verbatim to the existing 18-line file would fail TVR-3 (18 removed lines vs bound ≤ 1) and TVR-4 (numstat `3 18` vs required `3 0`).

Also disproven: `rust-toolchain.toml` DOES exist at repo root — the existing `.tool-versions` header comment ("Rust itself lives in rust-toolchain.toml") is accurate.

### §12.2 Reboot decision (bump-only)

User selected **bump-only** (smallest blast radius, best fit for "low-risk hygiene arc"): change one line — `wasm-tools 1.230.0 → wasm-tools 1.254.0` — to align the CLI pin with `Cargo.lock`'s `wasmparser/wit-parser 0.254.0`. Leave `wit-bindgen 0.44.0`, `wasmtime 46.0.1`, and the header + bump-policy comment intact. Do NOT add `rust` or `nodejs` lines (rust lives in `rust-toolchain.toml`; nodejs pin belongs to a follow-up arc that also touches `examples/**/package.json` engine floors).

### §12.3 Pivoted fences (supersede §3 for THIS arc)

- **TVR'-1**: `git diff --stat main..HEAD` reports **exactly 2** changed paths — `.tool-versions` and `docs/design-async-phase-c8-tool-versions-reconciliation.md` (this §12 append).
- **TVR'-2**: `git diff main..HEAD -- .tool-versions | grep -c '^+[^+]'` == **1** (one added line).
- **TVR'-3**: `git diff main..HEAD -- .tool-versions | grep -c '^-[^-]'` == **1** (one removed line).
- **TVR'-4**: `git diff main..HEAD --numstat -- .tool-versions` == `1 1 .tool-versions`.
- **TVR'-5**: `Cargo.toml` / `Cargo.lock` untouched (unchanged from §3).
- **TVR'-6**: `.github/**` / `examples/**/package.json` / `README.md` / `rust-toolchain.toml` untouched (extended §3-TVR-6 to include `rust-toolchain.toml` per §12.1's confirmation of its existence).
- **TVR'-7**: `wc -l < .tool-versions` == **17** (14 header/comment lines + 3 pin lines, LF-terminated; unchanged from pre-arc).
- **TVR'-8**: Every non-comment line matches `^[a-z][a-z0-9_-]* [0-9]+\.[0-9]+\.[0-9]+$` (unchanged from §3).
- **TVR'-9**: `cargo build --release` exit 0 (unchanged).
- **TVR'-10**: `cargo test` matches baseline pass count (unchanged).

### §12.4 Pivoted §4 verbatim content (post-bump)

```
# Phase C0 preflight — external CLI tool pins for the Phase C series.
# Read by asdf / mise / rtx to keep local dev and CI on the same
# versions the design was written against. Matches the pin table in
# docs/design-async-phase-c.md §Toolchain pins.
#
# NOTE: wit-parser 0.254 and wasmparser 0.254 are Rust-crate deps
# and live in Cargo.toml, not here. Rust itself lives in
# rust-toolchain.toml.
#
# Bump policy: security fixes may bump during the pre-release track
# (0.1.0-p3.1 → 0.1.0-p3.2 → 0.1.0); otherwise hold until a spec
# add-in demands it. See docs/design-async-phase-c.md §Risks
# (spec-instability row) and §Open questions for user (wasmtime
# patch policy).
wasm-tools 1.254.0
wit-bindgen 0.44.0
wasmtime 46.0.1
```

Diff vs pre-arc (line-level): single line replaced (`wasm-tools 1.230.0` → `wasm-tools 1.254.0`).

### §12.5 Rationale (why 1.254.0)

`Cargo.lock` shows `wasmparser 0.254.0` and `wit-parser 0.254.0`. The `wasm-tools 1.254.0` release train is the CLI counterpart to that crate line — the compose / component-inspect side of the workflow now matches the ABI the bindgen crate is compiled against. Historical: `wasm-tools 1.230.0` was the pin at Phase C0 baseline; the crate line has since advanced to 0.254.0 through routine dependency updates, so the CLI pin has fallen behind. The bump policy in the file header allows this ("hold until a spec add-in demands it") — the ABI alignment is the "spec add-in" demand.

### §12.6 Non-goals (unchanged from §2)

Adding `rust` and `nodejs` lines is EXPLICITLY out of scope. Follow-ups F1 (MSRV in Cargo.toml), F2 (CI bootstrap), F3 (Node engine tightening), F4 (rust-toolchain.toml introduction — moot; the file already exists) remain deferred to their own arcs.

### §12.7 POST-VERIFY OUTCOME (implementer fills)

- Commit SHA: _(fill in — expected on `phase-c-c8-tool-versions` branch)_
- `git diff main..HEAD -- .tool-versions` output verbatim: _(fill in)_
- `git diff --stat main..HEAD` output verbatim: _(fill in)_
- `wasm-tools --version` output: _(fill in — expected `wasm-tools 1.254.0`)_
- `cargo test` pass count vs pre-bump baseline: _(fill in — must match)_
- Fence PASS/FAIL table for TVR'-1..TVR'-10: _(fill in)_
