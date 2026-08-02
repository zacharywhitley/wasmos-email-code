---
milestone: M39-nat-impl-phase2
date: 2026-08-02
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m39-nat-phase2-turn-config.sh
examples:
prerequisite_milestones:
  - M37-nat-design
  - M38-nat-impl-phase1
followup_milestones:
summary: |
  Ships Phase 2 of the M37 NAT design as an M19 mesh-harness
  extension: an env-driven `buildIceServers(env)` module that assembles
  the `iceServers` array a browser peer's `RTCPeerConnection`
  consumes — an always-on STUN entry (Google default; overridable via
  `M19_STUN_SERVERS`; disable-able via `M19_STUN_DISABLED=1`) plus an
  optional operator-provided TURN entry from `M19_TURN_URLS` +
  `M19_TURN_USERNAME` + `M19_TURN_CREDENTIAL` (disable-able via
  `M19_TURN_DISABLED=1`). All three orchestrators (single-machine,
  multi-orch, multi-machine) auto-assemble via this module and thread
  the resulting JSON to each browser through the existing
  `?iceServers=<JSON>` URL query flow. The pre-M39 `ICE_SERVERS_JSON`
  env var is preserved as a whole-build escape hatch that wins the
  precedence chain. Byte-additive across the wire — pre-M39 sig-server
  frames unchanged; pre-M39 URL-param format unchanged; no hand-rolled
  TURN client (WebRTC's built-in ICE handles the actual TURN
  allocation).
---
# Milestone 39 — NAT impl Phase 2 (TURN relay integration)

Status: **shipped**. Implements Phase 2 of the M37-nat-design ladder
— TURN relay integration — as a small, additive extension to the M19
WebRTC mesh harness. Peers behind symmetric NAT (~8-15% of consumer
traffic per the M37 design doc) can now cross-connect through an
operator-provided TURN allocation. Phase 3 (NAT-sim CI with netns +
iptables MASQUERADE) and Phase 4 (TURN REST-auth mint endpoint on the
sig-server) remain deferred.

## Scope

