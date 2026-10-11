# `tokenizer_component.wasm` — stabilisation plan

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

Scope: pick a stable, CI-friendly way to acquire the Layer-2
`tokenizer_component.wasm` that the M11 (revised) embed composition
plugs into `embed_component.wasm`. The current arrangement —
`scripts/compose.sh` reaches into a sibling `~/git/tokenizers-wasm/`
checkout and runs `cargo component build -p tokenizer-component
--release --target wasm32-wasip1` on the fly — is a wart. This
document names the wart, evaluates three fixes, and records which one
we picked so future contributors don't relitigate.

Reads on top of
[`milestone-11-completion.md`](milestone-11-completion.md) §2.2 (the
tokenizer-provider seam), `scripts/compose.sh` (the M11 revised
compose recipe), and `wit/deps/hf-tokenizers/tokenizer.wit` (the WIT
the artifact exports — already vendored, source of truth).

---

## 1. Problem

`scripts/compose.sh` embed section currently:

1. Builds every cognition-native component via `cargo component build
   --release -p …`.
2. Shells out to a **sibling repo** at
   `${HOME}/git/tokenizers-wasm` (override via
   `TOKENIZERS_WASM_REPO`) and runs `cargo component build -p
   tokenizer-component --release --target wasm32-wasip1` there.
3. Copies the sibling repo's built `tokenizer_component.wasm` into
   `target/wasm32-wasip1/release/tokenizer_component.wasm`.
4. Feeds that artifact plus `embed_component.wasm` plus
   `inference_provider_ort.wasm` into `wac plug` to produce
   `embed.composed.wasm`.

The wart is step (2). Concretely:

- **CI-hostile.** `.github/workflows/ci.yml` (strategy 1) has no
  sibling checkout. compose isn't in CI today, but if someone folds
  it in as part of "strategy 2" (bit-exact / tolerance-band gates,
  see README §CI), the sibling dep would either need pre-cloning in
  the runner or a network fetch mid-job.
- **No versioning story.** `TOKENIZERS_WASM_REPO` points at
  `HEAD` of whatever the developer happens to have checked out.
  Cognition can silently start composing against a mutated tokenizer
  interface and only notice at runtime.
- **Can't pin to a commit.** There's no metadata anywhere in the
  cognition tree recording which upstream commit of `tokenizers-wasm`
  the currently-composed `embed.composed.wasm` was built against.

The WIT surface (`wit/deps/hf-tokenizers/tokenizer.wit`) is already
vendored and byte-identical to the upstream copy at
`~/git/tokenizers-wasm/wit/tokenizer/tokenizer.wit`. So the WIT
byte-identity issue is not what's being fixed here — we're fixing the
`.wasm` artifact acquisition path only.

---

## 2. Options considered

### Option 1 — Vendor the whole tokenizer-component source

Copy `~/git/tokenizers-wasm/crates/tokenizer-component/` (Cargo.toml +
`src/lib.rs`, ~350 lines) into `crates/tokenizer-component/`, add it
to the cognition workspace, and let compose.sh build it alongside the
other components. WIT is already vendored at
`wit/deps/hf-tokenizers/`.

Pros:

- One repo. `git blame` works. No sibling-checkout requirement ever.
- The tokenizer artifact rebuilds bit-for-bit with the same toolchain
  the rest of the workspace uses (`rust-toolchain.toml`).
- Fits the monorepo pattern the workspace already uses for every
  other component.

Cons:

- Pulls the `tokenizers` crate (`v0.22`, `unstable_wasm` feature)
  plus its ~15 MiB of build-time transitive deps (aho-corasick,
  regex, onig, serde stack) into the wasm build. Adds ~30 s to a
  cold `cargo component build --workspace` on this hardware.
- `cargo test --workspace` picks up the new crate. The crate is
  `cdylib`-only wasm; native `cargo test` on it needs guarding (add
  `-p tokenizer-component` to the CI `--exclude` list, or mark the
  crate wasm-only via feature gates).
