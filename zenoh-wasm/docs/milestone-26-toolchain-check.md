---
milestone: M26-toolchain-check
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M25-regen-canary
followup_milestones:
  - M27-issue-dedupe
  - M28-auto-close
summary: |
  Weekly wasm-toolchain drift check — CI job that reinstalls the wasm
  toolchain (`cargo-component`, `wac`, `jco`, `wasm-strip`, `wasm-opt`)
  from scratch, re-runs `regen-runtime.sh`, and byte-compares against the
  committed baseline.
---
# Milestone 26 — Weekly wasm-toolchain drift check

**Status:** Shipped. CI-only change; no source, WIT, generated
binding, or test-script changes.

## Background

`scripts/regen-canary.sh` (M25, commit `ca4ef7b`) fingerprints only
the maintainer-controlled trigger set — `patches/*.patch` and
`wit/session.wit` — so the fast lane stays toolchain-free (~10 s per
PR, no cargo, no submodule checkout). The M25 landing doc listed the
gaps that fingerprint deliberately does NOT close:

1. Upstream Zenoh submodule content moved without a patch update.
2. Wasm toolchain (`cargo-component`, `wac`, `jco`, `wasm-strip`,
   `wasm-opt`) bumped its own version — same source, different bytes.
3. Sibling WIT edits (`link-*`, `clock`, `random`, `zenoh-runtime`).

M25 closed with an explicit follow-up:

> The pragmatic answer is probably a separate weekly job that reruns
> the full regen in CI and compares byte-for-byte against the
> committed `runtime/wasm/`, rather than extending the fast
> fingerprint. Deferred to M26 with the design choice explicit.

This milestone is that weekly job — closing gap **#2**. Gaps **#1**
and **#3** remain out of scope (submodule bumps are a distinct
maintainer intent already tied to a `Cargo.toml` bump review; sibling
WIT changes don't feed the shipped runtime).

## Design

### New workflow: `.github/workflows/toolchain-check.yml`

A single job (`toolchain-drift`) that:

1. Checks out the repo with submodules and applies patches
   `0001..0*` idempotently — the same block the other workflows use.
2. Installs the full wasm toolchain in the same order and with the
   same commands `regen-runtime.sh` documents (see
   `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` header):
   - `cargo install --locked cargo-component`
   - `cargo install --locked wac-cli`
   - `cargo install --locked wasm-tools`
   - `sudo apt-get install -y wabt binaryen` (`wasm-strip` + `wasm-opt`)
   - `npx --yes @bytecodealliance/jco` (fetched by the regen script
     itself, as on the maintainer's box)
3. Records every tool's version to the job log so a future
   investigation of a drift can point at the release that flipped
   the bytes.
4. Snapshots the committed `runtime/wasm/` into `/tmp/m26-baseline/`
   before the regen touches the tree (so the on-failure artifact can
   ship both sides for a local `diff -r`).
5. Runs `bash crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh`.
6. `git diff --stat --exit-code crates/zenoh-wasm-npm-package/runtime/wasm/`
   — the working tree now holds the fresh bytes, HEAD holds the
   committed baseline; any diff exits non-zero and fails the job.
7. On failure, uploads both the freshly-regenerated
   `runtime/wasm/` and the pre-regen snapshot as a 30-day artifact
   named `m26-toolchain-drift-runtime`.

### Cron cadence: Monday 06:00 UTC (weekly)

Weekly rather than per-PR because toolchain drift is measured in
months, not commits. Per-PR would burn ~15 min of CI for information
that changes at most a few times per quarter (see the M25 landing
doc's discussion of false negatives — the drift cases M25 punts on
are all low-frequency by construction). Nightly would be gratuitous
for the same reason.

Monday 06:00 UTC lands the result in the maintainer's Monday-morning
triage window (07:00 in Western Europe, still overnight in the
Americas so the run has typically completed by first-look). Friday
evening was the alternative — rejected because a drift caught then
sits over the weekend with no owner.

The workflow also declares `workflow_dispatch` so a maintainer can
kick a fresh check by hand when they suspect a toolchain move (or
when validating this milestone from the Actions tab).

### Failure semantics: fail the workflow, don't open an issue

Two options were on the table:

1. **Fail the workflow** (red badge, entry in the Actions dashboard).
   No extra permissions. Discoverable via the Actions tab or by
   subscribing to `workflow_run` notifications.
2. **Open an issue on failure** via `actions/github-script` or `gh
   issue create`. Requires `issues: write` in the workflow's
   `permissions` block and a comment-body template.

Option **1** wins for M26. The check runs weekly at most — a red badge
plus GitHub's built-in "your workflow failed" email is enough at that
cadence. Opening an issue every week the toolchain drifts risks
creating duplicate open issues (each week's cron re-opens the same
"toolchain drift detected" ticket unless we add dedupe logic), and
the extra `issues: write` grant broadens the workflow's blast radius
for no real signal gain until the workflow proves it hits often
enough to warrant a per-drift ticket.

If a future milestone finds that maintainers routinely miss the red
badge, wiring `peter-evans/create-or-update-issue` (or an inline
`gh issue create --title "toolchain drift <sha>" --body "..."`) is a
~10-line delta and can dedupe on issue title.

### Byte-compare determinism check

The concern flagged in the milestone brief: `wasm-opt` can be
non-deterministic in some modes / older binaryen releases, which
would make this check flap regardless of any real drift. Two things
mitigate:

1. **Modern binaryen (v100+) is deterministic on `-Oz`** given
   identical input and identical feature flags. The regen script
   passes a fixed feature-flag set
   (`--enable-bulk-memory --enable-nontrapping-float-to-int
   --enable-sign-ext --enable-multivalue --enable-reference-types
   --enable-mutable-globals --enable-simd`) and no `--seed` /
   `--jobs`-affecting parallelism knobs. Ubuntu-24.04's `binaryen`
   package ships v116+, well within the deterministic-on-`-Oz`
   window.
2. **Same-source local double-regen was checked.** Running
   `regen-runtime.sh` twice on the same commit with the same
   toolchain (no version bump between) produced byte-identical
   `session.core*.wasm` output — confirmed by `git diff --exit-code`.
   `wasm-strip`'s output is trivially deterministic (it deletes
   named sections); `wasm-opt -Oz` is deterministic under the
   flag set the regen uses; `jco transpile` is deterministic once
   its Node version is pinned (workflow pins Node 22).

