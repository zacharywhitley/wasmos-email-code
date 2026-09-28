---
milestone: M25-regen-canary
date: 2026-08-01
topic: ci
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M23-epoch-reset
  - M24-rate-reset
followup_milestones:
  - M26-toolchain-check
  - M26-canary-cache
summary: |
  `regen-canary.sh` runtime-baseline drift check — a fast fingerprint gate
  over `patches/*.patch` + `wit/session.wit` that catches the class of bug
  where a new patch lands without a matching runtime regeneration.
---
# Milestone 25 — `regen-canary.sh` runtime-baseline drift check

**Status:** Shipped. Tooling + CI wiring only; no source changes to
patches, WIT, or the transpiled runtime.

## Background

M23-epoch-reset (commit `daa867d`) landed a new
`resetPutStatsAtEpoch` WIT method and a matching patch
(`0032-put-stats-reset-epoch.patch`) but the transpiled runtime under
`crates/zenoh-wasm-npm-package/runtime/wasm/` was NOT regenerated in
the same commit. The wrapper compiled clean because the wrapper
carries its own `warn-once + no-op` fallback for pre-M23 runtimes, so
the smoke tests kept passing while every live-router assertion for
`resetEpoch === Nn` was quietly reduced to the trivial `0n` case.

The gap survived four commits (`daa867d` → `f1e019c` → `a42f6d5` →
`c3f6682`) until M24-rate-reset's baseline verification found that
`runtime/wasm/session.js` did not carry the `resetPutStatsAtEpoch`
method the wrapper needed. M24-rate-reset regenerated the runtime
(commit `c3f6682`) to restore parity, and flagged M25:

> A CI check that fails when `patches/*.patch` or `wit/session.wit`
> change without a matching `runtime/wasm/session.core3.wasm` bump
> would have caught the gap at PR time.

M25 delivers that check.

## Design

### Trigger set

Two inputs are hashed:

- Every applied patch (`patches/*.patch`). Files with the `.designed`
  suffix are experimental drafts the maintainer has not yet applied
  to the submodule (see `patches/0024-*.patch.designed`); they do
  NOT shape the built wasm and are excluded from the fingerprint by
  the glob itself. Applying a `.designed` patch (dropping the
  suffix) automatically enrols it in the trigger set the next time
  the canary runs.
- `wit/session.wit`. The WIT surface that shapes the transpiled
  `session.js` / `session.d.ts` bindings. Sibling WIT files
  (`wit/link-*.wit`, `wit/clock.wit`, `wit/random.wit`,
  `wit/zenoh-runtime.wit`) are consumed by host-impl / wasmtime host
  harnesses that live outside the npm-packaged runtime, so a change
  to them does not require a `runtime/wasm/` bump. The canary would
  need extending if a future milestone starts binding another WIT
  file into the shipped runtime; the check is intentionally narrow
  and errs on the side of no false positives from unrelated WIT.

### Hash algorithm

```
fingerprint = sha256(
    sort(
        sha256("patches/0001-*.patch"),
        sha256("patches/0002-*.patch"),
        ...,
        sha256("wit/session.wit")
    )
)
```

Each file contributes its `sha256sum` output (`<hash>  <path>`) — the
path prefix is intentional: a rename with byte-identical content
still flips the fingerprint (which is the correct behaviour because
a renamed patch changes the apply order under the numeric-prefix
convention that `regen-runtime.sh` relies on). The outer sort makes
the manifest order-independent across shells and filesystems that
might glob-expand differently.

Sha256 rather than xxhash / crc32 because it's on every base
install (`sha256sum` on Linux CI runners, `shasum -a 256` on macOS)
with no extra install step, and collision resistance is a
convenient property even though the input space is small — no
attacker model here, just "make it obvious that this fingerprint is
a content check".

Not sha256 of the wasm bytes themselves because those change on
every toolchain (cargo-component / wac / jco / wasm-opt) version
bump even when the source is identical; that would produce
false-positive STALE on any developer refresh that reinstalls the
component toolchain. The trigger-set hash is a proxy for "the
inputs the maintainer controls have moved", which is the actual
policy signal.

### Stored fingerprint location

`crates/zenoh-wasm-npm-package/runtime/wasm/.baseline-hash` — a
single-line text file adjacent to the wasm baseline, committed to
git as part of the runtime. Placing it in the same directory as the
generated artefacts means a `rm -rf runtime/wasm && cp js-out/`
sequence naturally drops the stale hash file, so the canary defaults
to STALE ("bootstrap needed") until `regen-runtime.sh` writes a fresh
one — a fail-safe.

### False positives / negatives

**False positives (canary fails but runtime is functionally
current).** Two paths:

1. A patch is reformatted (trailing whitespace, LF/CRLF flip)
   without a semantic change. The fingerprint flips even though a
   fresh `regen-runtime.sh` would produce byte-identical output.
   Cost: one wasted regen. Acceptable — a whitespace-only patch
   edit should be rare and the CI signal is the correct one ("your
   patch changed; did you rebuild?").
2. A comment-only edit to `wit/session.wit`. Same story: WIT
   comments do not affect the transpiled `session.js` shape, but
   the fingerprint moves. Cost: one wasted regen.

**False negatives (canary passes but runtime IS stale).** Three
paths, all deliberately out of scope:

1. Upstream Zenoh submodule content moved without a patch update.
   The canary only looks at the patch text, not the target files.
   Rationale: the submodule pin is a separate baseline (see
   `upstream/zenoh` commit sha in the workspace `Cargo.toml`); a
   submodule bump is a distinct maintainer intent that already
   requires a regen by convention.
2. The wasm toolchain (cargo-component, wac, jco, wasm-opt) moved
   its own version. Same story: this would flip the transpiled
   bytes but is out of the maintainer's controlled surface. The
   canary would false-negative on a toolchain-only baseline drift.
   Acceptable — toolchain bumps are infrequent and always
   accompanied by an explicit maintainer regen.
3. Sibling WIT files (`link-*`, `clock`, `random`) — see the
   trigger-set rationale above. A change there does not affect the
   shipped runtime.

The failure mode M25 is guarding against is the specific one M23
hit: patch + WIT edits landed without a matching runtime bump. The
false-negative set is comfortably narrower than the win.

## Tooling changes

### `scripts/regen-canary.sh` (new)

Repo-root executable. Contract:

- Exit 0 with `OK: runtime/wasm baseline is current (sha256=…)` when
  the fingerprint matches.
- Exit 1 with `STALE: runtime/wasm/ needs regeneration via
  crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` when it
  does not, printing both expected and current fingerprints so a
  developer can diff.
- Exit 1 with `STALE: … baseline hash file missing` when the hash
  file does not exist. Interpreting missing-file as STALE (rather
  than bootstrap-silently) means a fresh clone that somehow lost the
  file cannot silently pass — the developer sees the same failure a
  real drift would produce and reruns `regen-runtime.sh`.
- Exit 2 on preflight failure (`sha256sum` / `shasum` both missing,
  or no `patches/*.patch` files at all). Distinguishing preflight
  from STALE lets CI treat "the check itself is broken" differently
  from "the check said no".

### `crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh` (extended)

A small block appended after the runtime-copy step recomputes the
same fingerprint and writes it to `.baseline-hash` in the freshly
regenerated `runtime/wasm/` directory. The hash algorithm is
duplicated between the two scripts (rather than sourced from a
shared helper) because both scripts are self-contained bash and
introducing a sourced library would trade off deploy simplicity for
DRY. Any future divergence is guarded by the smoke test at the end
of this document.

## CI wire-up

`.github/workflows/ci.yml` — added a new `regen-canary` job that
runs on every trigger (push, pull_request, workflow_dispatch), with
no submodule checkout and no toolchain install (`ubuntu-latest` + a
single `checkout@v4` + `bash scripts/regen-canary.sh`; ~10 s
wallclock). The other three CI jobs (`package`, `e2e-node`,
`e2e-browser`) each added `needs: regen-canary` so a STALE baseline
short-circuits the whole workflow before spending ~5-10 min on cargo
+ npm.

`.github/workflows/publish.yml` — added a `Check wasm baseline is
current` step to the existing `verify` job (which already gates the
`e2e` and `publish` jobs). Publishing a stale runtime to npm is the
worst failure mode this workflow can produce (external consumers
pinning a broken tag), so the canary is a hard preflight on the
publish path.

## Verification

1. **Bootstrap.** `bash scripts/regen-canary.sh` on `HEAD` → prints
   `OK: runtime/wasm baseline is current (sha256=e43e04357e…)`.
2. **Stale patch.** Append a comment line to
   `patches/0034-orchestrator-accept-connect-interleave.patch` → the
   canary prints `STALE: …` with both fingerprints and exits 1.
   Reverting the touch restores the pass.
3. **`.designed` isolation.** Appending a line to
   `patches/0024-…patch.designed` does NOT flip the fingerprint
   (the glob excludes it) — verified.
4. **Stamp round-trip.** After the stale-patch touch, running the
   fingerprint-stamp block from `regen-runtime.sh` (without a full
   wasm rebuild — the toolchain isn't installed in this worktree)
   writes the new fingerprint to `.baseline-hash` and the canary
   passes. This validates the two hash algorithms produce the same
   value.
5. **Baseline preserved.** `scripts/m11-cross-session-e2e.sh` still
   returns `20/25 samples received` (its M11 documented value); no
   change to runtime bytes or wrapper behaviour.

## Follow-up for M26

**Cover the wasm toolchain in the fingerprint.** M25's canary
protects against maintainer-controlled input drift (patches, WIT)
but is blind to toolchain drift (cargo-component, wac, jco,
wasm-opt version bumps that regenerate different bytes from
identical source). An expanded canary could also stamp
`cargo-component --version`, `wac --version`, `jco --version`,
`wasm-opt --version` at regen time and check them on the canary
side. Complication: the CI job would need those tools installed to
read the versions, which negates the "fast lane" property of the
current job (no toolchain, ~10 s). The pragmatic answer is
probably a separate weekly job that reruns the full regen in CI
and compares byte-for-byte against the committed `runtime/wasm/`,
rather than extending the fast fingerprint. Deferred to M26 with
the design choice explicit.
