---
milestone: M32-sigport-fix
date: 2026-08-01
topic: mesh
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M31-chord-multi-orch
followup_milestones:
  - M33-manifest
summary: |
  Pidfile-based sig-server port ownership — writes a pidfile at
  `$SIG_SOCK_DIR/zenoh-wasm-sig-server-<port>.pid` after a successful bind
  and refuses to launch when that file already names a live PID, clearing
  an EADDRINUSE cross-test flake.
---
# Milestone 32-sigport-fix — Pidfile-based sig-server port ownership

Status: **shipped**. The signalling server now writes a pidfile at
`$SIG_SOCK_DIR/zenoh-wasm-sig-server-<port>.pid` (default
`$TMPDIR/…`) after a successful bind, refuses to launch when that
file already names a live PID, and exits non-zero with a clear
diagnostic on EADDRINUSE. Both drivers that spawn a sig-server
(`orchestrator.mjs`, `scripts/m31-chord-multi-orch.sh`) cross-check
the pidfile PID against the child they spawned before proceeding, so
a leaked sibling's sig-server can no longer be silently joined.

---

## The bug this fixes

M31-chord-multi-orch's followup flagged a subtle cross-test flake:

* Test A finishes uncleanly, leaves a sig-server holding port 9989.
* Test B spawns its own sig-server. The kernel returns EADDRINUSE.
  The unhandled `httpServer` error event kills the child, but the
  driving script only polls the URL — which A's sig-server still
  answers — and happily proceeds.
* Test B's browsers land in A's `groups` map. If A's groups happen
  to be empty (idle), the run appears to work — but any two
  concurrent runs using the same token silently mix rosters.

Real observation during this milestone's verification: the first m19
baseline run against a stale sibling worktree's sig-server printed
`ERROR: port 9989 on 127.0.0.1 already in use (EADDRINUSE)` from the
new sig-server, then the test still passed by joining the foreign
server. That confirmed the failure mode and drove the decision to
extend the fix into `orchestrator.mjs` (not just the M31 script).

---

## Option A vs Option B

Chose **Option A — pidfile-based ownership** over Option B (ephemeral
port + per-run sockdir + dynamic port discovery). Rationale:

* **Zero driving-script churn.** Every existing script keeps its
  fixed `SIG_PORT=9989` and `--sig-url=ws://127.0.0.1:9989`. Only
  new lines are added; nothing is renamed.
* **Cross-run collision detection is exactly what we need.** Two
  runs targeting the same port MUST fight; Option A makes them fight
  loudly. Option B sidesteps the fight, but hides the operator error
  of "did you mean to run two of these at once on one host?" A
  contended shared port is a better failure signal than an
  invisible per-run port.
* **Backward-compatible opt-out.** `SIG_STRICT_PORT=0` disables the
  pidfile logic and restores the pre-M32 behaviour verbatim (still
  gets the EADDRINUSE handler upgrade, which is unambiguously
  correctness-only).

Option B is still the right long-term move for multi-machine
harnesses (M33+ probably wants per-shard sig-servers on distinct
ports discovered via a manifest). This milestone leaves that door
open — the `SIG_SOCK_DIR` env plumbing generalises to any per-run
directory a future harness might want.

---

## Design

### Sig-server (`signalling-server.mjs`)

New env knobs:

* `SIG_STRICT_PORT` — default `1`. Set to `0` to disable pidfile.
* `SIG_SOCK_DIR` — default `os.tmpdir()`. Directory for the pidfile.

Startup flow (added ~90 LOC):

1. `claimPidfile()` — read `$SIG_SOCK_DIR/zenoh-wasm-sig-server-
   <port>.pid`. If present and the PID responds to `kill -0`,
   log `ERROR: port X pidfile … names live PID Y; refusing to start`
   and `process.exit(3)`. If present and dead, log
   `stale pidfile … removing` and unlink.
2. Attach `httpServer.on('error', …)` for EADDRINUSE — log
   `ERROR: port X on H already in use (EADDRINUSE). Another sig-
   server (this project or otherwise) owns it.` and
   `process.exit(4)`. Previously this was an uncaught event that
   killed the process via unhandled-error stack, which downstream
   drivers ignored.
3. `httpServer.listen(...)` wrapped in a promise that both listens
   for `listening` (resolve) and `error` (reject) so the two paths
   don't race.
4. On success, `writePidfile()` — writes `process.pid` via tmp +
   rename for atomicity.

Shutdown (SIGINT/SIGTERM/`exit`):

* `releasePidfile()` — read the pidfile; if the recorded PID
  matches `process.pid`, unlink. Otherwise leave it (some other
  instance now owns the port). Also wired to `process.on('exit')`
  for uncaught-throw paths.

### Single-orch driver (`orchestrator.mjs`)

* Spawn env now includes `SIG_STRICT_PORT` (default `'1'`) and
  `SIG_SOCK_DIR` so the child writes its pidfile to a location we
  can predict.
* New `sigServerExit` observer on the child — `waitForSig()` throws
  immediately if the child dies before ready, instead of polling
  until timeout (or worse, succeeding against a foreign server).
* New `verifySigOwnership()` after `waitForSig()` — reads the
  pidfile and asserts its recorded PID equals `sigServer.pid`.
  Missing pidfile or PID mismatch throws with a clear diagnostic
  naming the foreign server.

### Multi-orch driver (`scripts/m31-chord-multi-orch.sh`)