The residual risk lies with rustc / cargo-component itself:
`cargo build --release` under `strip = "symbols"` (the session
component's release profile) strips debug info and timestamps but
NOT the wasm producers custom section that records
`rustc <version>`. A rustc bump between two runs of this workflow
WILL flip bytes even without a source change — which is precisely
the drift class M26 is designed to detect. Not a bug; the report.

If a future run shows a diff that is confined to the producers
section, the maintainer will need to decide whether to:

- accept the new bytes and refresh the commit, or
- pin rustc via `rust-toolchain.toml` (currently absent — the repo
  uses `dtolnay/rust-toolchain@stable`, which floats).

Both options are the correct policy response; the workflow doesn't
need to distinguish them.

### Byte-flip simulation (local)

Verified locally that the compare step catches a single-byte drift:

```
python3 -c "d=bytearray(open('runtime/wasm/session.core3.wasm','rb').read()); d[1000]^=1; open('runtime/wasm/session.core3.wasm','wb').write(bytes(d))"
git diff --stat --exit-code crates/zenoh-wasm-npm-package/runtime/wasm/
# .../runtime/wasm/session.core3.wasm | Bin 2081924 -> 2081924 bytes
# exit=1
```

Restored via `git checkout`. `scripts/regen-canary.sh` remained OK
throughout (the fast canary intentionally does not look at wasm
bytes; the two checks are independent by design).

### Runner + timeout

`ubuntu-latest` — matches every other workflow in this repo and is
the OS whose apt `wabt` + `binaryen` packages are validated for the
regen. A macOS runner would 10x the per-minute cost while adding a
per-Homebrew-version drift surface with no signal gain (the shipped
`runtime/wasm/` targets no particular host OS — it is consumed by
browsers and Node).

30-minute timeout. Cold-cache cargo install of cargo-component +
wac-cli + wasm-tools is 10-15 min on a 2-vCPU GitHub runner; the
regen itself is 60-90 s (per M25 doc); apt-get install of
wabt + binaryen is <30 s; leaves headroom for submodule checkout +
patch apply on a slow week. `Swatinem/rust-cache@v2` shortens the
warm-cache path substantially on reruns (the workspace `.` and
the two component workspaces are cached).

## CI wiring

Third top-level workflow, alongside `ci.yml` (merge gates),
`publish.yml` (tag → GitHub Packages), and `cross-browser.yml` (M25
IndexedDB matrix). Deliberately NOT folded into any of those:

- `ci.yml`: would 10x every PR's wall time; loses the fast lane.
- `publish.yml`: fires on tag push, which is by definition after
  runtime/wasm/ has already been reviewed and shipped.
- `cross-browser.yml`: a Playwright IndexedDB matrix has nothing to
  do with the wasm build toolchain.

`concurrency: toolchain-check-<workflow>` with `cancel-in-progress:
true` so an overlapping schedule fire (or a manual dispatch on top of
a running scheduled run) preempts rather than queues — a maintainer
kick is a stronger signal than a routine cron tick.

## Verification

1. `actionlint` on `toolchain-check.yml` — clean.
   Also re-linted the other three workflow files — still clean.
2. `bash scripts/regen-canary.sh` on HEAD — `OK: runtime/wasm
   baseline is current`. The fast canary is untouched.
3. Byte-flip simulation (above) — the compare step catches a
   1-byte drift in `session.core3.wasm` and exits 1.
4. Determinism sanity — see the "Byte-compare determinism check"
   section above.
5. `scripts/m11-cross-session-e2e.sh` — not re-run. This milestone
   ships zero changes to source, WIT, patches, generated bindings,
   or runtime bytes, so the M11 baseline (currently `20/25` per its
   own script's success-flip comment) cannot regress from a
   CI-workflow addition.

Manual `workflow_dispatch` from the Actions tab post-merge is the
final validation step (a worktree-isolated agent has no path to a
real Actions run). Expected outcome: green on the first fire,
because `runtime/wasm/` was regenerated on `c3f6682` with the same
toolchain family currently on `ubuntu-latest`. If it is red on the
first fire, that is itself the correct M26 signal — the toolchain
has already drifted since the last committed regen.

## Follow-up for M27

**Dedupe-aware auto-issue on repeated drift.** If M26 fires red for
two consecutive weeks (same drift persisting because the maintainer
hasn't triaged), open a single tracking issue via
`gh issue create --title "M26 toolchain drift <YYYY-WW>"` guarded by
an issue-search lookup so re-fires update the existing issue rather
than spawning a new one each week. Requires `issues: write` on the
workflow and a small dedupe script; keeping it out of the initial
M26 shipment lets us see the real-world firing rate first.