- Requires ongoing merges from the upstream `tokenizers-wasm` repo
  every time the upstream tokenizer-component moves. No `dependabot`
  wiring exists for that — it'd be a manual "copy the new lib.rs
  over and commit".
- Duplicates upstream source. If a fix lands in `tokenizers-wasm` we
  either re-vendor by hand or drift.

### Option 2 — `git = "…"` build dep + pinned SHA

Reference `tokenizers-wasm` from cognition via a `git = "…", rev = "…"`
Cargo dep (or a `build.rs` that clones + builds at compose time),
pinned to an upstream commit SHA.

Pros:

- Explicit version pin. compose against upstream `4495b6e` today,
  bump the SHA when we want.
- No source duplication.

Cons:

- `cargo-component` doesn't compose `git = "…"` deps cleanly across
  a workspace boundary — the upstream crate wants its own
  `[package.metadata.component]` block resolving against its own
  `wit/`, and cargo-component's WIT resolution isn't cross-workspace
  friendly. This has been an open cargo-component pain point for a
  while.
- Requires network at compose time. Offline dev breaks; CI needs
  either network or a pre-cached `~/.cargo/git/` cache.
- The upstream repo (`git@github.com:tegmentum/tokenizers-wasm.git`)
  is currently private-ish; would need a public mirror or CI SSH
  key.
- Doesn't actually solve "the composed embed.wasm is opaque" — you
  still can't inspect the tokenizer without cloning the upstream
  repo.

### Option 3 — Ship a pre-built `.wasm` alongside the WIT

Commit `tokenizer_component.wasm` (3.5 MiB) at
`crates/tokenizer-component/reference/tokenizer_component.wasm`,
matching the existing `.gitignore` exception `!crates/**/reference/*.wasm`.
Add a `crates/tokenizer-component/README.md` recording the upstream
repo URL, the exact commit SHA the artifact was built from, and the
`cargo component build` command to reproduce it. compose.sh points
`wac plug` at the checked-in path instead of the sibling repo.
Override via `TOKENIZER_COMPONENT_WASM=/path/to/other.wasm` for
developers iterating on the tokenizer side.

Pros:

- **Zero compile-time impact.** No new crate in the workspace, no
  new transitive deps, no CI job growth.
- CI strategy 1 continues to pass unchanged — the compose step
  isn't in CI today, but even if strategy 2 lands and wires
  compose in, the sibling checkout is no longer a prerequisite.
- Explicit pin: the committed `.wasm` bytes and the SHA in the
  README together are the version record.
- The composed `embed.composed.wasm` becomes byte-reproducible from
  a fresh cognition clone alone — no external deps.
- Rebuild cadence is set by upstream tokenizer-wasm cadence
  (currently: once at repo init, once for WASI-P2 dep bump). Not
  worth automating.

Cons:

- 3.5 MiB in git. Small in absolute terms; cognition today has no
  other committed binaries, so this is a directional break with the
  "source only" rule. Mitigated by the existing gitignore exception
  for `crates/**/reference/*.wasm` — the pattern was clearly
  anticipated.
- Rebuild is a manual step. When the upstream `tokenizer-component`
  changes, someone has to clone `tokenizers-wasm` at the new SHA,
  rebuild, `cp` the artifact, and update the README. Documented in
  the crate README so it's mechanical.
- No `git blame` on the tokenizer source from within cognition.
  Acceptable — the tokenizer is a stable adapter over the
  `tokenizers` crate that hasn't churned in the upstream repo's
  full history (5 commits total).

---

## 3. Recommendation

**Option 3 (ship pre-built `.wasm`).**

Rationale:

1. **CI-neutral.** The current strategy-1 CI doesn't build
   tokenizer-component and can't (no sibling checkout). Vendoring the
   source (option 1) would require either (a) adding it to the wasm
   build list at ~30 s cold cost, or (b) explicitly excluding it and
   still needing a separate build step to produce the artifact. Option
   3 requires neither.