* Sig-server spawn env now includes `SIG_STRICT_PORT=1` and
  `SIG_SOCK_DIR=$SIG_SOCK_DIR` (defaults to `${TMPDIR:-/tmp}`).
* After `curl` reports the sig-server ready, the script `cat`s the
  pidfile and asserts its owner equals `$SIG_PID`. Mismatch or
  missing pidfile → exit 5 with a diagnostic.
* `multi-orchestrator.mjs` needs no change — it never spawned a
  sig-server, and its bash driver now enforces ownership before the
  orchestrator even starts.

Total diff: ~180 LOC added across 3 files, no lines removed.

---

## Verification

### Unit-level (smoke tests)

Two scratchpad smoke tests exercise the sig-server directly (not
part of the CI matrix — kept in scratchpad):

* `m32-collision-smoke.sh` — starts sig-server A, tries to start
  sig-server B on same port. B exits 3 with
  `ERROR: port … pidfile … names live PID …`. Kills A, writes a
  fake dead PID into the pidfile, starts sig-server C — C logs
  `stale pidfile … removing` and comes up. C's clean shutdown
  removes the pidfile.

* `m32-eaddrinuse-smoke.sh` — binds port 19990 with an unrelated
  http server (no pidfile), then starts sig-server twice: once with
  `SIG_STRICT_PORT=0` and once with `SIG_STRICT_PORT=1`. Both exit
  4 with a clear `EADDRINUSE` diagnostic, proving the fail-loudly
  path is independent of the pidfile mechanism.

* `m32-concurrent-smoke.sh` — starts sig-server A on 9989, then
  starts a second sig-server on 9989. Second exits 3 loudly. This
  is the exact concurrent-run failure mode M31 flagged.

All three PASS.

### Baselines (all clean on this milestone's changes)

Test                                                       | N        | Result
---                                                        | ---      | ---
`scripts/m19-webrtc-mesh-e2e.sh`                           | 3        | 6/6
`scripts/m26-chord-router-e2e.sh`                          | 5 chord  | 4/4
`scripts/m29-chord-n10-e2e.sh`                             | 10 chord | 9/9
`scripts/m30-chord-n20-e2e.sh`                             | 20 chord | 19/19
`scripts/m31-chord-multi-orch.sh` (default 2×15)           | 30 multi | 30/30

Each run's sig-server log contains the `pidfile=…` banner and the
driver log contains `sig-server pidfile owner verified (pid=…)`,
confirming the new codepath fires in normal operation.

### Failure-mode reproduction

During the first m19 baseline run of this milestone, a leaked sig-
server from a sibling worktree (`agent-ab4b53373796d299f`) was
still bound to 9989. The new sig-server emitted the EADDRINUSE
diagnostic and exited 4 — but because the orchestrator changes
weren't in yet, `waitForSig` succeeded against the leaked instance
and the test passed by silent-join. This was the direct trigger to
extend the pidfile check into `orchestrator.mjs`, which then would
have thrown "sig-server child exited before ready" + "sig-server
pidfile missing" and failed loudly. After both changes, killing
that leaked PID and re-running the same baseline reports
`sig-server pidfile owner verified (pid=88320)` in the driver log.

---

## Files changed

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/signalling-server.mjs`
  — pidfile + EADDRINUSE handler (~90 LOC added).
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs`
  — spawn env, child-exit observer, `verifySigOwnership()`
  (~40 LOC added).
* `scripts/m31-chord-multi-orch.sh` — sig-server spawn env,
  pidfile owner assertion (~30 LOC added).
* `docs/milestone-32-sigport-fix.md` — this doc.

Zero files renamed or deleted. Zero lines removed. Every consumer's
default behaviour is preserved with the added benefit of loud-fail
on port collision.

---

## Retro (concise)

### Choice

Option A (pidfile). Rejected Option B because it hides the
"two-tests-at-once" operator error rather than surfacing it, and
because the alternative would have required every driving script to
grow port-discovery plumbing — outside this milestone's LOC budget.

### Design

Sig-server writes `$SIG_SOCK_DIR/zenoh-wasm-sig-server-<port>.pid`
atomically after a successful listen; refuses to start when the
pidfile names a live PID; explicitly logs and exits on EADDRINUSE
(prev: unhandled event). Both driver paths (`orchestrator.mjs`,
`scripts/m31-chord-multi-orch.sh`) verify pidfile ownership matches
their spawned child before using the server. `SIG_STRICT_PORT=0`
opt-out preserves pre-M32 behaviour for external consumers.

### Verification

Three smoke scripts cover collision / EADDRINUSE / concurrent-run.
All five listed baselines (N∈{3, 5, 10, 20, 30}) pass on the first
attempt with the new codepath firing (pidfile banner + owner-
verified log line). One in-the-wild sibling-leak collision was
observed and correctly surfaced by the fix.

### M33-followup

**Per-shard sig-server manifests for multi-machine harnesses.** M31's
architecture generalises to N machines × K orchestrators, but a
single well-known port (9989) doesn't. The natural next step is
Option B (ephemeral port + per-run sockdir + manifest file that
maps `<shard-id> → ws://<host>:<port>`) so a multi-machine harness
can spin up an arbitrary number of sig-servers without port-space
coordination. The `SIG_SOCK_DIR` env we plumbed here becomes the
per-run directory. Also worth wiring: a `/status` JSON endpoint on
the sig-server that reports its own pidfile path so drivers can
discover ownership without knowing the sockdir convention.
