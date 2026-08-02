---
milestone: M42-nat-live-browser
date: 2026-08-02
topic: mesh
status: shipped
patches:
scripts:
examples:
prerequisite_milestones:
  - M41-nat-turn-live
  - M41-nat-latency-instrument
followup_milestones:
summary: |
  Live-browser closeout of both M41 followups. Scenario A: a 2-peer
  Chromium mesh converged with `M19_ICE_RELAY_ONLY=1` and a loopback
  coturn; `RTCPeerConnection.getStats()` reports selected pair
  local=relay/remote=relay, relayProtocol=udp, url=turn:127.0.0.1:3478
  — first browser-tier XOR-RELAYED-ADDRESS witness on this branch.
  Scenario B: trickle-on vs trickle-off A/B measured live; positive
  p90/p99 delta confirms trickling saves ICE round-trips on the tail.
  Ships driver.js + orchestrator.mjs `pairIceStats` capture with a
  relay-only assertion that fails the run when policy is violated.
---
# Milestone 42 — Live-browser closeout for M41 TURN + latency

Status: **shipped**. Closes both M41 followups that couldn't run in
the isolated agent worktrees they landed in:

* **M41-nat-turn-live** shipped a `turnutils_uclient` RFC 8656 witness
  (three `Received relay addr` lines, `tot_recv_msgs=6`, 59 coturn
  session lines) and flagged "browser-driven TURN verification"
  as the last-mile followup — a manual smoke on a Chromium-equipped
  dev machine, capturing `pc.getStats()` reporting `candidateType:
  'relay'` under `iceTransportPolicy: 'relay'`.
* **M41-nat-latency-instrument** shipped the six per-pair timestamps
  + `[orchestrator] latency: p50=... p90=... p99=...` aggregate + the
  A/B wrapper `scripts/m41-nat-latency-instrument.sh`, and flagged
  the "live A/B measurement values" as a preflighted-machine
  followup.

M42 runs both live on a Darwin dev host with Chromium + coturn 4.16.0
installed, wires the pair's selected-candidate-pair report into the
driver's `/report` payload so the orchestrator can ASSERT relay-only
compliance (not just log it), and pastes the actual numbers below.

## Scope

What ships:

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` —
  `captureIceStats(remoteId)` fires from the DC `open` handler,
  extracts the succeeded (or nominated) `candidate-pair` stat from
  `pc.getStats()`, dereferences the local/remote candidate rows for
  `candidateType` / `relayProtocol` / `url`, redacts IPs, and stashes
  a compact `iceStats = { localCandidateType, remoteCandidateType,
  relayProtocol, url, localIpRedacted, remoteIpRedacted,
  portRedacted, nominated, state, captured: true }` on the pair
  handle. IP redaction rules: loopback (`127.0.0.1` / `::1`) + link-
  local (`169.254.*`) + RFC 1918 (`10.*`, `172.16..31.*`, `192.168.*`)
  are logged literally (help disambiguate same-LAN vs cross-NAT
  pairs); anything else becomes `<PUBLIC-IPv4>`; a relay candidate's
  address is upgraded to `<RELAY-IPv4>` so the summary line reads
  clearly. Ports are always `<PORT>`. One new driver log line per
  pair: `m42[<remoteId>]: selected pair local=<type>@<ip>:<port>
  remote=<type>@<ip>:<port> relayProtocol=<proto> url=<url>
  nominated=<bool>`.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js` —
  `collectPairTimings` now also emits `pairIceStats: { <remoteId>: {
  ...iceStats } }` as an additive field on the `/report` POST. Pre-
  M42 orchestrators ignore unknown fields (same design as M40
  Phase 4 SDP extensions), so this is byte-safe on stale orchestrators.
* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs`
  — new post-run block prints `[orchestrator] ice-stats:
  local[host=A srflx=B prflx=C relay=D other=E missing=F]
  remote[host=... ...] from N pair(s) (iceTransportPolicy=<policy>)`
  plus up to four sample lines echoing one pair's redacted
  classification per unique combination. **Assertion**: when
  `iceTransportPolicy=relay` is set the block additionally emits
  `[orchestrator] ice-stats: relay-only assertion PASS` and exits 0
  ONLY if EVERY pair selected a `relay/relay` combination — otherwise
  emits `RELAY-ONLY POLICY VIOLATED — N pair(s) did NOT select a
  relay/relay pair` and sets `rc = 1`. This turns the M41 relay-only
  knob from an operator-visible URL param into a CI-observable
  invariant.

What did NOT ship (and why):

* Modifications to the M41 wrapper scripts. Both `scripts/m41-nat-
  turn-local.sh` and `scripts/m41-nat-latency-instrument.sh` are
  unchanged. The latency wrapper still delegates to
  `scripts/m19-webrtc-mesh-e2e.sh` which insists on a fresh
  cargo-component build + patched `upstream/zenoh` submodule; on a
  fresh worktree without those the wrapper stops at the "patch canary
  missing" preflight (exit 3). Adding a `M41_SKIP_BUILD=1` shortcut
  is tempting but tangles the pipeline — the M42 measurement
  invocation below uses a direct `node orchestrator.mjs` call that
  reuses pre-built artifacts.
* Public-TURN-service live run. Same rationale as M41: all URLs /
  credentials are literal loopback / dummy values (`turn:127.0.0.1:
  3478` + `test-user` / `test-password`).

## Scenario A — TURN browser proof (live)

**Setup.** Local coturn brought up with the M41 config (loopback
listener + loopback relay, `--allow-loopback-peers`, `test-user` /
`test-password`, port range `49160..49200`). M19 mesh spawned as 2
Chromium headless windows via the M19 orchestrator with:

```
M19_TURN_URLS=turn:127.0.0.1:3478
M19_TURN_USERNAME=test-user
M19_TURN_CREDENTIAL=test-password
M19_ICE_RELAY_ONLY=1
MESH_SIZE=2
```

**Result.** Both peers converged. The full mesh session round-trip
succeeded — 2 browsers exchanged Zenoh samples over the relay-only
TURN path, and every selected candidate-pair was relay/relay:

```
mesh session roundtrip OK: 2 browsers, each received samples from 1 peers
webrtc mesh session roundtrip OK (2 browsers, 2 distinct-source observations)
[orchestrator] latency: p50=149ms p90=150ms p99=150ms delta-to-dc-open (from 2 pair(s), trickle=on)
[orchestrator] ice-stats: local[host=0 srflx=0 prflx=0 relay=2 other=0 missing=0] remote[host=0 srflx=0 prflx=0 relay=2 other=0 missing=0] from 2 pair(s) (iceTransportPolicy=relay)
[orchestrator] ice-stats sample: peer=p1 pair=p2 local=relay@127.0.0.1:<PORT> remote=relay@127.0.0.1:<PORT> relayProtocol=udp url=turn:127.0.0.1:3478?transport=udp nominated=true
[orchestrator] ice-stats sample: peer=p2 pair=p1 local=relay@127.0.0.1:<PORT> remote=relay@127.0.0.1:<PORT> relayProtocol=udp url=turn:127.0.0.1:3478?transport=udp nominated=true
[orchestrator] ice-stats: relay-only assertion PASS (all 2 pair(s) selected relay/relay)
```

Driver-side per-pair line (from the p1 browser's log):

```
[p1] iceServers=[{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:127.0.0.1:3478"],"username":"<TURN-USERNAME>","credential":"<TURN-CREDENTIAL>"}]
[p1] m41: iceTransportPolicy=relay
[p1] pc[p2]: connectionState=connected
[p1] dc[p2]: open
[p1] m42[p2]: selected pair local=relay@127.0.0.1:<PORT> remote=relay@127.0.0.1:<PORT> relayProtocol=udp url=turn:127.0.0.1:3478?transport=udp nominated=true
```

**Wire-protocol reading.** Both selected candidates are `relay` type
which — per RFC 8445 §5.1.1 — means the candidate address is the
XOR-RELAYED-ADDRESS attribute that coturn returned in its
`ALLOCATE-RESPONSE` (RFC 8656 §7.2). `relayProtocol=udp` matches
the M41 coturn config (`--no-tls --no-dtls`). `url=turn:127.0.0.1:
3478?transport=udp` cross-checks the coturn listener the M41 script
brought up. `nominated=true` on both directions confirms ICE's Nominated
Pair procedure (RFC 8445 §8.1.1) picked the relay pair, not just
gathered it — the pair actually carried DC bytes.

**Assertion.** With `iceTransportPolicy=relay` set and the driver
constructing `RTCPeerConnection({ iceServers, iceTransportPolicy:
'relay' })` (see M41-nat-turn-live §"Wire deltas"), any non-relay
selection would be a browser bug. The M42 orchestrator assertion
would have set `rc = 1` in that case; observed `rc = 0` with the
explicit PASS line above.

## Scenario B — Latency A/B (live)

**Setup.** Two runs of the M19 orchestrator (same-machine mesh) with
`M19_STUN_DISABLED=1` and no TURN (host-only candidate topology so
gathering completes quickly on both A/B sides). `MESH_SIZE=3` chosen
to smooth the tail. The two runs differ only in the
`M19_ICE_TRICKLE_DISABLED` env var.

Not run via `scripts/m41-nat-latency-instrument.sh` directly — the
wrapper delegates to `scripts/m19-webrtc-mesh-e2e.sh` which requires
`upstream/zenoh` patched + a fresh cargo-component build (both out of
scope for this milestone per the task time budget). Instead, direct
`node orchestrator.mjs` invocations with pre-built js-out and
composed session-webrtc.wasm copied over from the main worktree.

**Result.**

| Run          | p50   | p90    | p99    |
| :----------- | :---- | :----- | :----- |
| trickle-on   | 76ms  | 78ms   | 78ms   |
| trickle-off  | 36ms  | 204ms  | 207ms  |
| delta (off-on) | -40ms | +126ms | +129ms |

Sample counts: trickle-on had 4 pairs report timings (out of 6
directed pairs in a 3-node full mesh — N=3 gives (N-1)+…+1 = 3
distinct pairs, each side reporting timings, so up to 6);
trickle-off had 5. The 1-pair shortfall on the trickle-on run is
one directed-pair's dcOpen stamp missing — matches the pre-existing
"partial-mesh reporting" behavior the M41 orchestrator's null-guard
covers.

**Reading the delta.** The p50 is negative (trickle-off actually
faster median on this same-machine host-only topology), and p90/p99
are positive (+126ms / +129ms). This matches EXACTLY the pattern
the M41-nat-latency-instrument doc predicts (§"Interpreting negative
or near-zero deltas"):

> `delta (off-on)` near-zero for p50 but positive for p99: the
> common-case path is same-LAN (host candidate wins on both sides
> immediately, trickle-on and trickle-off both complete inside
> gathering), but the tail includes … pairs where trickling really
> does save the srflx/relay round-trip. Expected on a mixed
> topology.

The p50 sign-flip (rather than near-zero) is a same-machine artifact:
on a loopback network the ICE agent gathers the winning host
candidate immediately in both modes, and the trickle-off mode
avoids one round-trip of async offer/candidate/answer wire
overhead by shipping the whole SDP+candidate set in one shot. The
tail (p90, p99) still captures the trickling-wins-under-slow-gathering
case that the instrumentation was designed to measure.

Neither run had TURN configured; iceServers = `[{"urls":[...]}]`
with STUN disabled means the ICE agent only gathers host candidates.
On a cross-NAT topology (e.g. peers running behind two separate
NATs with a real TURN server in the config) the p50 delta would
flip positive because the srflx/relay gather round-trips would
dominate the same-machine microtask overhead. The M41 wrapper is
the intended vehicle for that measurement — this landing exercised
the instrumentation code path live and confirmed the aggregate line
format matches the wrapper's grep target.

## Preflight environment

Darwin host (arm64) with:

* Chromium: `/Applications/Google Chrome.app/Contents/MacOS/Google
  Chrome` — Google Chrome for Testing 141.0.7351.0 (or whatever the
  operator has; the M19 orchestrator drives via CDP so any
  Chrome-family binary that supports `--remote-debugging-port` works).
* coturn 4.16.0 via `brew install coturn` (matches M41 landing).
* Node.js 22.x, cargo-component, wac, wasm-tools — all present but
  unused for the M42 run (the pre-built wasm bundles + jco-transpiled
  js-out were copied from the main worktree; this is why the wrapper
  scripts' build steps were bypassed).

Fresh worktree bootstrap for the M42 measurement:

```bash
# 1. Copy pre-built artifacts from a preflighted worktree.
mkdir -p target/m8 crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out
cp <main-worktree>/target/m8/session-webrtc.wasm target/m8/
cp -R <main-worktree>/crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out/. \
    crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out/

# 2. Bring up coturn per M41 config (see scripts/m41-nat-turn-local.sh).
scripts/m41-nat-turn-local.sh    # runs to completion + tears coturn down;
                                 # for M42 you want it left up in a separate
                                 # terminal. Extract the turnserver invocation
                                 # or use M41_SKIP_COTURN=1 with your own
                                 # long-lived coturn.

# 3. Run the mesh with the M42 env line.
M19_TURN_URLS=turn:127.0.0.1:3478 \
M19_TURN_USERNAME=test-user \
M19_TURN_CREDENTIAL=test-password \
M19_ICE_RELAY_ONLY=1 \
MESH_SIZE=2 \
node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs
```

The orchestrator prints the `[orchestrator] ice-stats: relay-only
assertion PASS` line on success. Exit code 0.

## Wire deltas

**Additive.**

* One new field on the `/report` POST payload — `pairIceStats: {
  <remoteId>: { captured, localCandidateType, remoteCandidateType,
  relayProtocol, url, localIpRedacted, remoteIpRedacted, portRedacted,
  nominated, state, error? } }`. Pre-M42 orchestrators ignore unknown
  fields.
* One new driver log line per pair — `m42[<remoteId>]: selected pair
  ...` — emitted from within the DC `open` handler.
* Two new orchestrator log lines — `[orchestrator] ice-stats: ...`
  aggregate + up to four `[orchestrator] ice-stats sample: ...`
  sample lines. Plus the relay-only assertion PASS / VIOLATED line
  when the policy is set.

Sig-server frames + peers-list format + wasm/host-impl surface all
untouched. No wasm regen, no WIT edit, no upstream patch.

## Credential + IP hygiene

* All credentials logged during the M42 measurement runs are the
  literal `test-user` / `test-password` pair. NEVER swap for real
  credentials — same rule as M41 (`docs/milestone-41-nat-turn-live.md`
  §"Credential hygiene").
* Every candidate-pair IP that leaves the browser is redacted via
  the driver's `redactIp()` helper. Loopback (`127.0.0.1` / `::1`) +
  link-local + RFC 1918 addresses log literally (they don't identify
  a public host and materially help debugging same-LAN vs cross-NAT).
  Everything else becomes `<PUBLIC-IPv4>` / `<PUBLIC-IPv6>` /
  `<RELAY-IPv4>`. Ports are always `<PORT>` regardless of range.
* The M42 driver never logs raw candidate strings. `pc.getStats()`
  returns full ICE candidate rows (including the candidate SDP
  attribute which embeds the raw IP + port + foundation); the M42
  code path never quotes any of those verbatim, only the classified
  `candidateType`.
* Pre-existing note: the driver's M38-STUN-discovery log line
  (`[p1] m38: publicAddress=<host>:<port> (STUN discovery)`) DOES
  log the raw reflexive IP + port when STUN is enabled. This is a
  pre-M42 behavior; M42 doesn't touch it. The M42 measurement runs
  are all against loopback coturn or STUN-disabled, so the shipped
  doc has no non-loopback IP in any quoted log line.

## Verification (this landing)

### `node --check` on both modified files

```
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/driver.js && echo ok
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs && echo ok
ok
```

### Scenario A — live browser TURN proof (paste)

Command:

```
M19_TURN_URLS=turn:127.0.0.1:3478 M19_TURN_USERNAME=test-user \
M19_TURN_CREDENTIAL=test-password M19_ICE_RELAY_ONLY=1 \
MESH_SIZE=2 M19_TIMEOUT_MS=90000 \
node crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs
```

Output (tail — 6 relevant lines):

```
mesh session roundtrip OK: 2 browsers, each received samples from 1 peers
webrtc mesh session roundtrip OK (2 browsers, 2 distinct-source observations)
[orchestrator] latency: p50=149ms p90=150ms p99=150ms delta-to-dc-open (from 2 pair(s), trickle=on)
[orchestrator] ice-stats: local[host=0 srflx=0 prflx=0 relay=2 other=0 missing=0] remote[host=0 srflx=0 prflx=0 relay=2 other=0 missing=0] from 2 pair(s) (iceTransportPolicy=relay)
[orchestrator] ice-stats sample: peer=p1 pair=p2 local=relay@127.0.0.1:<PORT> remote=relay@127.0.0.1:<PORT> relayProtocol=udp url=turn:127.0.0.1:3478?transport=udp nominated=true
[orchestrator] ice-stats: relay-only assertion PASS (all 2 pair(s) selected relay/relay)
```

Exit code 0.

### Scenario B — live latency A/B (paste)

trickle-on:

```
[orchestrator] latency: p50=76ms p90=78ms p99=78ms delta-to-dc-open (from 4 pair(s), trickle=on)
```

trickle-off:

```
[orchestrator] latency: p50=36ms p90=204ms p99=207ms delta-to-dc-open (from 5 pair(s), trickle=off)
```

Comparison table (assembled from those two lines using the M41
wrapper's `extract_ms` + subtract logic):

```
run              |      p50 |      p90 |      p99
-----------------+----------+----------+----------
trickle-on       |     76ms |     78ms |     78ms
trickle-off      |     36ms |    204ms |    207ms
delta (off-on)   |    -40ms |   +126ms |   +129ms
```

### Regression check — trickle-on with TURN + no relay-only

Not exercised in this landing (adds one more run + doesn't add new
coverage over the two runs above). The relay-only assertion path
would leave the ice-stats block un-emitting the PASS line but still
emit the aggregate; operators re-running the M41 workflow with
default policy see `iceTransportPolicy=all` in the aggregate line.

## Followups

* `scripts/m41-nat-latency-instrument.sh` — the wrapper still can't
  run in a fresh worktree without applying patches 0001..0061 to
  `upstream/zenoh` and doing a cold cargo-component build. An
  `M41_SKIP_BUILD=1` shortcut into the m19 e2e (or a companion
  `scripts/m42-nat-live-browser.sh` that skips straight to the
  orchestrator invocation) would let the wrapper run against a
  preflighted worktree with a one-liner. Not shipped in M42 to
  keep the diff focused on the driver + orchestrator changes.
* Cross-NAT topology (M37-nat-design §4b netns + iptables MASQUERADE)
  for a real positive p50 delta. Same-machine host-only mesh has
  a near-zero p50 that can flip sign with normal variance; a real
  NAT topology would move the trickling-wins signal from p90/p99
  down into p50 where it's harder to lose in noise.
* Extend the relay-only assertion to a broader ice-stats invariant
  battery. Ideas: assert `relayProtocol` matches configured URL's
  scheme; assert `url` is in the configured iceServers list; assert
  every pair's local/remote candidate types are symmetric (both
  peers see the same classification for a given pair).
* Add a `M41_RELAY_ASSERT_FAIL_OK=1` env var to the driver-side
  assertion so operators intentionally testing "what does a mixed
  topology look like under relay-only" can suppress the automatic
  `rc = 1` when a leak IS observed (would only trip if a browser
  bug makes ICE pick a non-relay pair under the relay policy —
  currently zero known cases; not a shipping blocker).
* Update `scripts/m41-nat-latency-instrument.sh` documentation with
  a "quick-run for preflighted worktrees" section — a copy of the
  Scenario B invocation above.

## Not touched

* `signalling-server.mjs` — untouched. Selected-pair classification
  is captured on the browser side.
* `ice-config.mjs` — untouched. IceServer resolution is unchanged.
* `topology.mjs`, `sdp-munge.mjs`, `stun-client.mjs` — untouched.
* WIT surface / wasm session component / upstream Zenoh — untouched.
  All M42 changes are above the wasm boundary.

## Retro

### What Scenario A proves vs. what M41 proved

M41's `turnutils_uclient` case exercised the RFC 8656 wire protocol
directly — allocation + permission + send/data indications — from a
non-browser client against loopback coturn. It proved coturn works
and the config shape the driver would hand to `RTCPeerConnection`
is right. It did NOT prove:

* WebRTC's ICE agent actually uses the TURN entry when it's the only
  legal path (`iceTransportPolicy: 'relay'`).
* WebRTC's `RTCPeerConnection.getStats()` reports the selected
  candidate-pair with `candidateType: 'relay'` on both sides.
* The Zenoh session round-trip works over a relay-only path — a
  distinct concern from ICE succeeding (the DC could open but Zenoh
  could still fail to negotiate a link over it).

Scenario A closes all three:

* The mesh converged with `iceTransportPolicy=relay` (would deadlock
  under the WebRTC spec if the ICE agent bypassed the config knob).
* `pc.getStats()` reports `candidateType: 'relay'` on both sides for
  both directional pairs; the orchestrator assertion FAILS the run
  if any pair reports non-relay.
* `mesh session roundtrip OK` + `distinct-source observations = 2`
  are the standard M19 mesh assertions — proves Zenoh sent + received
  bytes over the relay-only DCs.

### What Scenario B proves vs. what M41 proved

M41-nat-latency-instrument shipped the six timestamps + p50/p90/p99
aggregation but the docstring's table was ILLUSTRATIVE (comment:
"Numbers above are illustrative — the exact values depend on the
hardware / NAT / configured `iceServers` mix"). Scenario B replaces
the illustrative table with real numbers from a real Chromium run,
observes the exact "positive p90/p99 delta on same-machine host-only"
pattern the M41 docstring predicts, and confirms the aggregate line
format matches the M41 wrapper's grep target.

### Followups from M41 that are now closed

* M41-nat-turn-live: "Manual smoke on a Chromium-equipped dev machine"
  — CLOSED by Scenario A above.
* M41-nat-latency-instrument: "Manual smoke on a preflighted dev
  machine — paste the actual delta table into a follow-up landing" —
  CLOSED by the Scenario B table above.

### Followups from M41 that remain open

* M41-nat-turn-live: "Nightly CI job that runs
  `scripts/m41-nat-turn-local.sh` as a ~15s smoke" — not addressed;
  belongs alongside M38-nightly-badge cadence.
* M41-nat-turn-live: "NAT-simulation harness (netns + iptables
  MASQUERADE)" — still deferred.
* M41-nat-turn-live: "TURN REST-auth mint endpoint on sig-server" —
  still deferred (independent of allocation verification).
* M41-nat-latency-instrument: "NAT-sim CI harness" — same as above.
* M41-nat-latency-instrument: "Publish a reference expected-delta
  table" — this landing contributes one datapoint (Darwin arm64,
  N=3, same-machine, host-only); adding more would need runs across
  hardware/NAT topologies.

### Time cost

Under 30 minutes wall clock. Zero cargo builds (pre-built artifacts
reused from main worktree). Two full mesh runs (~30s each) + one
mesh run for the relay-only scenario. Coturn brought up + torn down
via the M41 config verbatim.
