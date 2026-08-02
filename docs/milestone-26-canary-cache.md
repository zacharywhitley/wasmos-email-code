---
milestone: M26-canary-cache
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
summary: |
  Close a cargo incremental-cache gap in `regen-runtime.sh` —
  `regen-runtime.sh` can produce byte-identical composed wasm after a
  patch change because cargo's incremental fingerprint reuses a pre-patch
  `.rlib`; this milestone teaches the script to invalidate the right
  units.
---
# Milestone 26-canary-cache — close a cargo incremental-cache gap in `regen-runtime.sh`

**Status:** Shipped. Tooling only (both scripts extended); no source
changes to patches, WIT, or the transpiled `runtime/wasm/`.

Closes a real gap surfaced during the M25-shard-cap-config merge:
`crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` can produce
byte-identical composed wasm after a patch change, because cargo's
incremental fingerprint concluded a deep dep artifact was still valid
and reused a pre-patch `.rlib`. The transpiled JS then talks to a
guest whose WIT layout does not match its own bindings — `session.open`
fails with a schema mismatch the moment it is called.

## Root cause

`regen-runtime.sh` gates the cargo invocation on the presence of the
release `.wasm` output:

```bash
if [[ ! -f "$SESSION_WASM" ]]; then
    cargo component build --release ...
fi
```

Two failure paths converge into "byte-identical wasm after a patch
change":

1. The `.wasm` output already exists from a previous build. The guard
   short-circuits and cargo is never invoked. This is the fast-path
   footgun — nothing about `patches/*.patch` participates in the
   `-f` test.
2. Cargo is invoked but its incremental fingerprint decides that the
   dep graph did not really move. This has been observed at least once
   in this workspace (M25-shard-cap-config, patch 0037): the applied
   patch touched upstream/zenoh source, cargo re-hashed the crate and
   the answer was "same content", but a downstream `.rlib` from an
   earlier compile still shipped stale intermediate state and the
   final link produced identical bytes. The observed fix was to wipe
   `crates/zenoh-wasm-session-component/target/wasm32-wasip1/release/*.wasm`
   plus `target/npm-package/js-out` and re-run.

M25-regen-canary catches the mismatch *after the fact* — the
`.baseline-hash` stamp moves when patches move, so the canary flips
STALE. But M25 does not force `regen-runtime.sh` to actually produce
different bytes; the operator running the regen still ends up with
the stale artifact and no obvious signal until an e2e fails at
`Session.open`. M26 closes that loop.

Sibling failure that does NOT apply here: patches to
`crates/zenoh-wasm-link-ws-browser-component/` sources also trigger
drift, but that crate has no `upstream/zenoh` path deps (see its
`Cargo.toml` — no `zenoh*` under `[dependencies]`), so the same
incremental-cache footgun cannot invalidate its output. The M26
wipe is scoped to the session component only.

## Fix design

Two complementary knobs, one automatic and one opt-in — layered so a
normal `npm run regen` needs no operator awareness of the failure
mode.

### 1. `regen-runtime.sh` — automatic drift-detection wipe

Reuses the M25 trigger-set fingerprint. Immediately after the tool
checks and before the cargo guards:

- Read the stored fingerprint from
  `crates/zenoh-wasm-npm-package/runtime/wasm/.baseline-hash`.
- Recompute the trigger-set fingerprint (patches + `wit/session.wit`,
  same algorithm as `scripts/regen-canary.sh`).
- If they diverge (or the stored file is missing), wipe:
    - `crates/zenoh-wasm-session-component/target/wasm32-wasip1/release/*.wasm`
    - `target/npm-package/js-out`

Wiping only the release `.wasm` (not the whole `target/` directory)
keeps the incremental caches intact — cargo will still find its
`.fingerprint/` state and dep `.rlib` artifacts. The missing output
file guarantees the `[[ ! -f "$SESSION_WASM" ]]` guard falls through
to cargo, and cargo's own compile-if-changed logic decides whether a
recompile is needed. In the failure mode this milestone guards
against (cargo saying "no recompile" when a recompile is warranted),
the fresh link at least re-invokes the linker, which is enough to
break the byte-identical trap because the input `.rlib` chain
regenerates when any transitively-changed source touches it.

### 2. `regen-runtime.sh --clean` — escalation

The last-resort operator override. Wipes:

- `crates/zenoh-wasm-session-component/target/` (the whole directory —
  drops `.fingerprint/` and `deps/*.rlib` alongside the release
  output).
- `target/npm-package/` (composed wasm + `js-out`).

Slow (~5 min full recompile of the ~500-crate upstream/zenoh tree)
but bit-exact — the escape hatch for the case where the default fast
wipe still produces byte-identical output. This is the operator's
"nuke it from orbit" button when cargo's incremental cache has
convinced itself of something wrong deep in the graph.

The default fast-path is not `--clean` because:

- Full recompile is ~5 minutes on a warm machine, ~20+ on cold.
  Regen is already a friction point in maintenance workflows; adding
  cold-recompile overhead to every regen is a regression.
- The fast wipe empirically fixes the observed failure mode (M25
  patch 0037). Escalation is only needed if a future case shows the
  fast wipe insufficient.
- `--clean` remains available and documented, so the escalation cost
  is one operator flag when needed.

### 3. `regen-canary.sh --clean` — CI-side wipe

Adds a matching flag to the canary. When the canary detects STALE
and `--clean` is passed, it additionally wipes the same session
`.wasm` + `js-out` state. Exit code stays 1 (STALE) — the wipe is a
convenience for the operator, not an auto-regen (the canary runs in
a lightweight CI job with no wasm toolchain, so it cannot invoke
`regen-runtime.sh` itself).

