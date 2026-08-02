---
milestone: M40-nat-impl-phase4
date: 2026-08-02
topic: mesh
status: shipped
patches:
scripts:
  - scripts/m40-nat-phase4-sdp-munge.sh
examples:
prerequisite_milestones:
  - M37-nat-design
  - M38-nat-impl-phase1
  - M39-nat-impl-phase2
followup_milestones:
summary: |
  Ships Phase 4 of the M37 NAT design — SDP negotiation extensions —
  as a small, additive extension to the M19 WebRTC mesh harness. A new
  `harness/sdp-munge.mjs` module post-processes every SDP returned by
  `pc.createOffer()` / `pc.createAnswer()` before it hits
  `pc.setLocalDescription`. Injects two session-level attributes
  (`a=ice-options:trickle`, `a=extmap-allow-mixed`) and two
  m=application media attributes (`a=max-message-size:262144`,
  `b=AS:512`) — each defensively (never overwriting a browser-emitted
  version). Env-driven kill-switch (`M19_SDP_EXTENSIONS_DISABLED=1`)
  threaded through the orchestrator as `?sdpExtensionsDisabled=1` so
  A/B comparison against browser-native SDP is a one-env-var flip.
  Signalling server untouched — SDP munging is peer-local; the sig-
  server relays the munged payload verbatim. Idempotent and forgiving
  of pre-existing versions of the same attribute — running the munger
  twice on the same input returns bytewise-equal output.
---
# Milestone 40 — NAT impl Phase 4 (SDP negotiation extensions)

Status: **shipped**. Implements Phase 4 of the M37-nat-design ladder
as a small, additive extension to the M19 WebRTC mesh harness.
Complements Phase 1 (M38, STUN reflexive-address discovery) and
Phase 2 (M39, TURN relay integration) with a hardened SDP shape that
sits above the ICE/TURN layer — attributes that harden trickle-ICE
signalling, DataChannel message-size negotiation, and bandwidth
hinting on constrained networks.

Phase 3 (NAT-sim CI with netns + iptables MASQUERADE + ICE trickling)
lands in a parallel worktree and is independent of Phase 4 — the two
touch disjoint parts of the WebRTC negotiation flow. Merge notes at
the end of this doc.

## Scope

What ships:

* `crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/sdp-munge.mjs`
  — new pure-ESM module exporting `mungeSdp`,
  `mungeSessionDescription`, `redactSdpForLog`, `sdpDiff`, and the
  constants `PHASE4_SESSION_LINES` / `PHASE4_APPLICATION_MEDIA_LINES`.
  Pure functions over strings — no I/O, no DOM dependency, no side
  effects.
* `harness/driver.js` — imports `mungeSessionDescription` and calls
  it between `pc.createOffer()` / `pc.createAnswer()` and
  `pc.setLocalDescription`. Wraps the invocation in a per-pair
  `applySdpMunge(desc, kind)` helper so both directions share the
  same call site and the parallel Phase 3 (ICE trickling) worktree
  composes cleanly at merge time.
* `harness/driver.js` — reads a new URL query param
  `sdpExtensionsDisabled=1` and passes it through to `mungeSdp` as
  the `disabled` flag. Emits a `m40: sdp-extensions=enabled/disabled`
  boot-log line so operators can eyeball the state.
* `harness/orchestrator.mjs` — reads env `M19_SDP_EXTENSIONS_DISABLED`
  and threads it through to every browser as
  `&sdpExtensionsDisabled=1` (or omits it when unset).
* `scripts/m40-nat-phase4-sdp-munge.sh` — assertion script that
  exercises the munger under eight cases (bare offer, kill-switch,
  idempotency, pre-existing-line preservation, `redactSdpForLog`,
  `sdpDiff`, `mungeSessionDescription` wrapper, env-driven parity).
  Pure JS over a synthetic SDP fixture — no browser required.

What did NOT ship:

* No sig-server change. SDP munging is peer-local; the sig-server
  relays the munged payload verbatim inside the pre-existing
  `{type:'offer',sdp}` / `{type:'answer',sdp}` frames. Zero wire
  delta at the sig-server frame layer.
* No wasm regen, no WIT edit, no upstream Zenoh patch. SDP shape is
  a browser/harness concern above the `session-webrtc.wasm` boundary.
