# Option E Phase 2 — multi-repo baseline state

**Status:** no stable baseline available today (2026-08-25). Investigation
below establishes the timeline + interlock, so a future session can
either wait for peer WIP convergence or roll back four repos in concert
to reach the Aug 17 known-good state.

## Repos in scope

Option E's transpile pipeline spans four repos:

| Repo | Role |
|------|------|
| `~/git/cognition` | `scripts/transpile-runtime-ort.sh`, smoke crate, bench harness |
| `~/git/wit-js-bindgen` | The transpiler binary (`target/release/wit-js-bindgen`) + emitted transport bindings |
| `~/git/wasm-cm` | The `wasmcm_runtime_guest.wasm` binary (bundled into composed .runtime.wasm) |
| `~/git/onnxruntime-wasm` | The composed ORT-wasm `.wasm` binary consumed by the smoke |

## Current SHAs (2026-08-25 evening)

| Repo | Current SHA | Description |
|------|-------------|-------------|
| cognition | `ae83f232` | today's HEAD; layered-blocker doc landed |
| wit-js-bindgen | `1a3d87a` | V23 borrow-vs-own split (peer batch-22 fixup-11 era) |
| wasm-cm | `53fcaf9` | task-38 empty-string realloc fix (past host-call-v2 default-on) |
| onnxruntime-wasm | `45c8710` | Path A ORT+XNNPACK gates (past XNNPACK amalgam blocker) |

## The critical interlock — wasm-cm host-call-v2 default-on

wasm-cm commit **`3b459ad` (2026-08-18 22:04 EDT)** landed
`feat(runtime-guest,adr-017): land path (b) — WIT-typed host-call-v2
dual, flip default ON`. After this commit, ANY `wasmcm_runtime_guest.wasm`
built from wasm-cm main requires the wasmos-browser transport-impl
runtime to wire `wasmos:host/embedder-callbacks::host-call-v2`.

