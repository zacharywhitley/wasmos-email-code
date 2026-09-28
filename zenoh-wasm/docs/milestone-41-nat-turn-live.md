---
milestone: M41-nat-turn-live
date: 2026-08-02
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m41-nat-turn-local.sh
examples:
prerequisite_milestones:
  - M39-nat-impl-phase2
followup_milestones:
summary: |
  Closes the M39-nat-impl-phase2 followup on real TURN server
  verification. Ships `scripts/m41-nat-turn-local.sh` — spins up a
  local coturn on 127.0.0.1:3478 with test-user credentials, runs a
  real TURN allocation from `turnutils_uclient` through the coturn
  relay to a `turnutils_peer` echo server, and asserts three
  `Received relay addr` surfaces + a 6-message packet round-trip.
  Also extends `harness/ice-config.mjs` with
  `getIceTransportPolicy(env)` (reads `M19_ICE_RELAY_ONLY=1` →
  returns `'relay'`), threaded through orchestrator + driver as
  `?iceTransportPolicy=relay` so a browser-side run can force TURN
  to be the ONLY path considered by ICE. No real TURN service is
  ever contacted; all credentials are dummy loopback values.
---
# Milestone 41 — NAT impl live TURN verification

Status: **shipped**. Closes the M39-nat-impl-phase2 followup on real
TURN server verification: Phase 2 verified the `buildIceServers`
shape only (dummy `example.com` credentials, seven-case env-config
assertion script); no real TURN server was contacted, no real
allocation was observed. M41 stands up a local coturn on
`127.0.0.1:3478` with `test-user` / `test-password` credentials, runs
`turnutils_uclient` against it end-to-end, and asserts the RFC 8656
`XOR-RELAYED-ADDRESS` attribute surfaces on the response + packets
actually flow through the relay port to a `turnutils_peer` echo
server.

## Scope

What ships:

* `scripts/m41-nat-turn-local.sh` — three-case verification script:
  * **Case 1 (shape)** — env line
    `M19_TURN_URLS=turn:127.0.0.1:3478 M19_TURN_USERNAME=test-user
    M19_TURN_CREDENTIAL=test-password M19_ICE_RELAY_ONLY=1`
    produces the exact `RTCIceServer[]` +
    `iceTransportPolicy: 'relay'` shape the driver will pass to
    `new RTCPeerConnection`.
  * **Case 2 (shape)** — same env line WITHOUT `M19_ICE_RELAY_ONLY`
    yields `iceTransportPolicy: undefined` (default `all`).
  * **Case 3 (LIVE)** — spins up coturn + `turnutils_peer`, runs
    `turnutils_uclient -s -u test-user -w test-password …`, asserts
    at least one `Received relay addr: 127.0.0.1:<PORT>` line
    (RFC 8656 §7.2 XOR-RELAYED-ADDRESS surface) and at least one
    `tot_recv_msgs=N` where `N > 0` (proof the peer server echoed
    packets back through the allocated relay port). Cross-checks
    coturn's own log for a `session ` line count > 0.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/ice-config.mjs`
  — adds `getIceTransportPolicy(env)`. Reads `M19_ICE_RELAY_ONLY`,
  returns `'relay'` when `=1`, else `undefined`.
* `harness/orchestrator.mjs` — reads `M19_ICE_RELAY_ONLY` via
  `getIceTransportPolicy` and threads through as
  `?iceTransportPolicy=relay` URL parameter on the browser URL.