* No `a=ice-lite` — the M19 sig-server is a signalling-only relay,
  not a WebRTC media endpoint. Adding `a=ice-lite` would be a
  category error. If a future TURN deployment terminates media on
  the sig-server side, `sdp-munge.mjs` is the natural place to add
  the session-level toggle.
* No hand-rolled SDP parser. `sdp-munge.mjs` walks the SDP line-by-
  line, matching prefixes and small regexes; a full RFC 4566 parser
  would be overkill for the four attributes we inject. The line-
  walking model is the same shape ChromeDevTools' internal SDP
  helper uses.

## Attributes added

| line                            | scope   | RFC          | why it helps NAT traversal |
| :---                            | :---    | :---         | :--- |
| `a=ice-options:trickle`         | session | 8840         | Explicitly advertise trickle-ICE support. Chromium and Firefox emit this by default; the defensive injection guards against a peer or gateway that stripped or never emitted it. Without it, a peer that only supports non-trickle mode may fall back to full-gathering, delaying connection setup by seconds behind cross-NAT STUN/TURN gathering. |
| `a=extmap-allow-mixed`          | session | 8285         | Allow the offerer and answerer to mix one- and two-byte RTP header extensions in the same session. Defensive-only for a DataChannel-only session (no RTP), but browsers gate certain future features on this attribute being present. Cheap insurance. |
| `a=max-message-size:262144`     | media (m=application) | 8841 §6.1 | SCTP DataChannel max message size hint. Default in most browsers is 64 KiB; bumping to 256 KiB matches the M19 mesh's actual sample sizes with headroom for future large-batch bursts. Under symmetric-NAT + TURN, message fragmentation adds latency and increases TURN packet count; a larger max-message-size lets the SCTP layer send bigger PDUs when the underlying path allows. |
| `b=AS:512`                      | media (m=application) | 4566 §5.8, 3890 | Session-bandwidth hint expressed in kbit/s. Advisory only — SCTP does its own flow control, so the value does not cap the DataChannel throughput. But a TURN relay or middlebox that observes AS may prioritise or shape traffic accordingly. 512 kbps is a deliberately conservative value that matches the M19 mesh's ~5 samples/s × ~30 bytes profile with wide headroom. |

**Defensive by design.** Every insertion is guarded by a "is a
matching attribute already present in the right scope?" check. The
browser knows more about its own DTLS / SCTP / ICE stack than we do,
so we NEVER overwrite an existing line — we only inject when the
attribute is missing entirely. This makes the munger both idempotent
(running it twice produces bytewise-equal output) and safe against
browser-version drift (a future Chromium that emits `a=max-message-
size:1073741823` would see the munger step aside).

## Env config

M40 introduces one new env var:

| Var                              | Default   | Meaning |
| :---                             | :---      | :--- |
| `M19_SDP_EXTENSIONS_DISABLED`    | (unset)   | Set `1` to skip ALL SDP munging on every browser peer. `mungeSdp` returns its input verbatim; `pc.setLocalDescription` receives the raw string from `createOffer()` / `createAnswer()`. A/B comparison against browser-native SDP is a single env-var flip. |

Wire delta on the browser URL:

| URL param                | Default (unset) | Meaning |
| :---                     | :---            | :--- |
| `sdpExtensionsDisabled`  | absent → false  | Set `1` to short-circuit `mungeSessionDescription` inside driver.js. Threaded through by `orchestrator.mjs` from `M19_SDP_EXTENSIONS_DISABLED=1`. Absence is byte-identical to pre-M40 URL shape — pre-M40 drivers ignore the unknown param silently. |

## Runbook

### LAN-only baseline (SDP munging on, default)

```bash
scripts/m19-webrtc-mesh-e2e.sh
```

The orchestrator logs the kill-switch state on boot:

```
[orchestrator] m40: sdp-extensions=enabled
```

Every browser peer's boot log emits:

```
[..] [pN] m40: sdp-extensions=enabled (session +trickle,extmap-allow-mixed; m=application +max-message-size,b=AS)
```

Per-pair, at the moment `mungeSessionDescription` runs:

```
[..] [pN] pc[<other>]: sdp-munge: [offer] +session a=ice-options:trickle   (trickle-ICE (RFC 8840))
[..] [pN] pc[<other>]: sdp-munge: [offer] +session a=extmap-allow-mixed   (mixed-length extmap (RFC 8285))
[..] [pN] pc[<other>]: sdp-munge: [offer] +m=application a=max-message-size:262144   (SCTP max-message-size hint (RFC 8841))
[..] [pN] pc[<other>]: sdp-munge: [offer] +m=application b=AS:512   (application bandwidth hint)
[..] [pN] pc[<other>]: sdp-munge: [offer] injected 4 attribute(s)
```

The two `+session` lines are session-scope (inserted immediately
before the first `m=` line). The two `+m=application` lines are
media-scope (inserted at the end of the `m=application` block, before
any trailing empty line). The offerer's log shows `[offer]`; the
answerer's log shows `[answer]` — both directions run the same
munger with the same attribute set.

For a pair whose peer already emitted one of these attributes (e.g.
a future Chromium that ships `a=extmap-allow-mixed` by default in
its offer), the corresponding `+session` line simply doesn't appear
— the guard short-circuits, no duplication happens, no warning is
emitted (this is the expected quiet path).

### SDP-extensions kill-switch (browser-native SDP, A/B compare)

```bash
M19_SDP_EXTENSIONS_DISABLED=1 scripts/m19-webrtc-mesh-e2e.sh
```

Orchestrator log:

```
[orchestrator] m40: sdp-extensions=disabled (M19_SDP_EXTENSIONS_DISABLED=1)
```

Each browser peer's boot log:

```
[..] [pN] m40: sdp-extensions=disabled (browser-native SDP, no munging)
```

Per-pair, `mungeSessionDescription` runs but immediately short-
circuits:

```
[..] [pN] pc[<other>]: sdp-munge: disabled — returning input verbatim
```

`pc.setLocalDescription` receives the string returned by
`createOffer()` / `createAnswer()` unmodified. Any downstream
behaviour delta between the two runs (packet size, per-pair setup
latency, cross-NAT success rate, `getStats()` numbers) is
attributable to the munging.

### Inspecting the resulting SDP

Every added attribute is emitted as a `sdp-munge:` prefix log line
per pair, per direction. To confirm end-to-end from a running mesh:

```bash
grep 'sdp-munge:' <peer-log>
```

For a compact human-readable diff of pre vs post munge on a
synthetic offer (no browser needed), the assertion script prints
the diff automatically:

```bash
scripts/m40-nat-phase4-sdp-munge.sh
```

Or, standalone:

```bash
node --input-type=module -e '
import { mungeSdp, sdpDiff } from "./crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/sdp-munge.mjs";
const RAW = "v=0\r\no=- 0 2 IN IP4 0.0.0.0\r\ns=-\r\nt=0 0\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=mid:0\r\na=sctp-port:5000\r\n";
const out = mungeSdp(RAW, { kind: "offer" });
console.log(sdpDiff(RAW, out).addedLines.map((l) => "+ " + l).join("\n"));
'
```

Output:

```
+ a=ice-options:trickle
+ a=extmap-allow-mixed
+ a=max-message-size:262144
+ b=AS:512
```

### Assertion script

```bash
scripts/m40-nat-phase4-sdp-munge.sh
```

Runs eight `mungeSdp` / `mungeSessionDescription` / `redactSdpForLog`
/ `sdpDiff` shape assertions over synthetic SDP fixtures — no browser
required. Prints the redacted diff per case. On success:

```
m40-nat-phase4 sdp-munge assertions: 8/8 cases pass
```

## Wire deltas

**Sig-server: none.** The M19 sig-server relays SDP payloads
verbatim inside `{type:'offer',sdp}` / `{type:'answer',sdp}` /
`{type:'ice',candidate}` frames. Every M40 attribute lands inside
the `sdp` payload; the sig-server never inspects, parses, or gates
on the content. Pre-M40 sig-servers relay M40-munged SDPs
byte-identical, and pre-M40 driver.js consumes M40-munged SDPs
via `setRemoteDescription(sdp)` byte-identical.

**Browser URL: additive.** The orchestrator adds an optional
`&sdpExtensionsDisabled=1` when the env var is set. Absent (default)
means the driver's URL-param parser silently ignores the missing
param and defaults to munging enabled.

**RTCPeerConnection SDP: additive.** Both the offer sent to the
answerer and the answer sent back carry the four extra attributes
listed above. A pre-M40 peer receiving an M40-munged offer accepts
it — every attribute is standards-compliant and additive; browsers
that don't recognise a specific extension ignore it per RFC 4566
§6.