**wit-js-bindgen's transport-impl doesn't wire host-call-v2 yet** (per
Fork #4 investigation this session). Peer's active batch-22 fixup-11
WIP covers this — no ETA visible.

**Consequence:** any composed adopt.wasm using a post-Aug-18-22:04
wasm-cm runtime-guest fails at `bootRuntimeGuest` with:
```
module declares wasmos:host/embedder-callbacks@0.1.0::host-call-v2
which is not implemented by transport/embedder-callbacks bindings
```
BEFORE reaching any Option E-specific error like `sink_bytes=0`.

## The three failure modes observed today

| Pin combo | Symptom |
|-----------|---------|
| wit-js-bindgen `4232ce4` (Aug 17) + current everything else | `outcome=threw "unreachable"` (deeper drift; the wit-js-bindgen output can't parse post-Aug-18 wasm-cm runtime-guest ABI) |
| wit-js-bindgen `3e8b7cd` (V19, Aug 22) + current everything else | `outcome=threw "Cannot convert undefined to a BigInt"` |
| wit-js-bindgen `1a3d87a` (V23, Aug 22 default) + current everything else | `outcome=threw "Cannot convert undefined to a BigInt"` |

Each failure fires at instantiation / boot, **not** at `sink_bytes=0`.
The actual Option E blocker (guest returns Ok, writes 0 bytes) is
GATED by these upstream drift issues.

## What "Aug 17 known-good state" would require

Rolling back four repos:

- cognition: pre-2026-08-25 (before b4ecc86 pin enforcement; earlier
  session state that produced `sink_bytes=0 outcome=unexpected-shape`).
  Roll to `f6877d1` (V19 re-pin, 2026-08-22 07:45) or earlier
  chore(adopt/option-e) commit.
- wit-js-bindgen: `4232ce4` (2026-08-17 or the LAST commit before wasm-cm
  host-call-v2 default-on at 2026-08-18 22:04).
- wasm-cm: pre-`3b459ad` (before 2026-08-18 22:04). Prior commit is
  `4ddbe33` (2026-08-18 17:41, rec #5 measurement plan).
- onnxruntime-wasm: pre-`45c8710`, pre-`f6da90a`; most likely peer's
  main at wherever V19 was written against. Cognition's re-pin commits
  don't document the corresponding ORT-wasm SHA.

**No commit anywhere in cognition captures the multi-repo pin.** The
`re-pin` commits only stamp wit-js-bindgen SHAs. Future re-pins should
also stamp wasm-cm + ORT-wasm SHAs to enable proper rollback.

## Actionable follow-ups (priority-ordered)

1. **Wait for peer to complete host-call-v2 wiring** in wit-js-bindgen
   transport-impl. Peer's batch-22 fixup-11 WIP covers this. Once
   landed, current V23 pin should be re-attempted — probably back to
   the `sink_bytes=0` blocker.

2. **~~Extend cognition re-pin commit template~~ SUPERSEDED by 3.**
   With per-provider pin manifests stamped on every recompose
   (cognition `6319ae9`) and the `verify-runtime-pin.sh` rollback
   helper (`dc885e2`) reading them back, the audit trail lives in
   `web/public/runtime/*.pin.json` files that saved bench artifacts
   carry alongside their `.wasm`. The commit-message template would
   have been a one-shot capture at re-pin time; the manifest is a
   per-compose capture that survives across arbitrary rebuilds. A
   `chore(adopt/option-e): re-pin ...` commit message referencing
   the manifest is still nice as a convention but the mechanical
   audit trail no longer depends on it.

3. **~~Or land per-adopt-provider pin manifests~~ DONE.** Cognition
   commit `6319ae9`. New helper
   `scripts/lib/runtime-pin-manifest.sh` records cognition +
   wit-js-bindgen + wasm-cm + onnxruntime-wasm HEAD SHAs + dirty
   bits alongside the composed artifact's own sha256/size to
   `web/public/runtime/<provider>.pin.json` on every recompose. Both
   `compose-runtime.sh` and `compose-wasi-nn-ort-smoke.sh` write it.
   Manifest is gitignored (volatile by design).

4. **Roll back rehearsal** — attempt the Aug 17 baseline once
   (via git checkouts across four repos), verify it produces
   `sink_bytes=0 outcome=unexpected-shape`, then Phase 2 debug can
   actually target that state. Won't be doable while wasm-cm work-tree
   has uncommitted changes.

   Tooling landed in `dc885e2`:
   `scripts/verify-runtime-pin.sh <path-to-provider.pin.json>` compares
   the current four-repo state against a saved pin manifest and
   prints ready-to-run `git checkout` incantations for each SHA
   mismatch. Exit code 0 = safe to recompose, 1 = rollback needed.
   Blocker on this item is now only the wasm-cm work-tree cleanup,
   not the mechanical git-checkout dance.

## Phase 2 (sink_bytes=0 debug) plan — for when baseline is available

Per prior fork's 3-step plan + Phase 2 additions from this fork's
directive:

1. Add call counters to transpile bag's `stream-stdout-write`,
   `stream-stderr-write`, `proc-exit` in
   `web/test/bench-runtime-wasi-nn-ort-transpile.mjs`. Log
   `stdout_calls=<n>` etc. on the RUN: line.

2. Instrument smoke `run()` in
   `crates/wasi-nn-ort-mobilenet-smoke/src/lib.rs` with
   `eprintln!("SMOKE reached line X")` markers at every significant
   step + before each `return`. Rebuild + recompose + retranspile
   (with the correct multi-repo pin) + rerun bench.

3. Correlate: which markers appear in stderr? Which primitives
   received calls? The gap between last-marker and 0-writes tells us
   whether the guest is dying silently, returning early, or writing
   through an unwired channel.

## Cross-references

- `docs/wasi-p2-filesystem-stat-at-gap.md` — Fork #4 finding on
  wasm-cm host-call-v2 layered blocker.
- `docs/wasmcm-interpreter-replacement-option-e-*-landing.md` — the
  landing docs for phases 2ℓ.10 / 2ℓ.11.
- `~/.claude/projects/-Users-zacharywhitley-git-cognition/memory/
  option_e_deployment.md` — memory record of Option E timeline.
- Cognition commits `0b9811b`, `f6877d1`, `f071f26`, `1c44723`,
  `127631b`, `21de9da`, `29ce9fb`, `427840b` — the wit-js-bindgen
  re-pin sequence.
