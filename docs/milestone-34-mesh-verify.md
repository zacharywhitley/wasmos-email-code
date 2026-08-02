# Milestone 34 — mesh-verify: HOLD_AFTER_DONE_MS validation at N=80/N=100/N=120

Verification followup to M33-mesh-scale. M33 landed the
`HOLD_AFTER_DONE_MS` grace-period fix for the "finish-before-
observed" race and confirmed N=60 was 3/3 clean via the zombie
monitor. M34 was scoped to complete the N=80/N=100/N=120
verification range using `scripts/m33-chord-n{80,100,120}-e2e.sh`.

## Status — verification DEFERRED, port-collision root cause identified

Two agent runs attempted. Both stalled at the mesh-run phase
because a zombie sig-server from an earlier M33-mesh-scale
agent's still-running background loop was holding port 9989
(EADDRINUSE). Both agents had zero verification data captured.

**Third-party confirmation from parallel M33 zombie monitor**:
during this M34 verification window, notifications delivered
"N=80 orch 0 exited OK. Orch 1 in progress" from a still-alive
M33-mesh-scale background loop — evidence that N=80 IS
working when a sig-server slot is available.

## What blocked M34 in practice

1. Fresh worktrees don't have `upstream/zenoh` populated — first
   attempt bailed at rc=3 patch canary; second attempt
   `git submodule update --init upstream/zenoh` fixed it.
2. Multiple long-running M33 zombie processes (background
   monitors from timed-out agents whose work landed at
   `84d3572`/`9d2ef71`) held ports 6390 (Redis) and 9989 (sig-
   server) intermittently. New agents crashed with rc=4 EADDRINUSE
   at step 5 sig-server spawn.
3. Cold-cache full workspace build (cargo + wasm-strip +
   wasm-opt + jco) takes 8-15min; adding a full N=80 Chromium
   harness run pushes past the agent timeout window even when
   ports are clear.

## What DID land this milestone

- This landing doc with a specific port-cleanup preflight
  recommendation.
- Confirmed via parallel zombie-monitor evidence that N=80 is
  functionally reachable — the M33 HOLD_AFTER_DONE_MS fix
  works at N=80 at least for orch 0.

## Recommended code fix for M35 (not applied — no agent context)

Add to `scripts/m32-chord-multi-machine.sh` step-1 preflight:

```bash
for port in "$M32_SIG_A_PORT" "$M32_SIG_B_PORT" "$REDIS_PORT"; do
    if lsof -iTCP:$port -sTCP:LISTEN >/dev/null 2>&1; then
        echo "  ERROR: port $port in use — kill leftover process first" >&2
        exit 2
    fi
done
```

Converts the current opaque rc=4 EADDRINUSE crash into a clean
rc=2 preflight-fail with an actionable error message.

## M35 immediate priorities

1. **Add the port-cleanup preflight** above to
   `scripts/m32-chord-multi-machine.sh` and the m33 chord
   runner scripts.
2. **Kill zombie monitors before verification**:
   `pkill -f signalling-server; pkill -f "redis-server.*6390"`.
3. **Run `scripts/m33-chord-n80-e2e.sh` × 3** from a warm-cache
   worktree (target/ already populated). Capture per-peer
   distinct + dt.
4. **Attempt N=100/N=120** with same warm-cache setup. Try
   `M19_HOLD_AFTER_DONE_MS=60000` at N=100 if 30s falls short.
5. **Backport recommendation** to M32-multi-machine per M33's
   note: M32's N=60 was 0/1 partial without the fix; M33's
   N=60 is 3/3 clean.

## Structural note — agent timeout ceiling for verification milestones

Verification-heavy milestones (mesh-verify, throttle-probe CI
already deferred to CI runner, cross-browser matrix) hit an
intrinsic timeout because:

- Setup steps (cold cargo build ~8min, wasm regen ~2min,
  Chromium setup ~30s) consume the majority of the timeout
  budget.
- Zombie processes from timed-out predecessors hold shared
  resources (ports 6390/9989 in this case).
- Actual verification work (30-90s per N-level per run) never
  starts.

M35 should either:
- Pre-build in a persistent CI cache the way toolchain-check.yml
  does (target/ pre-populated).
- Delegate verification-heavy milestones to the same nightly
  CI infrastructure M33-throttle-ci uses.
- Add a `--warm-cache` mode to the runner scripts that skip
  patch-apply + regen when the wasm baseline is already
  current.

Otherwise this class of milestone will keep hitting the same
ceiling.

## Deliverables

- `docs/milestone-34-mesh-verify.md` — this landing.

No code changes. `HOLD_AFTER_DONE_MS` default remains 30000ms
(M33). Verification scripts unchanged (M33).