2. **Compose reproducibility.** The current wart is that
   `embed.composed.wasm` bit-identity isn't reproducible from
   cognition alone. Option 3 makes it so: same inputs (all committed)
   → same output. Option 1 gets us there too but at the compile-time
   cost above. Option 2 leaves it dependent on cargo's git fetcher.
3. **Cadence match.** The upstream `tokenizers-wasm` repo has 5
   commits total, spanning "initial import" → "WASI P2 rebuild".
   Vendoring source (option 1) optimises for an upstream that
   iterates fast; the upstream doesn't. Ship-the-artifact matches
   the actual churn rate.
4. **Escape hatches preserved.** compose.sh keeps the
   `TOKENIZER_COMPONENT_WASM` env var override — anyone iterating on
   the tokenizer side (in a checkout of `tokenizers-wasm`) sets it
   to their local build and the compose flow works unchanged.

Rejected: option 1 (compile-time cost + native-test breakage without
guarding), option 2 (cargo-component + cross-workspace git deps is
not a smooth road, and network-at-compose is a regression for
offline work).

---

## 4. Implementation

Landing checklist:

1. Create `crates/tokenizer-component/` with:
   - `README.md` — provenance: upstream repo URL, pinned commit SHA,
     WIT source-of-truth pointer (`wit/deps/hf-tokenizers/tokenizer.wit`),
     and the `cargo component build` command to reproduce the artifact.
   - `reference/tokenizer_component.wasm` — the pre-built component.
2. Modify `scripts/compose.sh`:
   - Default `TOKENIZER` to the checked-in artifact path.
   - Keep the `TOKENIZER_COMPONENT_WASM` env override for
     tokenizer-side iteration.
   - Drop the sibling-repo `cargo component build` invocation and
     the sibling-checkout preflight check.
   - Update the header comment block.
3. Verify:
   - `bash scripts/compose.sh` still produces
     `embed.composed.wasm` with byte-identical output (same
     tokenizer bytes plugged the same way = same output).
   - `wasm-tools component wit embed.composed.wasm` still shows the
     same import set: `host:onnx-runtime/runtime@0.1.0` +
     `wasi:*`, export `tegmentum:ai/embed`.
   - `cargo test -p embed-component-wasmos-host --release --
     --nocapture embed_matches_sentence_transformers_reference_via_wasmos_composition`
     still passes (cosine ≥ 0.9999). This e2e loads
     `embed_component.wasm` directly (native tokenizer path), not the
     composed artifact, so it's actually an orthogonal check — but
     it's the closest existing gate we have on the embed workload.
4. CI strategy 1: no changes needed. compose.sh isn't in CI today,
   and the workspace crate list stays unchanged (`crates/tokenizer-component/`
   contains a README and a `.wasm` but no `Cargo.toml`, so
   `crates/*` glob picks up nothing new).

---

## 5. Rebuild procedure (for the crate README)

Recorded here in full for provenance; the abridged version lives in
`crates/tokenizer-component/README.md`.

```bash
# 1. Clone or update the upstream repo.
git clone https://github.com/tegmentum/tokenizers-wasm.git ~/git/tokenizers-wasm
cd ~/git/tokenizers-wasm
git checkout <target SHA>

# 2. Build the component (WASI P2 → wasm32-wasip1 artefact).
cargo component build -p tokenizer-component --release --target wasm32-wasip1

# 3. Copy into cognition.
cp target/wasm32-wasip1/release/tokenizer_component.wasm \
   /path/to/cognition/crates/tokenizer-component/reference/tokenizer_component.wasm

# 4. Update the pinned SHA in crates/tokenizer-component/README.md.
# 5. Verify byte-identity of embed.composed.wasm didn't regress
#    (or, if it did, that the change is intended — cosine ≥ 0.9999
#    against the reference fixture).
bash /path/to/cognition/scripts/compose.sh
```

Pinned SHA at first landing: `4495b6ebd21697ee38dadd2450b10171de4ba113`
(`build: target WASI P2 and update dependencies`).