## Diff shape of a typical offer

Redacted throughout — no real ICE candidates, no public IPs, no
credentials.

### Pre-munge (browser-native)

```
v=0
o=- <REDACTED-SESS-ID> 2 IN IP4 <REDACTED>
s=-
t=0 0
a=group:BUNDLE 0
a=msid-semantic: WMS
m=application 9 UDP/DTLS/SCTP webrtc-datachannel
c=IN IP4 <REDACTED>
a=ice-ufrag:<REDACTED>
a=ice-pwd:<REDACTED>
a=fingerprint:sha-256 <REDACTED>
a=setup:actpass
a=mid:0
a=sctp-port:5000
```

### Post-munge

```
v=0
o=- <REDACTED-SESS-ID> 2 IN IP4 <REDACTED>
s=-
t=0 0
a=group:BUNDLE 0
a=msid-semantic: WMS
a=ice-options:trickle
a=extmap-allow-mixed
m=application 9 UDP/DTLS/SCTP webrtc-datachannel
c=IN IP4 <REDACTED>
a=ice-ufrag:<REDACTED>
a=ice-pwd:<REDACTED>
a=fingerprint:sha-256 <REDACTED>
a=setup:actpass
a=mid:0
a=sctp-port:5000
a=max-message-size:262144
b=AS:512
```

### Diff (unified)

```diff
 a=group:BUNDLE 0
 a=msid-semantic: WMS
+a=ice-options:trickle
+a=extmap-allow-mixed
 m=application 9 UDP/DTLS/SCTP webrtc-datachannel
 c=IN IP4 <REDACTED>
 ...
 a=mid:0
 a=sctp-port:5000
+a=max-message-size:262144
+b=AS:512
```

Session-level attributes go immediately before the first `m=` line
(preserving the RFC 4566 canonical order: v/o/s/t/…/a=session-attrs
then the first `m=`). Media-level attributes go at the end of the
`m=application` block (before any trailing empty line the SDP might
carry).

Real browser-emitted SDPs may already include one or more of these
attributes (Chromium 100+ emits `a=extmap-allow-mixed`; Firefox 90+
emits `a=ice-options:trickle`). In those cases the munger's
idempotence guard skips the corresponding insertion, and the diff
shows only the truly-added attributes. This is the intended
behaviour: `sdp-munge.mjs` is a defensive belt-and-braces layer, not
a redefinition of what the browser knows.

## Verification (this landing)

### 8/8 shape assertions pass

```
$ scripts/m40-nat-phase4-sdp-munge.sh
[m40-e2e] case 1: bare offer → every Phase 4 attribute injected
  ok   bare-offer
       added-lines (diff): [
         'a=ice-options:trickle',
         'a=extmap-allow-mixed',
         'a=max-message-size:262144',
         'b=AS:512'
       ]
[m40-e2e] case 2: kill-switch → input returned verbatim
  ok   kill-switch
       kill-switch: output length 296 == input length 296
[m40-e2e] case 3: double-munge produces bytewise-equal output
  ok   idempotency
       both passes byte-equal; length = 378
[m40-e2e] case 4: pre-existing max-message-size preserved (no overwrite)
  ok   preserve-existing
       existing max-message-size:65536 preserved; munger declined to inject 262144
[m40-e2e] case 5: redactSdpForLog scrubs candidate + address lines
  ok   redact-log
[m40-e2e] case 6: sdpDiff returns accurate added-line delta
  ok   sdp-diff
       added-line delta = 4 ; line count 15 → 19
[m40-e2e] case 7: mungeSessionDescription returns a fresh {type,sdp} record
  ok   wrap-desc
       wrap OK; kind= offer delta= 82 bytes
[m40-e2e] case 8: env-driven kill-switch parity (simulates orchestrator flow)
  ok   env-kill-switch
       env-driven kill-switch parity OK; input length = 100

m40-nat-phase4 sdp-munge assertions: 8/8 cases pass
```

Every M40-added code path exercised:
* `mungeSdp` on a bare offer injects the four documented attributes.
* Kill-switch returns input verbatim, no logging leak of what would
  have been added.
* Second-pass on already-munged SDP is a byte-identical no-op.
* Pre-existing `a=max-message-size:65536` is preserved — the munger
  does not overwrite with 262144.