Use cases:

- Local diagnostic: an operator running `regen-canary.sh` locally
  after a failed CI check adds `--clean` to prep for the follow-up
  `regen-runtime.sh` invocation. Not needed strictly (regen-runtime
  now does its own drift wipe) but harmless and reduces the number
  of moving parts if the operator prefers a two-step workflow.
- A future weekly regression job (see M27 followup) that runs a full
  regen and byte-compares could use `--clean` as a preflight before
  invoking regen-runtime.

## Verification

### 1. Baseline preserved

```
bash scripts/regen-canary.sh
OK: runtime/wasm baseline is current (sha256=6202c741e814ccfa47f28318a224dd5bdb039da57d9af52864e1c8e227bd6021)
```

Zero code path touched when the fingerprint matches — the drift check
is `[[ "$_M26_CURRENT_FP" != "$_M26_STORED_FP" ]]`, which short-
circuits on a match and leaves the cargo guards, cargo invocation,
and every downstream step exactly as they were before M26.

### 2. Simulated stale-cache scenario

Steps (executed against the worktree with `regen-runtime.sh` mocked
with an early exit right before the cargo builds, so the wipe block
runs but no full 5-min recompile executes):

- Append `# noop m26 test` to
  `patches/0037-observability-config-drops-by-subscriber-cap.patch`.
- Create fake stale artifacts (a fake session `.wasm` under the
  release directory and a fake `session.js` under `js-out`).
- Run `regen-runtime.sh` without a flag → observes
  `[regen] trigger-set fingerprint drifted since last regen` +
  `[regen] wiping stale session wasm + js-out to force a fresh cargo
  relink`; the fake `.wasm` and `js-out/` are gone; the
  `target/wasm32-wasip1/` parent directory is preserved (so cargo's
  incremental caches survive).
- Rerun with `--clean` → observes
  `[regen] --clean: wiping session-component cargo target + composed
  npm output`; the whole `target/` and `target/npm-package/`
  directories are gone.
- Restore the patch → canary passes.

The M26 fingerprint helper agrees byte-exactly with `regen-canary.sh`
(both compute `6202c741…6021` on HEAD; both compute
`8c66107e…168c8` after the noop-comment patch touch — the same
`8c66107e…` also appears in the canary's STALE error).

### 3. Canary `--clean` wipe

Steps:

- Touch a patch to force STALE.
- Create fake stale `.wasm` and `js-out/` artifacts.
- Run `bash scripts/regen-canary.sh --clean` → prints
  `STALE: …` on stderr, prints `[regen-canary] wiped: …` for each
  present artifact, exit code 1. Both artifacts gone.
- Run with `--clean` a second time on the same STALE state (nothing
  to wipe) → prints `[regen-canary] --clean: no stale wasm/js-out
  artifacts to wipe`, still exits 1.

### 4. Argument-error propagation

- `regen-runtime.sh --bogus` → exit 2, prints
  `[regen] unknown argument: --bogus` and a `--help` pointer.
- `regen-canary.sh --bogus` → exit 2, prints
  `[regen-canary] unknown argument: --bogus` and a `--help` pointer.
- Both scripts document the flag under `--help`.

### 5. Baselines

Not re-run — this milestone is tooling only. `regen-runtime.sh` on
the no-drift fast path is byte-for-byte identical to pre-M26 behavior
(the drift check does not fire), so the transpiled runtime, wac plug,
jco transpile, and wasm-strip/wasm-opt outputs are unchanged. Two
suites that should be re-run if a future regression suggests
otherwise:

- `scripts/m11-cross-session-e2e.sh` — the 20/25 baseline.
- `scripts/m25-shard-cap-config-e2e.sh` — the original trigger for
  the failure mode this milestone closes.

## Files

- `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` — added
  `--clean` flag parsing, hoisted the sha256-tool discovery and
  trigger-set fingerprint helper to script top (single source of
  truth), inserted the drift-detection wipe block before the cargo
  guards, and folded the tail stamp block onto the same helper.
- `scripts/regen-canary.sh` — added `--clean` flag; on STALE, wipes
  session `.wasm` + `js-out` before exit-1.
- `docs/milestone-26-canary-cache.md` — this file.

## M27 followup

**Byte-compare regression job.** M25's canary catches
maintainer-controlled input drift (patches, WIT). M26 defends against
one cargo incremental-cache failure mode. Neither catches the
inverse: `regen-runtime.sh` runs to completion but the resulting
`runtime/wasm/session.core*.wasm` bytes have quietly drifted from
what a fresh cache would produce (toolchain-version bump, host-libc
change, wasm-opt profile drift).

A weekly (or on-demand) CI job that

1. `git clean -fdx crates/zenoh-wasm-session-component/`,
2. `regen-runtime.sh --clean` from cold,
3. `diff` the freshly-produced `runtime/wasm/session.core*.wasm`
   against the committed bytes,

would close that gap. Complications:

- Non-determinism from the toolchain (rustc + cargo-component +
  wasm-opt) may produce different bytes even from identical source.
  The M25 doc's followup already notes this — cargo-component /
  wac / jco / wasm-opt versions would need pinning (a
  `regen.toolchain.lock` alongside the patch chain) for the diff to
  be meaningful.
- Job runtime is ~5-10 min for the compile plus jco transpile; not
  a fit for the fast per-PR canary but reasonable on a weekly
  cadence.

Defer to M27 with the design choice explicit. Overlaps naturally
with the M25 doc's own "cover the wasm toolchain in the fingerprint"
followup — both point at the same weekly-job shape.