* `harness/driver.js` — parses `iceTransportPolicy` URL parameter,
  validates against the WebRTC spec's two legal values (`'all'` /
  `'relay'`), and passes to `new RTCPeerConnection({ iceServers,
  iceTransportPolicy })` when present. Absent → constructor gets
  the pre-M41 `{ iceServers }` object shape (WebRTC treats missing
  as `'all'`).
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` — one
  additional log line `m41: iceTransportPolicy=<value>` emitted at
  boot when the URL parameter is set.

What did NOT ship:

* Browser-driven TURN verification. The M41 assertion path uses
  `turnutils_uclient` — coturn's built-in TURN client — as the
  peer surrogate. This exercises RFC 8656 allocation +
  CreatePermission + Send/Data indications, the same protocol
  operations WebRTC's ICE machinery would drive in the browser.
  Running the M19 mesh (`scripts/m19-webrtc-mesh-e2e.sh`) with
  `M19_ICE_RELAY_ONLY=1 M19_TURN_URLS=turn:127.0.0.1:3478
  M19_TURN_USERNAME=test-user M19_TURN_CREDENTIAL=test-password`
  and a browser peer's `getStats()` producing a `relay`-type
  local-candidate would be the next-tier proof; the harness is
  now wired for it end-to-end but that manual smoke was not
  automated in this landing (requires Chromium + a running
  coturn, both operator-managed).
* Public TURN service integration test. All URLs / credentials in
  the shipped script are literal loopback / dummy values.
  Operators re-run against a real TURN service by editing the two
  `M41_TURN_*` env-var defaults or exporting the equivalent
  `M19_TURN_*` env vars and setting `M41_SKIP_COTURN=1`.

## Env config

M41 introduces ONE new env var, consumed by `ice-config.mjs`,
threaded through orchestrator → URL → driver:

| Var | Default | Meaning |
| :--- | :--- | :--- |
| `M19_ICE_RELAY_ONLY` | (unset — `all` transport policy) | `1` forces `iceTransportPolicy: 'relay'` on `RTCPeerConnection` — filters out host + srflx candidates so the ONLY pairing path is through a TURN allocation. Used to prove TURN is on the wire. |

The M41 script itself accepts a few operator-side knobs (all default
to the same loopback values shipped in git):

| Var | Default | Meaning |
| :--- | :--- | :--- |
| `M41_TURN_PORT` | `3478` | coturn listener port on 127.0.0.1. |
| `M41_PEER_PORT` | `3480` | `turnutils_peer` echo-server port on 127.0.0.1. |
| `M41_RELAY_MIN_PORT` / `M41_RELAY_MAX_PORT` | `49160` / `49200` | Bounded UDP relay port range for reproducibility. |
| `M41_TURN_REALM` | `m41.local` | coturn realm for long-term-auth. |
| `M41_TURN_USER` / `M41_TURN_PASS` | `test-user` / `test-password` | Dummy credentials the ice-config carries and coturn accepts. **Never swap for real credentials** — see credential hygiene below. |
| `M41_SKIP_COTURN` | `0` | Set `1` when running against an operator-provided coturn already listening on 127.0.0.1:$M41_TURN_PORT (the script skips spin-up and runs only the shape + uclient cases). |
| `LOG_DIR` | (fresh mktemp) | Directory for per-case log capture. |

## Runbook

### Local coturn + verification (default path)

Preconditions: `coturn` installed. On macOS:

```bash
brew install coturn
```

On Debian / Ubuntu:

```bash
apt install coturn
```

Then:

```bash
scripts/m41-nat-turn-local.sh
```

On success the script emits three per-case blocks and a final
summary. Sample output:

```
[m41-e2e] repo root: <REPO_ROOT>
[m41-e2e] log dir:   /var/folders/.../m41-nat-turn-XXXXXX.<HASH>
[m41-e2e] turnserver:       /opt/homebrew/bin/turnserver
[m41-e2e] turnutils_uclient: /opt/homebrew/bin/turnutils_uclient
[m41-e2e] turnutils_peer:   /opt/homebrew/bin/turnutils_peer
[m41-e2e] case 1: env → M41 relay-only iceServers + iceTransportPolicy shape
  ok   shape-relay-only
       resolved (redacted): [{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:127.0.0.1:3478"],"username":"<TURN-USERNAME>","credential":"<TURN-CREDENTIAL>"}]
       iceTransportPolicy: relay
       logs: ice-config: STUN entry with 1 url(s) | ice-config: TURN entry with 1 url(s), credentials <redacted>
[m41-e2e] case 2: env → default iceTransportPolicy=undefined (all)
  ok   shape-default-policy
       resolved (redacted): [{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:127.0.0.1:3478"],"username":"<TURN-USERNAME>","credential":"<TURN-CREDENTIAL>"}]
       iceTransportPolicy: undefined
       logs: ice-config: STUN entry with 1 url(s) | ice-config: TURN entry with 1 url(s), credentials <redacted>
[m41-e2e] case 3: LIVE — coturn spin-up + real TURN allocation
  ok   live-turn-alloc
       relay-addr surfaces: 3 (expected >= 1)
       first relay-addr line (port redacted): 0: (18446744073709551615): INFO: IPv4. Received relay addr: 127.0.0.1:<PORT>
       packet-flow proof: tot_recv_msgs=6
       coturn server-side sessions: 59

m41-nat-turn-live: 3/3 cases pass (2 shape + 1 live TURN allocation)
```

### coturn config used

```
--listening-port=3478
--listening-ip=127.0.0.1
--relay-ip=127.0.0.1
--min-port=49160
--max-port=49200
--realm=m41.local
--user=test-user:test-password
--fingerprint
--lt-cred-mech
--no-tls
--no-dtls
--no-cli
--allow-loopback-peers
--verbose
```

Notes:
* All-loopback listener + relay so no packet ever leaves the
  machine; no reflexive IP is observed.
* `--allow-loopback-peers` is required for the `CreatePermission`
  step against a 127.0.0.1 peer — coturn refuses loopback peer
  permissions by default (defence against a public-facing coturn
  being used to reach loopback services). Safe for M41 because
  the ONLY caller is a same-machine test client; coturn logs a
  warning to that effect.
* `--verbose` surfaces per-session `session ` log lines so the
  server-side cross-check has something to grep for.

### Fallback path (coturn unavailable)

When neither `turnserver` nor the Homebrew keg-only path
`/opt/homebrew/opt/coturn/bin/turnserver` is on the machine the
script downshifts:

```
[m41-e2e] coturn binaries not found on PATH — falling back to shape-only assertions
[m41-e2e]   install with: brew install coturn   (macOS)
[m41-e2e]                 apt install coturn    (Debian/Ubuntu)
...
[m41-e2e] case 3: LIVE — SKIPPED (LIVE_MODE=0 M41_SKIP_COTURN=0)
         install coturn and re-run to enable the live TURN allocation assertion

m41-nat-turn-live: 2/2 shape cases pass (LIVE mode SKIPPED)
```

The two shape cases still pass (they only need `node`). Operators
who cannot install coturn (locked-down CI, no root, etc.) can:
* Re-run against an operator-provided coturn already listening on
  loopback via `M41_SKIP_COTURN=1`.
* Point the M41 flow at a real public TURN service by setting the
  M19_* env vars and `M41_SKIP_COTURN=1` (see next section).

### Re-run against a real public TURN service

The M41 script's `M41_SKIP_COTURN=1` flag skips the local coturn
spin-up but still runs the live `turnutils_uclient` case against
whatever TURN server is listening on `127.0.0.1:$M41_TURN_PORT`.

For a real public TURN service you would NOT run the M41 script
directly (its `turnutils_uclient` is hard-coded to 127.0.0.1).
Instead, use the M19 mesh runbook with the env-var swap:

```bash
export M19_TURN_URLS='turn:turn.<your-service>.example:3478'
export M19_TURN_USERNAME='<your-username>'
export M19_TURN_CREDENTIAL='<your-credential>'
export M19_ICE_RELAY_ONLY=1
scripts/m19-webrtc-mesh-e2e.sh
```

The orchestrator logs (with credentials redacted):

```
[orchestrator/ice] ice-config: STUN entry with 1 url(s)
[orchestrator/ice] ice-config: TURN entry with 1 url(s), credentials <redacted>
[orchestrator] iceServers=[{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:turn.<your-service>.example:3478"],"username":"<TURN-USERNAME>","credential":"<TURN-CREDENTIAL>"}] (2 entries)
[orchestrator] iceTransportPolicy=relay (M19_ICE_RELAY_ONLY=1)
```

Each browser then constructs `RTCPeerConnection({ iceServers,
iceTransportPolicy: 'relay' })` — WebRTC's ICE agent will refuse
to consider host / srflx candidates and MUST successfully allocate
against your TURN service or the pair-connection dies. That's the
"prove TURN is on the wire" story at the browser tier; the M41
script proves the same at the RFC 8656 tier.

## Wire deltas

**Additive.**
* One new URL query parameter — `iceTransportPolicy=relay` — sent
  only when `M19_ICE_RELAY_ONLY=1`. Pre-M41 drivers ignore
  unknown URL params silently (same design as `iceTrickleDisabled`
  in M40 Phase 3 and `sdpExtensionsDisabled` in Phase 4). Absent
  when the env var is unset → byte-identical to pre-M41.
* One new orchestrator log line — `[orchestrator] iceTransport
  Policy=relay (M19_ICE_RELAY_ONLY=1)` — emitted only when the
  env var is set.
* One new driver log line — `m41: iceTransportPolicy=relay` —
  emitted only when the URL parameter is set.

Sig-server frames + peers-list format + wasm/host-impl surface all
untouched. TURN credentials continue to flow ONLY peer-local — no
sig-server credential awareness, no `peers-list` splice (per the
M39 design: TURN credentials are peer-local secrets, and
sig-server-mediated credential distribution is deferred to Phase 4
REST-auth-mint per the M37-nat-design doc).

## Verification (this landing)

### `scripts/m41-nat-turn-local.sh` — 3/3 cases pass

Output on this landing's run (coturn 4.16.0 installed via Homebrew;
observed relay addresses' dynamic port + coturn timestamps redacted
per the M39 / M40 credential-hygiene rule):

```
[m41-e2e] repo root: <REPO_ROOT>
[m41-e2e] log dir:   <TMP>/m41-nat-turn-XXXXXX.<HASH>
[m41-e2e] turnserver:       /opt/homebrew/bin/turnserver
[m41-e2e] turnutils_uclient: /opt/homebrew/bin/turnutils_uclient
[m41-e2e] turnutils_peer:   /opt/homebrew/bin/turnutils_peer
[m41-e2e] case 1: env → M41 relay-only iceServers + iceTransportPolicy shape
  ok   shape-relay-only
       iceTransportPolicy: relay
[m41-e2e] case 2: env → default iceTransportPolicy=undefined (all)
  ok   shape-default-policy
       iceTransportPolicy: undefined
[m41-e2e] case 3: LIVE — coturn spin-up + real TURN allocation
  ok   live-turn-alloc
       relay-addr surfaces: 3 (expected >= 1)
       first relay-addr line (port redacted): 0: INFO: IPv4. Received relay addr: 127.0.0.1:<PORT>
       packet-flow proof: tot_recv_msgs=6
       coturn server-side sessions: 59

m41-nat-turn-live: 3/3 cases pass (2 shape + 1 live TURN allocation)
```

The live case exercises the full RFC 8656 dance:
* `ALLOCATE` request from uclient → coturn returns
  `XOR-RELAYED-ADDRESS: 127.0.0.1:<PORT>` (proof: three `Received
  relay addr` lines in the uclient log, one per iteration).
* `CreatePermission` for peer `127.0.0.1:3480` — succeeds under
  `--allow-loopback-peers`.
* Data send via TURN `Send`-indication → peer echoes back →
  uclient receives via TURN `Data`-indication (proof:
  `tot_recv_msgs=6` — 3 request/reply pairs, one per iteration).
* Coturn's own log surfaces per-session lines (proof: 59 `session `
  lines in the coturn log — startup + allocation + permission +
  data indications × sessions).

### Idempotency — re-run passes cleanly

The script is safe to re-run. Any turnserver / turnutils_peer PID
left from a prior interrupted run is killed via its PID file before
the new instance is spawned. The trap on EXIT / INT / TERM
gracefully terminates both children with SIGTERM (falls back to
SIGKILL after 2s) and consumes the shell's job-death notification
so no `Killed: N` line lands on stderr.

Second-run output was byte-identical to the first (same three
"ok" blocks, same summary line; only the mktemp'd log-dir hash
and the dynamic relay port differ).

### Regression check — M39 shape assertions still pass

`scripts/m39-nat-phase2-turn-config.sh` — 7/7 cases pass with the
M41 `getIceTransportPolicy` export added to `ice-config.mjs`. M41
is strictly additive to the M39 module surface.

### Syntax checks — orchestrator + driver + ice-config all clean

```
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/ice-config.mjs
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js
ok
```

### Browser-driven M19 mesh run — not run in this landing

Same rationale as M38-nat-impl-phase1 + M39-nat-impl-phase2 §
"Verification": the isolated agent worktree lacks Chromium at the
expected path. The M41 code paths above the browser boundary are
covered:
* `getIceTransportPolicy(env)` is a pure function over env; case 1
  + case 2 assertions cover both `'relay'` and `undefined` returns.
* Orchestrator URL threading is `if (POLICY) query +=
  '&iceTransportPolicy=' + encodeURIComponent(POLICY)` — mechanical
  string concatenation; passing `node --check` proves the
  substitution is well-formed.
* Driver-side URL-param parser rejects any value other than `'all'`
  / `'relay'` — defensive on typos so the browser never sees an
  invalid value at RTCPeerConnection construction time.

A follow-up manual smoke on a dev machine with Chromium installed
+ the local coturn from `scripts/m41-nat-turn-local.sh` running in
one terminal + `M19_ICE_RELAY_ONLY=1 M19_TURN_URLS=turn:127.0.0.1:
3478 M19_TURN_USERNAME=test-user M19_TURN_CREDENTIAL=test-password
scripts/m19-webrtc-mesh-e2e.sh` in another is the way to observe
`RTCPeerConnection.getStats()` reporting a `type: 'relay'`
local-candidate under `iceTransportPolicy: 'relay'`. The RFC 8656
protocol layer that produces that stat is exercised by the M41
`turnutils_uclient` case in this landing.

## Credential hygiene

* All credentials in this landing, in the script, and in the git
  history are the literal `test-user` / `test-password` pair. NEVER
  swap for real credentials — the script is committed to git and
  only exercises a loopback coturn (safe by construction) or an
  operator-managed 127.0.0.1 coturn (operator's responsibility).
* No public TURN service (Twilio, Metered, xirsys, or similar) is
  contacted. The M41 script assertions run entirely against
  127.0.0.1:3478.
* All observed IPs in this landing are `127.0.0.1` (safe). The
  observed relay port is dynamic (49160-49200 range) and redacted
  to `<PORT>` in log-summary lines per the M39/M40 hygiene rule.
* The coturn log is preserved in `$LOG_DIR/turnserver.log` for
  operator inspection but never committed to git.

## Design notes (short)

### Why `turnutils_uclient`, not a hand-rolled TURN client

Coturn ships `turnutils_uclient` (RFC 8656 reference client) and
`turnutils_peer` (test-peer echo server) with the standard
distribution. They exercise the same RFC 8656 wire protocol WebRTC
uses internally (ALLOCATE, CREATE-PERMISSION, SEND-INDICATION,
DATA-INDICATION, REFRESH). A hand-rolled Node TURN client would
duplicate that logic without adding new coverage — the M37-nat-
design §2 rationale for not shipping a hand-rolled TURN client
applies equally to the test surrogate.

### Why `-s` (send-indication) not channel-bind

`turnutils_uclient` defaults to trying channel-bind after allocation
+ permission, but coturn's channel-bind path returns 403 for
loopback peers even with `--allow-loopback-peers`. Send-indication
(the `-s` flag) uses TURN's Send/Data indication messages which
work end-to-end in a loopback topology. This is a coturn-specific
loopback quirk; a real cross-NAT deployment would exercise
channel-bind cleanly via WebRTC's built-in preference for
channel-bind after N send-indications (RFC 8656 §7 recommendation).
The distinction is invisible to the M41 assertion goal — proving
allocation + relay data flow — because both paths yield the same
`XOR-RELAYED-ADDRESS` + relay-port-egress observation.

### Why `iceTransportPolicy: 'relay'` is the right assertion knob

A relay-only browser-side test is stronger than a default-policy
test because WebRTC's ICE agent prefers host-candidate pairs when
both peers are on the same LAN. In a same-machine mesh (which is
what CI has access to), the mesh would pair through host candidates
even with a working TURN entry — the TURN entry would gather a
relay candidate but ICE would not choose it. `iceTransportPolicy:
'relay'` filters host + srflx out of the pool entirely so a
successful mesh completion IMPLIES a working TURN allocation. This
is the exact same trick browser-side test suites use for TURN
validation.

### Why the ice-config extension, not a driver-only URL param

The M41 URL param could have been consumed directly in driver.js
from `params.get('iceTransportPolicy')` without touching
`ice-config.mjs`. Keeping the resolve step (`getIceTransportPolicy
(env)`) in `ice-config.mjs` maintains parity with M39's design:
env → single-source-of-truth resolver → orchestrator log line →
URL param → driver. Operators inspecting `ice-config.mjs` see the
full env-var contract in one place, not scattered across
orchestrator + driver.

## Retro

### What M41 proves vs. what M39 proved

M39 verified the `RTCIceServer[]` SHAPE — that
`buildIceServers(env)` returns the right JSON structure under
seven env-var permutations with dummy `example.com` values. It did
NOT prove that a TURN server, when handed those credentials, would
actually respond to `ALLOCATE` and hand back a relay address.

M41 closes the gap:
* **Wire-protocol proof** — three `Received relay addr:
  127.0.0.1:<PORT>` lines from `turnutils_uclient`'s allocation
  responses, each corresponding to an RFC 8656 §7.2
  `XOR-RELAYED-ADDRESS` attribute in an `ALLOCATE-RESPONSE` STUN
  message from coturn.
* **Data-flow proof** — `tot_recv_msgs=6` (3 send + 3 echo-back
  through the relay port to the peer server), each hop wrapped in
  a TURN `Send-Indication` / `Data-Indication` (RFC 8656 §11).
* **Server-side cross-check** — 59 `session ` lines in coturn's
  verbose log, one per protocol operation (auth challenge,
  authenticated ALLOCATE, CreatePermission, SendIndication,
  DataIndication).

### Why the M19 mesh wasn't driven end-to-end in the landing

The isolated agent worktree lacks Chromium, same blocker as
M38-nat-impl-phase1 + M39-nat-impl-phase2. The M41 code paths
above the browser boundary are covered by the two shape cases + the
`turnutils_uclient` case; the piece not covered is
`RTCPeerConnection.getStats()` reporting `candidateType: 'relay'`
against the M41 coturn. That last-mile is a manual smoke on a
Chromium-equipped dev machine and belongs in a follow-up.

### Followups

* Manual smoke on a Chromium-equipped dev machine: run
  `scripts/m41-nat-turn-local.sh` in one terminal (leaves coturn
  running until interrupted), then in another:

  ```bash
  M19_ICE_RELAY_ONLY=1 \
  M19_TURN_URLS=turn:127.0.0.1:3478 \
  M19_TURN_USERNAME=test-user \
  M19_TURN_CREDENTIAL=test-password \
  scripts/m19-webrtc-mesh-e2e.sh
  ```

  Then open DevTools on any peer's window, run
  `await pc.getStats()`, filter for `type: 'local-candidate'` +
  `candidateType: 'relay'`, and record the `ip` / `port` / `url` /
  `relayProtocol` fields (redact the port to `<PORT>` when quoted).
* Nightly CI job that runs `scripts/m41-nat-turn-local.sh` as a
  ~15s smoke — belongs alongside the M38-nightly-badge cadence.
  The coturn install step is a one-line `apt install coturn`
  (Debian runners) or `brew install coturn` (macOS runners); the
  script itself has no other build-tier deps beyond Node.
* NAT-simulation harness (M37-nat-design §4b netns + iptables
  MASQUERADE, currently deferred). With M41's local coturn in one
  netns and mesh peers in NAT'd netns instances, cross-NAT is
  exercised without a real dual-router rig. Would use the same
  M41 dummy credentials + coturn config from this landing.
* TURN REST-auth mint endpoint on the sig-server (M37-nat-design
  §2c). Rotates TURN credentials without operator-side redeploy;
  requires the sig-server to become credential-aware. Independent
  of M41 (this is credential distribution, not allocation
  verification) but the M41 uclient path would still work — it
  would just consume rotated credentials from the mint endpoint
  instead of the static ones threaded via env.

### Not touched

* `signalling-server.mjs` — untouched. TURN credentials remain
  peer-local; the sig-server has no visibility into them.
* `host-impl/webrtc.js` — untouched. `RTCPeerConnection` is
  constructed in `driver.js` and consumes the `iceServers` +
  `iceTransportPolicy` URL parameters the orchestrator threaded
  through.
* No wasm regen, no WIT edit, no upstream patch.