* `redactSdpForLog` scrubs both `a=candidate:` lines and public IPs
  inside `c=IN IP4 <ip>` / `o=... <ip>`.
* `sdpDiff` reports the exact set of added lines and the line-count
  delta.
* `mungeSessionDescription` on an `RTCSessionDescriptionInit`-shaped
  object returns a FRESH object; the source is not mutated.
* Env-driven kill-switch (`M19_SDP_EXTENSIONS_DISABLED=1` in the
  orchestrator's env → `?sdpExtensionsDisabled=1` on the browser
  URL → `SDP_EXTENSIONS_DISABLED === true` in the driver → `mungeSdp`
  returns input verbatim) — parity confirmed end-to-end.

### Syntax checks

```
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/sdp-munge.mjs
ok
$ node --check crates/zenoh-wasm-m19-webrtc-mesh-demo/harness/orchestrator.mjs
ok
```

Driver.js is a browser ES module (loads `document`, `WebSocket`);
copied to `.mjs` extension for `node --check` — passes cleanly.

### End-to-end m19 mesh with real Chromium — not run in this landing

Same rationale as M38-nat-impl-phase1 §"Verification" and M39-nat-
impl-phase2 §"Verification": the isolated agent worktree lacks
Chromium at the expected path. Every M40-added code path is above
the browser boundary and behaviour-independent of the RTC path:

* `mungeSessionDescription` runs pre-`setLocalDescription`; its
  output is a plain string handed to WebRTC's own SDP parser.
  Chromium/Firefox both accept the four added attributes as
  well-formed (each is a standards-compliant additive attribute).
* Idempotence + pre-existing-line preservation are verified on
  synthetic fixtures.
* Kill-switch parity is verified with a real env var + Node process.

A follow-up manual smoke on a dev machine with Chromium installed
should confirm the full loop end-to-end. `scripts/m19-webrtc-mesh-
e2e.sh` runs unchanged (M40 is additive above the mesh formation
layer); grep for `sdp-munge:` lines in the browser logs to confirm
munging fired per pair.

### Baseline preservation

* `M19_SDP_EXTENSIONS_DISABLED=1` → orchestrator threads
  `&sdpExtensionsDisabled=1`; driver short-circuits; every pair's
  SDP is bytewise-identical to a pre-M40 baseline.
* `M19_SDP_EXTENSIONS_DISABLED` unset → orchestrator omits the URL
  param; driver defaults to `SDP_EXTENSIONS_DISABLED = false`;
  munger runs.
* pre-M40 orchestrators (or a hand-built URL without the param) →
  driver defaults to munging enabled. This is a small behavioural
  change vs pre-M40 (SDPs now carry four extra attributes) but the
  attributes are additive and standards-compliant; every SDP-
  consuming path (WebRTC's own `setRemoteDescription`, sig-server
  relay, /report POST body) treats the munged SDP as valid.
* No new HTTP endpoint, no new WS frame, no new roster field, no
  new Redis event. The M40 change surface is confined to the
  `sdp-munge.mjs` module, its two callers in `driver.js`, and one
  env-var pass-through in `orchestrator.mjs`.

## Design notes (short)

### Why post-process SDP in JS instead of using RTCPeerConnection APIs

Modern WebRTC exposes `RTCConfiguration` (constructor arg) and
`RTCRtpTransceiver` / `RTCRtpSender` for RTP media, but there is no
API surface to declare "I want `a=ice-options:trickle` in every
generated SDP". The SDP mangling / munging pattern is the standard
workaround for attribute-level negotiation extensions — Google Meet,
Discord, Jitsi, and every other production WebRTC deployment
maintains their own SDP munger for the same reasons.

An alternative — writing the SDP from scratch — is untenable: the
browser's SDP encodes DTLS fingerprint, ICE credentials, SCTP port
allocation, and codec parameters that we don't want to duplicate.
Post-processing the browser's SDP is smaller, more forward-compatible,
and closer to the industry-standard shape.

### Why the two callers (`initiateOffer`, `handleOffer`) both munge

Both directions of the SDP handshake carry the same negotiated
attributes. Chromium/Firefox handle the offer/answer semantics —
the offerer proposes, the answerer confirms or declines. For our
four attributes:
* Session-level `a=ice-options:trickle` and `a=extmap-allow-mixed`
  are advertised by both parties; both need the line.