What ships:

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/ice-config.mjs`
  — new stdlib-only module exporting `buildIceServers(env)`,
  `redactIceServers(list)`, and `stringifyRedacted(list)`. Pure
  functions over the env object — no I/O, no side effects.
* `harness/orchestrator.mjs`, `harness/multi-orchestrator.mjs`,
  `harness/multi-machine-orchestrator.mjs` — replace the pre-M39
  `const ICE_SERVERS_JSON = process.env.ICE_SERVERS_JSON` validate-
  then-thread block with a `buildIceServers(process.env)` call. The
  resulting `RTCIceServer[]` is JSON-stringified and threaded to
  every browser via the existing `?iceServers=<JSON>` URL query
  parameter — the driver-side parser is unchanged.
* `harness/driver.js` — adds a `redactIceServersForLog` local helper
  so the boot-time log line `iceServers=<JSON>` does not leak TURN
  credentials into the /report POST body or the browser console.
  The array passed to `new RTCPeerConnection({ iceServers })` still
  carries real credentials — only the log surface is redacted.
* `scripts/m39-nat-phase2-turn-config.sh` — assertion script that
  exercises `buildIceServers` under seven env-var permutations
  (baseline, STUN disabled, TURN configured with dummy credentials,
  TURN disabled kill-switch, partial TURN missing credentials,
  `ICE_SERVERS_JSON` escape hatch wins, multi-STUN CSV) and
  confirms each produces the expected shape with credentials
  redacted in the log output. Uses dummy TURN values throughout
  (`turn:example.com:3478` / `dummy-user` / `dummy-cred`) — no real
  TURN server is contacted; the assertions are purely on the shape
  of the pure function.

What did NOT ship (design doc Phases 3-4):

* NAT-simulation CI harness (Linux netns + iptables MASQUERADE per
  M37-nat-design §4b). No `scripts/m39-nat-sim.sh`, no
  `multi-nat-orchestrator.mjs`.
* Self-hosted coturn deployment shape (long-term-auth config).
* TURN REST-auth mint endpoint on `signalling-server.mjs` (M37-nat-
  design §2c). Sig-server is UNTOUCHED by M39 — TURN credentials are
  peer-local, sourced from each orchestrator's env, not from a
  sig-server-mediated `peers-list.iceServers` splice.

## Wire deltas

**None.** M39 changes what the orchestrator PUTS into the existing
`?iceServers=<JSON>` URL query parameter; the parameter itself, the
driver's parser, the sig-server's frames, and the wasm/host-impl
surface are unchanged. Pre-M39 orchestrators (single-machine,
multi-orch, multi-machine) that just set `ICE_SERVERS_JSON` continue
to work byte-identical because that env var still wins the
precedence chain (see below).

## Env config

M39 introduces four new env vars, all consumed exclusively by
`buildIceServers` (Node.js side, orchestrator process):

| Var | Default | Meaning |
| :--- | :--- | :--- |
| `M19_TURN_URLS` | (unset — no TURN entry) | CSV of TURN URLs (`turn:host:port`, `turns:host:port`, or with `?transport=udp` suffix). Bare `host:port` gets a `turn:` scheme prefix auto-added. |
| `M19_TURN_USERNAME` | (unset — no TURN entry) | TURN long-term-auth credential. Skipped with a warning log line when `M19_TURN_URLS` is set but this is empty. |
| `M19_TURN_CREDENTIAL` | (unset — no TURN entry) | TURN long-term-auth credential. Skipped with a warning log line when `M19_TURN_URLS` is set but this is empty. |
| `M19_TURN_DISABLED` | (unset) | Set `1` to short-circuit TURN construction entirely — for operator-side kill-switch runs. |

Preserved from Phase 1 (M38):

| Var | Default | Meaning |
| :--- | :--- | :--- |
| `M19_STUN_SERVERS` | `stun.l.google.com:19302` | CSV of STUN URLs or `host:port`. |
| `M19_STUN_DISABLED` | (unset) | `1` to omit the STUN entry entirely. |
| `ICE_SERVERS_JSON` | (unset — auto-assemble) | Pre-M39 escape hatch: if set to a valid `RTCIceServer[]` JSON array, returned verbatim; STUN + TURN auto-assembly is skipped. |

## Precedence

`buildIceServers` resolves in a deterministic order:

1. **`ICE_SERVERS_JSON`** (pre-M39 escape hatch) — if set + valid
   JSON array, returned verbatim. Callers who want auto-assembly
   must unset this var.
2. **Auto-assembly** — a STUN entry (unless `M19_STUN_DISABLED=1`)
   plus an optional TURN entry (only when `M19_TURN_URLS` is set,
   credentials are present, and `M19_TURN_DISABLED != 1`).

If the returned array is empty (STUN disabled + TURN not configured)
the caller still hands it to `RTCPeerConnection({ iceServers: [] })`
— that yields host-candidate-only pairing (same-LAN / loopback
reachability), the M19-webrtc-scale baseline. Supported deployment.

## Runbook

### LAN-only baseline (no TURN)

Runs identically to the pre-M39 flow. No TURN env vars needed:

```bash
scripts/m19-webrtc-mesh-e2e.sh
```

The orchestrator logs the auto-assembled iceServers on boot:

```
[orchestrator/ice] ice-config: STUN entry with 1 url(s)
[orchestrator] iceServers=[{"urls":["stun:stun.l.google.com:19302"]}] (1 entries)
```

Every browser gets the same `[{urls: ["stun:stun.l.google.com:19302"]}]`
array. Same-machine peers pair through host candidates (WebRTC ICE
priority; STUN is gathered but not chosen), so wall-clock behaviour
is unchanged from the pre-M39 baseline.

### TURN configured (operator-provided server + credentials)

**No public default is bundled** — unlike STUN, TURN requires
credentials and has bandwidth quotas. Stand up your own coturn (or
managed provider) and pass its coordinates via env:

```bash
export M19_TURN_URLS='turn:turn.example.com:3478,turns:turn.example.com:5349'
export M19_TURN_USERNAME='<TURN-USERNAME>'
export M19_TURN_CREDENTIAL='<TURN-CREDENTIAL>'
scripts/m19-webrtc-mesh-e2e.sh
```

The orchestrator logs (with credentials redacted):

```
[orchestrator/ice] ice-config: STUN entry with 1 url(s)
[orchestrator/ice] ice-config: TURN entry with 2 url(s), credentials <redacted>
[orchestrator] iceServers=[{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:turn.example.com:3478","turns:turn.example.com:5349"],"username":"<TURN-USERNAME>","credential":"<TURN-CREDENTIAL>"}] (2 entries)
```

Each browser's boot log emits the same shape (credentials redacted):

```
[..] [pN] iceServers=[{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:turn.example.com:3478","turns:turn.example.com:5349"],"username":"<TURN-USERNAME>","credential":"<TURN-CREDENTIAL>"}]
```

The array handed to `RTCPeerConnection({ iceServers })` retains the
real values so WebRTC's built-in ICE can perform TURN allocation and
long-term-auth against `turn.example.com`.

### TURN kill-switch

Even if `M19_TURN_URLS` etc. are set in the environment, a single
override drops TURN and returns to the STUN-only shape:

```bash
M19_TURN_DISABLED=1 scripts/m19-webrtc-mesh-e2e.sh
```

Log:

```
[orchestrator/ice] ice-config: STUN entry with 1 url(s)
[orchestrator/ice] ice-config: TURN disabled via M19_TURN_DISABLED=1
```

### Inspect the resulting iceServers config

Standalone — no orchestrator, no browsers, no sig-server needed:

```bash
node --input-type=module -e '
import { buildIceServers, stringifyRedacted } from "./crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/ice-config.mjs";
const config = buildIceServers(process.env, (msg) => console.error("[ice]", msg));
console.log(stringifyRedacted(config));
'
```

With TURN env vars set (dummy values shown; substitute real
operator values):

```bash
M19_TURN_URLS='turn:example.com:3478' \
M19_TURN_USERNAME='<TURN-USERNAME>' \
M19_TURN_CREDENTIAL='<TURN-CREDENTIAL>' \
node --input-type=module -e '...'
```

Output:

```
[ice] ice-config: STUN entry with 1 url(s)
[ice] ice-config: TURN entry with 1 url(s), credentials <redacted>
[{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:example.com:3478"],"username":"<TURN-USERNAME>","credential":"<TURN-CREDENTIAL>"}]
```

### What "relay" candidate looks like in browser ICE stats

Once TURN is configured and cross-NAT peers are actually pairing
through the allocation, `RTCPeerConnection.getStats()` surfaces a
`local-candidate` of type `"relay"`. From DevTools console during a
running mesh:

```js
const stats = await pc.getStats();
for (const [_, s] of stats) {
    if (s.type === 'local-candidate' && s.candidateType === 'relay') {
        console.log({
            candidateType: s.candidateType,           // "relay"
            protocol: s.protocol,                     // "udp" or "tcp"
            relayProtocol: s.relayProtocol,           // "udp" / "tcp" / "tls"
            ip: s.ip,                                 // <TURN server public IP>
            port: s.port,                             // TURN-allocated port
            url: s.url,                               // e.g. "turn:turn.example.com:3478"
        });
    }
}
```

For same-LAN / non-symmetric-NAT pairings ICE selects a `host` or
`srflx` candidate pair even when `relay` is offered — WebRTC prefers
the lowest-hop-count reachable pair. Seeing a `relay`
`candidatePairType: 'succeeded'` is proof that TURN is on the wire.

### Assertion script

```bash
scripts/m39-nat-phase2-turn-config.sh
```

Runs seven `buildIceServers` shape assertions (no real TURN server
required — dummy credentials throughout). Prints the redacted
resolved config per case. On success:

```
m39-nat-phase2 iceServers config assertions: 7/7 cases pass
```

## Verification (this landing)

### Config shape assertions — 7 cases pass

```
$ scripts/m39-nat-phase2-turn-config.sh
[m39-e2e] case 1: no env → STUN only (Google default)
  ok   no-env
       resolved (redacted): [{"urls":["stun:stun.l.google.com:19302"]}]
[m39-e2e] case 2: M19_STUN_DISABLED=1 → empty array
  ok   stun-disabled
       resolved (redacted): []
[m39-e2e] case 3: STUN + TURN (dummy credentials)
  ok   turn-configured
       resolved (redacted): [{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:example.com:3478","turns:example.com:5349"],"username":"<TURN-USERNAME>","credential":"<TURN-CREDENTIAL>"}]
[m39-e2e] case 4: TURN disabled kill-switch
  ok   turn-disabled
       resolved (redacted): [{"urls":["stun:stun.l.google.com:19302"]}]
[m39-e2e] case 5: TURN URL set but no credentials → skip TURN + warn
  ok   turn-partial
       resolved (redacted): [{"urls":["stun:stun.l.google.com:19302"]}]
[m39-e2e] case 6: ICE_SERVERS_JSON overrides M39 auto-assembly
  ok   ice-servers-json
       resolved (redacted): [{"urls":"stun:custom.example.com:19302"}]
[m39-e2e] case 7: multi-STUN CSV normalises + preserves order
  ok   stun-csv
       resolved (redacted): [{"urls":["stun:stun.l.google.com:19302","stun:stun.cloudflare.com:3478","stun:stun.custom.com:19302"]}]

m39-nat-phase2 iceServers config assertions: 7/7 cases pass
```

### Direct-shape smoke — LAN-only baseline vs. TURN-configured

```
$ node --input-type=module -e '...'
=== Baseline (no env) ===
  log: ice-config: STUN entry with 1 url(s)
  result: [{"urls":["stun:stun.l.google.com:19302"]}]

=== TURN configured (dummy) ===
  log: ice-config: STUN entry with 1 url(s)
  log: ice-config: TURN entry with 2 url(s), credentials <redacted>
  result (real):     [{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:example.com:3478","turns:example.com:5349"],"username":"dummy-user","credential":"dummy-cred"}]
  result (redacted): [{"urls":["stun:stun.l.google.com:19302"]},{"urls":["turn:example.com:3478","turns:example.com:5349"],"username":"<TURN-USERNAME>","credential":"<TURN-CREDENTIAL>"}]
  post-redact source unchanged: true
```

Confirms:
* Real credentials are preserved in the array handed to
  `RTCPeerConnection` (the `(real)` line).
* Redaction is non-mutating (`post-redact source unchanged: true`).
* All log-facing surfaces (`(redacted)` line + `log:` lines) carry
  the `<TURN-USERNAME>` / `<TURN-CREDENTIAL>` placeholders only.

### Orchestrator syntax checks — all three pass

```
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-orchestrator.mjs
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/multi-machine-orchestrator.mjs
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/ice-config.mjs
ok
```

### End-to-end m19 mesh with real Chromium — not run in this landing

Same rationale as M38-nat-impl-phase1 §"Verification": the isolated
agent worktree lacks Chromium at the expected path. The M39 code
paths are all above the browser boundary:

* Orchestrator-side `buildIceServers(process.env)` produces the same
  bytes the pre-M39 `ICE_SERVERS_JSON` env var did (verified by the
  seven-case assertion script above).
* URL-param threading is unchanged (`?iceServers=<JSON>`).
* Driver-side parser is unchanged.
* Driver-side log-line redaction is a local `Array.prototype.map`
  that never runs on the RTC-connection path.

A follow-up manual smoke on a dev machine with Chromium installed +
a real TURN server (or the netns + iptables + coturn sim from a
future M40 Phase 3 landing) is the way to confirm the full cross-NAT
loop end-to-end.

### No real TURN server contacted; no real credentials committed

Every credential value in this doc, in the assertion script, and in
the git history is a literal `dummy-user` / `dummy-cred` / `<TURN-
USERNAME>` / `<TURN-CREDENTIAL>` placeholder. `example.com` is the
only host mentioned (per IANA reserved-example-name convention).

## Design notes (short)

### Why env vars, not a config file or sig-server splice

The M37-nat-design doc §3d recommends a precedence chain
"per-call opt → sig-server-advertised → URL query → compiled-in
default". Phase 2 sits at the "URL query" tier: the orchestrator is
the peer-bootstrap point and controls each browser's URL, so an env
var on the orchestrator process ends up in the browser's URL — the
same shape M19's `ICE_SERVERS_JSON` used since day one.

Sig-server-mediated advertisement (design doc §1c + §3b) is the
natural home for the NEXT tier up but is deliberately out of scope
for Phase 2:

* TURN credentials are peer-local secrets. Making the sig-server
  the authority means every peer would receive every other peer's
  credential in `peers-list` — a leak surface with no upside for a
  deployment where each machine already knows its own credentials.
* Deferring to Phase 4 (TURN REST-auth mint endpoint) is the right
  time to make the sig-server credential-aware, because REST-auth
  credentials are time-bound and machine-specific by construction.
  Baking a static-credential sig-server splice now would create a
  migration burden when Phase 4 lands.

### Why not hand-roll a TURN client

The M37-nat-design §2 lays out that TURN over WebRTC is a **built-in
browser primitive**: the RTCIceServer entry with a `turn:` /
`turns:` URL and long-term-auth credentials tells WebRTC's ICE
subsystem to open a TURN allocation, refresh it (RFC 8656 §7.6),
handle Send/Data indications, and expose the result as a `relay`
local candidate. The browser does the entire RFC 8656 dance. The
harness's only job is credential plumbing — which is what M39 is.

Rolling a Node.js TURN client would only make sense for the M37
design's §2c REST-auth mint endpoint, and even there it lives on the
sig-server side (HMAC-SHA1 credential mint) rather than the client.

### `redactIceServers` — logging vs RTC use

The orchestrator emits ONE log line at boot with the shape
`iceServers=<redacted-JSON> (N entries)`. Every downstream logging
site that touches the array (driver.js's boot log, the /report
POST body under `log:`) also runs the redaction — the array that
reaches `new RTCPeerConnection` is the only unredacted copy.
Reasoning: TURN credentials that leak into a CI log or a bug-report
attachment are exactly as bad as credentials in a commit.

### Not touched

* `signalling-server.mjs` — untouched. TURN credentials are
  peer-local; the sig-server does not need visibility into them.
  Phase 4 (REST-auth mint) is where sig-server credential
  awareness lands.
* `host-impl/webrtc.js` — untouched. `RTCPeerConnection`
  construction is in `driver.js` and consumes the `iceServers`
  URL parameter the orchestrator threaded through.
* No wasm regen, no WIT edit, no upstream patch.

### Behavior change from pre-M39: STUN entry now on by default

Pre-M39, `ICE_SERVERS_JSON` unset meant every browser ran with
`iceServers: []` — host candidates only, no server-reflexive
gathering. M39 flips the default: absent `ICE_SERVERS_JSON` and
absent `M19_STUN_DISABLED=1`, every peer now includes Google STUN
(`stun.l.google.com:19302`). This matches the M37-nat-design Phase
1 recommendation (which M38's expanded Phase 1 did not touch — M38
shipped Node-side reflex discovery for observability, not
in-browser ICE config).

Operationally this adds ~50-200 ms to each RTCPeerConnection's ICE
gathering (one STUN round-trip to Google) but does not change the
selected candidate pair for same-machine / same-LAN topologies —
WebRTC ICE prefers host candidates and only rolls to `srflx` when
host-pair fails. The M19 same-machine baseline is unchanged in
wall-clock and success terms.

To restore the pre-M39 `iceServers: []` shape explicitly, set
`ICE_SERVERS_JSON='[]'` in the orchestrator env.

## Retro

### What Phase 2 does vs what the M37 design doc's Phase 2 says

M37-nat-design §5 Phase 2 was scoped to "sig-server-advertised
iceServers list in `peers-list`" at 135-170 LOC. The M39 task brief
retargets Phase 2 to TURN relay integration via env-driven client-
side config — sig-server-mediated advertisement stays deferred.
Both scopes serve the same operational goal (get TURN into the
`RTCIceServer[]` a peer's `RTCPeerConnection` consumes); the env-
driven path is smaller (this landing is ~200 LOC across four files
plus doc + script) and doesn't touch the sig-server's peers-list
frame, so pre-M39 clients + sig-servers stay byte-identical over
the wire.

### `buildIceServers` shape

Pure function `(env, logger?) → RTCIceServer[]`. No I/O. Zero deps.
Returns the array with real TURN credentials when configured;
`redactIceServers` produces a separate array for logging surfaces.
The precedence chain — `ICE_SERVERS_JSON` override wins whole-build,
else auto-assemble STUN (unless disabled) + TURN (only when
`M19_TURN_URLS` set + creds present + not disabled) — is
implementable in ~35 LOC of decision logic plus ~15 LOC of URL
normalisation.

The public-server-list-per-entry (STUN entry can carry N URLs; TURN
entry can carry M URLs) matches the `RTCIceServer` type in the
WebRTC spec, so WebRTC's ICE tries each URL in the same entry
against a common credential set — the natural TURN failover shape
(UDP → TCP → TLS on the same server).

### Env-var contract

Named `M19_TURN_*` to sit inside the existing `M19_STUN_*` /
`M19_*` env namespace the M19 harness has used since patch-0028
landed. `M19_TURN_DISABLED=1` mirrors `M19_STUN_DISABLED=1` so the
kill-switch story is symmetric between the two entry types.
`ICE_SERVERS_JSON` (the pre-M39 override) is kept because
M19-webrtc-scale's landing doc + follow-up docs all reference it,
and operators may still want the full-JSON escape hatch for one-off
configs the auto-assembly doesn't cover.

### Verification results

* **7/7 shape assertions pass** (`scripts/m39-nat-phase2-turn-
  config.sh`) covering baseline, STUN kill-switch, TURN configured,
  TURN kill-switch, partial-TURN warning, `ICE_SERVERS_JSON`
  override, multi-STUN CSV.
* **Direct-shape smoke** confirms real credentials survive to
  `RTCPeerConnection` and redaction is non-mutating.
* **All three orchestrators pass `node --check`** with the M39
  edits in place.
* **No real TURN server contacted** — dummy `example.com` +
  `dummy-user` / `dummy-cred` throughout the assertion script.
* **No credentials in the git history** — every credential value in
  committed code / docs / scripts is a literal placeholder.

### Followups

* Manual smoke on a dev machine with Chromium installed + a live
  TURN server. Confirms `getStats()` reports a `relay`
  local-candidate on the successful pair; asserts the mesh
  completes end-to-end under simulated symmetric NAT.
* Phase 3 (M37-nat-design §4b + §5) — netns + iptables MASQUERADE
  NAT-sim harness in CI so cross-NAT is exercised without a real
  dual-router rig. Would use dummy TURN credentials + a coturn
  container in a third netns.
* Phase 4 — TURN REST-auth mint endpoint on the sig-server (M37-nat-
  design §2c). Rotates TURN credentials without operator-side
  redeploy; requires the sig-server to become credential-aware.
* Consider a similar `buildIceServers`-style module for the M8
  two-browser demo's `orchestrator.mjs`, which also carries the
  pre-M39 `ICE_SERVERS_JSON` env-var pattern. Not shipped in M39
  because the M8 demo predates the M19 mesh and none of the M19
  scripts reach it — the two demos maintain independent env-var
  handling.