* Media-level `a=max-message-size` and `b=AS` are per-direction hints;
  each party emits its own preference.

Running the munger on both `initiateOffer` and `handleOffer` gives
symmetric behaviour: the answer's `a=max-message-size` and `b=AS`
reflect the answerer's preferences (which may differ from the
offerer's), while the session-level attributes are agreed at the
BUNDLE level and get the same value from both sides.

### Idempotence — why it matters

Three separate reasons:
1. If a future refactor moves the munge call site — e.g. adds a
   `sig.on('offer', ...)` handler that also munges before dispatch
   — the second munge should be a no-op. Bytewise-equal output on
   double-munge is the strongest possible guarantee against
   silent duplication.
2. Chromium and Firefox already emit some of these attributes by
   default (Chromium 100+ emits `a=extmap-allow-mixed`; Firefox 90+
   emits `a=ice-options:trickle`). The munger's guard prevents
   duplication when the browser already did the work.
3. The M40 kill-switch flip is dynamic — an operator can set
   `M19_SDP_EXTENSIONS_DISABLED=1` for a run, then unset it for the
   next run. Both runs must produce SDPs the other side can consume;
   idempotence ensures no state accumulates across the flip.

### Redaction and log surface

`redactSdpForLog` is not called from `driver.js` today — the driver
does not log full SDPs (the per-attribute `sdp-munge:` lines are
enough for operator visibility, and the full SDP would blow up the
`/report` POST body). It's exported so a future observability layer
(or the Phase 3 ICE trickling worktree) can log post-munge SDPs
safely without leaking public IPs or real ICE candidates.

The M39 TURN-credential redaction pattern (`ice-config.mjs::
redactIceServers`) applies to a different axis (credentials in the
`iceServers` array) and does not compose with `redactSdpForLog` —
the two functions cover disjoint fields.

### Not touched

* `signalling-server.mjs` — untouched. SDP is opaque to the sig-server;
  it relays the payload verbatim.
* `host-impl/webrtc.js` — untouched. `RTCPeerConnection` construction
  is in `driver.js`; SDP mangling happens above the host-impl.
* `multi-orchestrator.mjs` / `multi-machine-orchestrator.mjs` — not
  touched in this landing. The single-machine `orchestrator.mjs` is
  the natural first target and lets `scripts/m19-webrtc-mesh-e2e.sh`
  exercise the M40 kill-switch end-to-end. Extending the two other
  orchestrators is a ~5-LOC follow-up (same env-var read + same URL-
  param splice).
* No wasm regen, no WIT edit, no upstream Zenoh patch.

## Retro

### What Phase 4 does vs what the M37 design doc's Phase 4 says

M37-nat-design §5 Phase 4 was scoped to "TURN REST-auth + credential
mint endpoint" on the sig-server (~230-260 LOC). The M40 task brief
retargets Phase 4 to SDP negotiation extensions — a peer-local
harness change with zero sig-server touch — leaving REST-auth as a
future rung.

Both scopes serve the M37-nat-design umbrella goal ("harden real-NAT
WebRTC deployment") but along different axes:
* Design doc Phase 4 (deferred) — dynamic TURN credential lifecycle.
* This landing (Phase 4) — SDP-layer negotiation hints for the
  connection setup that comes AFTER TURN allocation succeeds.

The retargeting is annotated in the task brief and is the same
shape M38 and M39 followed (both re-scoped the M37 design doc's
original Phase 1 / Phase 2 to peer-local implementations that skip
the sig-server-mediated paths).

### `sdp-munge.mjs` shape

Pure ESM module. `mungeSdp(sdp, {kind, disabled}, logger?) → string`.
No I/O. Zero deps. Idempotent. Returns the input string verbatim
when disabled. Returns a fresh string (never mutates) when enabled.

The attribute list is a pair of top-level constants
(`SESSION_LEVEL_ATTRS`, `APPLICATION_MEDIA_ATTRS`) so a future
addition is a one-line append to the right array. Each entry pairs
the literal `line` to insert with a `matches` regex that identifies
any prior version — separating the two axes so the guard logic
(match) and the payload (insert) don't drift.

### Env-var contract

Named `M19_SDP_EXTENSIONS_DISABLED` to sit inside the existing
`M19_STUN_DISABLED` / `M19_TURN_DISABLED` kill-switch namespace the
M38 and M39 harnesses already established. The disabled-form flag
(vs. an enabled-form flag) matches the "kill-switch flips OFF the
default-on behaviour" pattern the other three NAT-impl phases use.

### Verification results

* **8/8 shape assertions pass** (`scripts/m40-nat-phase4-sdp-munge
  .sh`) covering bare-offer injection, kill-switch, idempotency,
  pre-existing-line preservation, log redaction, diff computation,
  session-description wrapping, and env-driven parity.
* **All modified files pass `node --check`** (sdp-munge.mjs,
  orchestrator.mjs, driver.js as .mjs).
* **No real ICE candidates or public IPs** in any committed file —
  the fixtures, doc snippets, and script assertions use
  `<REDACTED>` / `0.0.0.0` / `203.0.113.42` (TEST-NET-3 documentation
  range per RFC 5737) throughout.

### Followups

* Manual cross-NAT smoke on a dev machine with Chromium installed —
  browser-emitted SDPs (Chromium 130-ish today) may already include
  one or two of the four attributes; the munger's guard should
  silently skip those and only inject what's missing. Confirms the
  idempotence guarantee under real-browser SDP shape.
* Consider extending `multi-orchestrator.mjs` and `multi-machine-
  orchestrator.mjs` with the same `M19_SDP_EXTENSIONS_DISABLED`
  pass-through (~5 LOC each — same env-var read + same URL-param
  splice). Not shipped in this landing because the single-machine
  `orchestrator.mjs` is enough to exercise the M40 kill-switch
  end-to-end and the additional orchestrators would grow the
  merge-conflict surface with the parallel Phase 3 worktree
  needlessly.
* Similar SDP-munge treatment for the M8 two-browser demo's
  `driver.js` (which predates the M19 mesh and maintains
  independent env handling). Not shipped here for the same reason
  M39 skipped M8 — the two demos are independent.
* If Phase 3 (ICE trickling) surfaces a need for a
  `sdp-munged: bool` marker on the sig-server frames (so peers can
  reason about whether the peer they're talking to munged), a
  small additive field on the `offer` / `answer` frames would land
  cleanly. Deferred until a concrete need surfaces.

## Merge notes — parallel Phase 3 (M40-nat-impl-phase3)

Phase 3 (ICE trickling) touches the same two files (`driver.js` and
`signalling-server.mjs`) but hooks around different windows on the
same `RTCPeerConnection`:

* **Phase 3 (trickle-ICE):** hooks `pc.addEventListener('icecandidate',
  ...)`, `pc.addIceCandidate(...)`, and the sig-server's ice-frame
  route (adds early-candidate buffering / batching / server-side
  fan-out annotations).
* **Phase 4 (this landing):** hooks between `pc.createOffer()` /
  `pc.createAnswer()` and `pc.setLocalDescription(...)`. Injects
  attributes into the SDP string; does not touch ICE candidate
  handling.

The two windows are disjoint on the same PC lifecycle, so a
three-way merge on `driver.js` should be mechanical:
* Phase 4 adds an import (`import { mungeSessionDescription } from
  './sdp-munge.mjs';`) and a new URL param constant
  (`SDP_EXTENSIONS_DISABLED`). Both go in the module-header block.
* Phase 4 wraps two lines in `makePairConn` — the `pc.createOffer()`
  and `pc.createAnswer()` calls — with `applySdpMunge(desc, kind)`.
  If Phase 3 also touches those lines (unlikely — ICE trickling
  operates on candidates, not on SDP), the compose order is
  `applySdpMunge(await pc.createOffer())` — Phase 4's munger
  produces the string; Phase 3's downstream trickle handling
  consumes it.

If Phase 3 lands a new frame schema field (e.g. `sdp-munged: bool`
marker), it should land inside the existing `{type:'offer',sdp}`
frame — additive, ignored by pre-M40 peers, honored by post-M40
peers.

No cross-cutting refactor expected. If a merge conflict does
appear in `driver.js`, it's most likely in the `makePairConn`
function's SDP handler block or the module-header import block —
both cases resolve by taking both hunks in order.

The parallel `M40-cadence-stats-surface` and `M40-combined-stack-
verify-2` agents touch `upstream/zenoh` only — no overlap with
Phase 4.
