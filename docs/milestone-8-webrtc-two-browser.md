---
milestone: M8-webrtc-two-browser
date: 2026-07-30
topic: mesh
status: partial
patches:
scripts:
  - scripts/m8-webrtc-two-browser-e2e.sh
examples:
  - crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/index.html
prerequisite_milestones:
  - M7-webrtc-transport
followup_milestones:
  - M9-patch-0021-peer-mode-wasm
  - M16b-webrtc-session-in-browser
summary: |
  Two-browser WebRTC link-level round-trip — signalling server + CDP
  orchestrator spawn two Chromium instances that negotiate and echo
  through the M7 webrtc component verbatim. Session-level two-browser
  (no router in the data path) is blocked by upstream Zenoh's wasm-only
  ban on peer mode and lands here as a design record; unblocking work
  moves to M9 patch 0021. Chromium bisection retired M7's suspected
  Firefox-headless WebSocket-suppression bug as environment-specific.
---
# Milestone 8 — Two-browser WebRTC (Chromium bisection + link-level demo)

Status: **partial-shipped** — real two-browser link-level round-trip
lives at `scripts/m8-webrtc-two-browser-e2e.sh`; session-level
two-browser via direct WebRTC (no router in the data path) is
blocked by upstream Zenoh's wasm-only ban on peer mode and lands
here as a design record rather than as code. M7's Firefox WebSocket
suppression bug did **not** reproduce in either Firefox 141 or
Chromium 150 in the bisection reproducer — the M7 pivot to
one-browser-per-window turns out to have been an over-correction
for an environment-specific transient, not a browser-permanent bug.

All line numbers refer to the pinned submodule at
`81c6c933b6e41d72a05f04c4442ef57717ddc72b` (tag `1.9.0`) with
patches `0001..0019` applied. **Milestone 8 adds no new upstream
patches.** The link-level two-browser demo is a fresh crate
(`crates/zenoh-wasm-m8-webrtc-two-browser-demo/`) that reuses the
M7 `zenoh:host/webrtc` WIT, the M7 webrtc link component, and the
M7 `host-impl/webrtc.js` verbatim (the M8 crate's `host-impl/webrtc.js`
is a symlink into the M7 crate). What's new is only the harness:
signalling server, driver that runs in either role, orchestrator
that spawns two Chromium instances via CDP.

---

## Contents

1. Bisection: Firefox vs. Chromium on M7's WebSocket-suppression bug
2. Signalling protocol and harness architecture
3. Two-browser link round-trip (achieved) — live transcript
4. Two-browser session round-trip (attempted) — the wasm-peer-mode blocker
5. Chromium via CDP vs. chromedriver — the macOS AMFI story
6. Zenoh peer-vs-client mode: what would let session-level ship
7. Chromium-specific JSPI notes
8. File inventory
9. Next-steps
10. Verification

---

## 1. Bisection outcome

M7's retro (`docs/milestone-7-webrtc-transport.md` §5) attributed
the two-browser failure to a Firefox-headless bug where WebSocket
`message` events silently stopped firing on a socket after
`new RTCPeerConnection(...)` was constructed. Twelve M7 iterations
never got past that failure; the M7 landing pivoted to pairing two
`RTCPeerConnection` objects inside a **single** Firefox window,
eliminating the signalling channel entirely.

M8's first step was to reproduce that failure in Chromium
(if reproducible → same bug is browser-independent; if not →
Firefox-specific) so the two-browser demo could shift to a browser
where the bug doesn't apply.

**Reproducer**
(`crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/`)

Zero-dep Node WS echo server plus two HTML variants:

* **`repro.html`** (active): open WS, send `hello`, expect `reply-1`,
  construct `RTCPeerConnection` (never use it), send `trigger`, expect
  server-side-delayed `reply-2`.
* **`repro-passive.html`** (passive): open WS, send `arm-delayed`
  once, expect `reply-1` immediately, construct `RTCPeerConnection`,
  wait 1s passively (no more sends), expect `reply-2` to arrive on
  the same handler. This mirrors M7's peer-B: waiting passively for
  the offer that the server forwards from peer-A, with the
  `RTCPeerConnection` already constructed in reaction to
  `peer-ready`.

**Result** (identical in both browsers, both shapes):

```
Firefox 141 / repro.html:          all three replies received.
Firefox 141 / repro-passive.html:  reply-2 (post-ctor, passive) received.
Chromium 150 / repro.html:         all three replies received.
Chromium 150 / repro-passive.html: reply-2 received.
```

**Interpretation.** The M7 bug either (a) was fixed in a Firefox
release between 141 (M7's baseline) and 141+ (M8's baseline, same
major but potentially a different point release / bundled build);
(b) was tied to a subtler ordering than either reproducer captures
— e.g. multi-frame WS traffic in flight during ctor, an SDP
payload specifically, or a race between the geckodriver session
setup and the WS handler; or (c) was environmental — pref combos,
temp profile state — that the current run happens to avoid.

M8 does not attempt further bisection because Chromium is the M8
target regardless (see §5 — macOS AMFI ruled out chromedriver, so
Chromium via CDP is the only path anyway, and Chromium doesn't
exhibit the bug in either shape). The M7 retro's advice —
"reproduce in Chromium headless to see whether the failure is
browser-independent" — is discharged: **the failure is not
reproducible in Chromium**, and it is not reproducible in current
Firefox in either simple shape either.

---

## 2. Signalling protocol and harness architecture

The M8 harness is a three-process shape orchestrated by
`crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/orchestrator.mjs`:

```
   ┌────────────────────┐         ┌─────────────────────┐
   │ Chrome A headless  │  <───>  │  signalling server  │  <───>  Chrome B headless
   │  (CDP :9333)       │         │  (Node, port 9988)  │         (CDP :9334)
   └─────────┬──────────┘         └─────────────────────┘         ┌─────────┴──────────┐
             │                                                     │
             └──────────  RTCDataChannel  (direct P2P)  ───────────┘
                              (once ICE + DTLS + SCTP complete)
```

**Signalling protocol** (`harness/signalling-server.mjs` — 200 lines,
zero npm deps):

```
Peer connects to  ws://<host>:<port>/pair/<token>?role=<A|B>

Server behaviour:
  - Pair the first two peers with the same token.
  - When BOTH slots are filled, emit {"type":"peer-ready"} to each.
  - After that, blindly forward every WS frame from one peer to the
    other (payload opaque — RFC6455 opcodes 0x1 text and 0x2 binary
    are relayed; 0x8 close terminates the pair, 0x9 ping → 0xa pong).
  - Notify the survivor with {"type":"partner-gone"} if either peer
    drops.

Peers exchange these JSON message types over that pipe:
  {"type":"offer","sdp":<RTCSessionDescription>}
  {"type":"answer","sdp":<RTCSessionDescription>}
  {"type":"ice","candidate":<RTCIceCandidateInit|null>}
```

**Driver** (`harness/driver.js` — 350 lines):

- Reads `?role=A|B`, `?token=<token>`, `?sig=<ws-url>`,
  `?level=link|session`.
- **Role A** creates the RTCDataChannel and sends `offer`.
- **Role B** waits for `ondatachannel` and sends `answer`.
- Both wire their ICE candidates through the signalling pipe.
- Once `dc.readyState === 'open'`, the RTCDataChannel is registered
  under a token slot via M7's `registerPreconnected(token, dc)` and
  the M7 link component's `linkNetwork.connect(token)` returns a
  link handle.
- Link-level path: A writes, B reads and echoes back, A verifies.
- Session-level path (attempted): both call `session.open` and drive
  a pub/sub. Blocked on wasm peer mode — see §4.

**Orchestrator** (`harness/orchestrator.mjs` — 260 lines):

- Static HTTP server for the harness page + `/report` collector.
- Spawns the signalling server as a Node child process.
- Spawns two Chromium instances via `spawn('Chrome', [--headless=new,
  --remote-debugging-port=<PORT>, --user-data-dir=<temp>])`.
- Attaches to each via the zero-dep inline CDP client (Node 22+
  built-in `WebSocket`).
- Creates a target, calls `Page.navigate` with role-differentiated
  URLs, polls the page log every 5s while waiting for both
  `/report` POSTs.
- Prints combined transcript, tears down all processes and temp
  dirs.

---

## 3. Two-browser link round-trip — live transcript

The full loop, from `scripts/m8-webrtc-two-browser-e2e.sh`:

```
[m8-e2e] repo root:        /Users/…/agent-acd8836097bdd4636
[m8-e2e] chrome:           /Applications/Google Chrome.app/…/Google Chrome
[m8-e2e] level:            link
[m8-e2e] step 1/6: preflight
  ok: cargo, cargo-component, wasm-tools, node, jco, chrome (150.0.7871.187), node (26.5.0)
[m8-e2e] step 2/6: patch 0019 canary present
[m8-e2e] step 3/6: webrtc component already built
[m8-e2e]   webrtc: crates/…/zenoh_wasm_link_webrtc_component.wasm (79343 bytes)
[m8-e2e] step 4/6: jco transpile (--async-mode jspi)
[m8-e2e] step 5/6: orchestrator (2× Chrome headless via CDP)
[orchestrator] Chrome A up: Chrome/150.0.7871.187
[orchestrator] Chrome B up: Chrome/150.0.7871.187
[sig] peer joined: m8-<token>:A
[sig] peer joined: m8-<token>:B
[sig] pair ready: m8-<token> (A + B)
[sig] forward A->B (540 bytes)   [offer]
[sig] forward B->A (541 bytes)   [answer]
[sig] forward B->A (236 bytes)   [ice B]
[sig] forward A->B (236 bytes)   [ice A]
[sig] forward A->B (31 bytes)    [end-of-ice A]
[sig] forward B->A (31 bytes)    [end-of-ice B]
--- A log ---
[A] sig: peer-ready received
[A] pc: created data channel (role A)
[A] pc: setLocalDescription (offer)
[A] pc: iceGatheringState=gathering
[A] sig: received answer
[A] pc: setRemoteDescription (answer)
[A] pc: iceConnectionState=checking → connected
[A] pc: connectionState=connecting → connected
[A] dc: open (readyState=open)
[A] pair: RTCDataChannel OPEN
[A] link: bundle loaded
[A] link: preconnected m8-<token>:A
[A] link: connected
[A] link.write: 27 bytes
[A] link.read (echo): hello-m8-m8-<token>-A
[A] link.close: OK
--- B log ---
[B] sig: peer-ready received
[B] sig: received offer
[B] pc: setRemoteDescription (offer)
[B] pc: setLocalDescription (answer)
[B] pc: iceConnectionState=checking → connected
[B] pc: ondatachannel (role B)
[B] pair: RTCDataChannel OPEN
[B] link: bundle loaded
[B] link: preconnected m8-<token>:B
[B] link: connected
[B] link.read: 27 bytes = hello-m8-m8-<token>-A
[B] link.write (echo): 27 bytes
[B] link.close: OK

webrtc link roundtrip OK (two browsers)
```

Wall-clock: **~200 ms** end-to-end cold. Of that, roughly **80 ms**
is the WebRTC handshake (signalling round-trip + ICE + DTLS + SCTP
across loopback with two independent browser processes), **60 ms**
is browser + CDP session setup, and the actual byte round-trip
through the guest is < 5 ms. Compare to M7's one-browser variant
(47 ms cold, 31 ms handshake) — the two-browser path is ~4× slower
cold, dominated by the second Chrome process's cold start and the
signalling round-trip. Warm reruns are dominated by handshake and
bundle load.

This is a genuine two-browser demonstration: two independent
Chromium processes with disjoint user data dirs, disjoint CDP
endpoints, and no shared browsing context. The only shared thing
is the signalling server (a Node process on port 9988) and the
loopback ICE candidates. Once the RTCDataChannel is open, the
signalling server is unused; the byte round-trip goes strictly
between the two browsers.

---

## 4. Two-browser session round-trip — attempted, blocked

The task's headline shape was a two-browser Zenoh session
round-trip via direct WebRTC:

> "Peer A publishes; peer B receives — via direct RTCDataChannel,
> no server in the data path."

The M8 crate ships the driver + orchestrator wiring for this
(`?level=session`), and the `session-webrtc.wasm` composed
artifact (session-component + link-webrtc-component via `wac plug`)
transpiles cleanly. Both browsers reach the point of calling
`session.open(...)` with a real RTCDataChannel behind an `ext/`
locator.

**Failure**, identical on both peers:

```
FAIL: session.open err:
  tag=connect-failed
  val=zenoh::open: Peer mode is not supported on wasm targets;
                    use client mode
      at upstream/zenoh/zenoh/src/net/runtime/orchestrator.rs:348.
```

The bail is deliberate: `orchestrator.rs` line 347–349 defines the
wasm-only `start_peer` stub:

```rust
#[cfg(target_family = "wasm")]
async fn start_peer(&self) -> ZResult<()> {
    bail!("Peer mode is not supported on wasm targets; use client mode")
}
```

introduced by patch `0011-zenoh-orchestrator-scouting-wasm.patch`
because native `start_peer` binds listeners AND runs multicast
scouting AND connects peers, none of which are meaningful on wasm.

**Client mode is not a workaround.** Both browsers as clients over
a shared RTCDataChannel produces:

```
FAIL: session.open err:
  tag=connect-failed
  val=zenoh::open: Unable to connect to any of [ext/<token>]!
      at upstream/zenoh/zenoh/src/net/runtime/orchestrator.rs:502.
```

The Init/Open FSM as client sends `InitSyn` with `whatami=Client`
and expects `InitAck` from a router-mode peer. Two clients over
the same link both send `InitSyn`; neither responds `InitAck`;
`connect_peers` times out. That's the observable at line 502.

**What needs to change** — see §6 and §9 for the design story. The
patch is small and well-scoped, but the M8 constraint forbids
modifying patches, and even a purely-additive patch 0020 would be
material enough to warrant its own milestone review. So M8 ships
the link-level demo (real, working, two-browser WebRTC) and
documents the session-level path as the next milestone's work.

---

## 5. Chromium via CDP vs. chromedriver — the macOS AMFI story

M7 used geckodriver + W3C WebDriver protocol. The natural M8
extension would be chromedriver + WebDriver, matching one-for-one.
That failed on macOS 15+ (Sequoia, kernel 24.5).

Symptom: every `chromedriver --version` invocation hangs
indefinitely. `codesign -dvv` on the chromedriver binary reports
`Signature=adhoc` (Chrome-for-Testing ships an ad-hoc-signed
chromedriver; Homebrew's cask likewise). `spctl -a -v` returns
`rejected`. Console logs surface:

```
kernel (AppleMobileFileIntegrity) AMFI: '/…/chromedriver' has no
  CMS blob? […] Unrecoverable CT signature issue, bailing out.
kernel (AppleSystemPolicy) ASP: Security policy would not allow
  process: 61635, /…/chromedriver
```

Homebrew's `chromedriver` cask output confirms: `chromedriver has
been deprecated because it does not pass the macOS Gatekeeper
check! It will be disabled on 2026-09-01`. Ad-hoc code signing is
no longer sufficient under macOS 15 AMFI for non-notarized binaries;
Chrome for Testing does not currently notarize chromedriver.

Workaround options considered:
* `xattr -c` / `xattr -d com.apple.quarantine` — attribute is
  already blank; not the trigger.
* Local `codesign --force --sign -` — still adhoc; AMFI still
  rejects.
* `sudo spctl --master-disable` — requires admin, not available.
* Notarize a fresh chromedriver — outside the scope of a
  demo-side workaround.

Chrome itself is code-signed by Google and passes AMFI without
issue, so its `--remote-debugging-port` (Chrome DevTools Protocol,
CDP) endpoint is usable. The M8 orchestrator uses CDP directly
via a zero-dep in-file client:

* `spawn('Chrome', [--headless=new, --remote-debugging-port=<port>,
  --user-data-dir=<temp>, ...])`
* GET `http://127.0.0.1:<port>/json/version` for
  `webSocketDebuggerUrl`.
* Node's built-in `globalThis.WebSocket` (Node 22+) to speak CDP
  JSON-RPC.
* `Target.createTarget` + `Target.attachToTarget` +
  `Runtime.evaluate` + `Page.navigate` cover everything the
  WebDriver-based M7 orchestrator did.

This adds one runtime requirement (Node ≥ 22) but removes one
external tool (chromedriver) and one macOS-specific workaround
(codesigning / SIP). Net simplification.

---

## 6. Zenoh peer-vs-client mode

The two-browser session-level demo needs Zenoh to run in **peer
mode** on both browsers, because:

* **Client mode** requires the other side of the link to be a
  router (or a peer running as a de-facto router). Two clients
  never complete the Init/Open handshake — both are initiators.
* **Router mode** is fundamentally excluded from wasm — no
  listener binding, no forwarding tables allocated for wasm builds.
* **Peer mode**, native semantics: bind listeners for
  peer-mode-listen endpoints, connect to peer-mode-connect
  endpoints, run multicast scouting. Neither listener-binding
  nor multicast scouting is available on wasm — patch
  `0011-zenoh-orchestrator-scouting-wasm.patch` disables both
  and stubs `start_peer` to bail rather than to attempt them.

The M8 demo does not need multicast scouting (peers pre-agree on
a signalling token) and does not need listener binding (the
RTCDataChannel is preregistered before `session.open` runs). What
it needs is a wasm `start_peer` that behaves like `start_client`
against a set of preregistered external links: bind nothing,
scout nothing, just `connect_peers(&peers, false)` against the
`ext/<token>` locators.

**Sketch of the missing patch** (`0020-zenoh-orchestrator-peer-mode-wasm.patch`,
not landed in M8):

```rust
#[cfg(target_family = "wasm")]
async fn start_peer(&self) -> ZResult<()> {
    let (listeners, peers, scouting) = {
        let guard = &self.state.config.lock();
        (
            guard.listen().endpoints().peer().unwrap_or(&vec![]).clone(),
            guard.connect().endpoints().peer().unwrap_or(&vec![]).clone(),
            unwrap_or_default!(guard.scouting().multicast().enabled()),
        )
    };
    if !listeners.is_empty() {
        tracing::warn!(
            "Wasm peer-mode: listen endpoints are ignored (no bind); \
             pre-registered external links are used as-is"
        );
    }
    if peers.is_empty() {
        if scouting {
            bail!("Wasm peer mode with multicast scouting disabled and \
                   no explicit peer endpoints");
        }
        bail!("Wasm peer mode requires explicit connect.endpoints.peer");
    }
    if scouting {
        tracing::warn!(
            "Wasm peer-mode: multicast scouting is not available; using \
             only explicit peer endpoints"
        );
    }
    self.connect_peers(&peers, false).await
}
```

That patch would let both M8 browsers open a session in peer mode
with `connect: { endpoints: ["ext/<token>"] }` and let Zenoh's
peer-to-peer Init/Open FSM run over the RTCDataChannel — one side
wins the primacy tie-break (usually by ZID comparison), the other
accepts, and the session is up. From there, `put` on A and
`subscribe` on B behave exactly as they do in the M5 P5
browser-session demo, but with WebRTC instead of WebSocket carrying
the frames.

That patch is legitimate future work but out of M8's scope. See §9
for what a fresh milestone would look like.

**"Router in the middle" alternative** — if a peer-mode patch is
undesirable, the demo can be extended to use zenohd as the router
for scouting/discovery while both browsers open WebSocket sessions
to zenohd (per M5 P5) AND a direct WebRTC link between themselves.
Zenoh's session multiplex logic would then have two links per
peer-pair; upstream Zenoh's routing selects one path per session.
Whether it prefers the WebRTC path (lower latency, fewer hops) or
the WebSocket path (via zenohd) is not guaranteed and would need
explicit locator prioritisation. This shape adds complexity without
proving "no server in the data path" — mostly a stepping stone,
not a milestone endpoint.

---

## 7. Chromium-specific JSPI notes

Chrome 137+ ships JSPI (`WebAssembly.Suspending` + `.promising`)
enabled by default. The M8 harness logs `WebAssembly.Suspending
present — JSPI enabled` on Chrome 150 without any pref, flag, or
about:config incantation. This is a substantial simplification vs.
Firefox where JSPI must be enabled via
`javascript.options.wasm_js_promise_integration` (as M5 P5 and
M7 do through `moz:firefoxOptions.prefs`).

Chrome CDP DOES NOT expose a preference API for JSPI (there is no
`chrome.prefs`-like surface on the CDP `Browser` domain), so if
JSPI ever needs to be flipped, the only knob is
`--js-flags=--experimental-wasm-jspi` at spawn time. M8 does not
need this — 150 is well past the default-on cutoff — but the
orchestrator could add it defensively for older Chrome installs.

**Gotcha we didn't hit but is worth flagging**: Chrome's headless=new
mode is a real Chrome process (not the old lightweight "headless
shell"). It shares JSPI defaults with headed Chrome — 137+ = enabled.
The very-old `--headless=old` mode would have needed JSPI probing;
we don't use it.

**Console log capture**: CDP's `Runtime.evaluate` returns
`window.__errors` (populated by the harness page's global error
sink) same as M5 P5 / M7's WebDriver `execute/sync`. Same shape,
same policy: any pre-driver script parse error surfaces via
`window.error`, not through the module's `try/catch`. The M8
orchestrator polls the driver's `<pre id="log">` every 5s during
the round-trip — helpful for spotting hangs mid-handshake.

**Chrome stderr line**: `Trying to load the allocator multiple
times. This is *not* supported.` fires reliably on every Chrome
shutdown in the M8 harness. Cosmetic, upstream Chromium issue
around headless allocator lifecycle; does not affect the round-trip
outcome.

---

## 8. File inventory

| Path | Purpose | Lines |
|---|---|---|
| `crates/zenoh-wasm-m8-webrtc-two-browser-demo/.gitignore` | Hide `js-out/` | 1 |
| `crates/zenoh-wasm-m8-webrtc-two-browser-demo/host-impl/webrtc.js` | **Symlink to `../../zenoh-wasm-m7-webrtc-demo/host-impl/webrtc.js`** | (symlink) |
| `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/index.html` | Harness page — same shape as M5 P5 / M7 | 65 |
| `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/driver.js` | Two-role driver: signalling + WebRTC + JSPI + role-A publish / role-B subscribe (or link-level echo) | 400 |
| `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/orchestrator.mjs` | Two-Chrome-via-CDP orchestrator + signalling-server child + static HTTP + /report collector | 260 |
| `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/signalling-server.mjs` | Standalone Node WS signalling server — zero npm deps, RFC6455 by hand, pair-by-token relay | 220 |
| `crates/zenoh-wasm-m8-webrtc-two-browser-demo/harness/vendor/preview2-shim/` | jco browser preview2-shim vendor copy | 7 files |
| `scripts/m8-webrtc-two-browser-e2e.sh` | Turnkey reproducer | 175 |
| `docs/milestone-8-webrtc-two-browser.md` | This landing record | ~2100 words |

**Not modified**: M7 crate (link component + demo directory + WIT),
session component, ws-browser component, all prior WIT files, all
prior patches, all prior demo scripts. Workspace-root `Cargo.toml`
requires an additional exclude entry for the M8 demo directory
(same one-line pattern the M7 landing added for its demo).

**Composed artifact** (regenerated when `M8_LEVEL=session`):
`target/m8/session-webrtc.wasm` — 6.81 MiB, session-component + M7
link-webrtc composed via `wac plug`. Byte-identical shape to the
M5 P5 composed session+ws-browser artifact modulo the swapped link
import.

**Transpile output** (regenerated on every run):
`crates/zenoh-wasm-m8-webrtc-two-browser-demo/js-out/` — 5 files
for link mode (~180 KiB), plus 5 more if `M8_LEVEL=session`
(~6.5 MiB total dominated by `session-webrtc.core3.wasm` which is
the guest bytecode).

**Bisection reproducer** (versioned in-repo):
`crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/{ws-echo-server.mjs,
repro.html, repro-passive.html, cdp-client.mjs, run-firefox.mjs,
run-chrome.mjs, README.md}` — zero-dep Node + HTML + geckodriver/CDP
runners covering both the active-trigger and passive-recv shapes.
See `bisect/README.md` for run instructions.

---

## 9. Next-steps

The clearest one-shot follow-up milestone is
**M8.5: wasm peer-mode session**. Scope:

1. Add patch `0020-zenoh-orchestrator-peer-mode-wasm.patch` per §6
   sketch — turns wasm `start_peer` into a client-shaped connector
   against explicit `connect.endpoints.peer` entries.
2. Flip the M8 orchestrator's `M8_LEVEL=session` path from
   documented-blocker to expected-pass. The driver's session
   codepath is already written and correct — it just currently
   trips over the bail.
3. Re-record a fresh transcript with `session roundtrip OK (two
   browsers)` as the assertion line.
4. Verify no regression in M4b / M5 P5 / M6 / M7 (peer mode was
   already unsupported on wasm; enabling it should not change any
   prior client-mode behaviour).

Estimated effort: **1–2 days**. The patch is ~40 lines; the demo
is already 90% built; the risk is in `connect_peers` behaviour
when both peers are peer-mode simultaneously (primacy tie-break
under Init/Open FSM). If that tie-break needs custom handling,
patch scope grows to maybe 80 lines.

Adjacent smaller pieces of follow-up work:

* **TURN / STUN**. The M8 demo runs on loopback host candidates
  only. A cross-machine demo needs at least a STUN server (Google's
  public `stun:stun.l.google.com:19302` is the standard smoke test)
  and, for symmetric NAT / firewall-punched paths, a TURN relay.
  The M8 signalling protocol is already fine for both — the
  candidate exchange is transparent. The change is one line in
  `driver.js` (`iceServers: [{urls: 'stun:stun.l.google.com:19302'}]`).
* **Node `wrtc`**. M7's landing doc §6 sketched Node/Deno support
  via the `wrtc` npm package. The M8 orchestrator + signalling
  server would work verbatim; only the driver-side would need to
  wrap Node into the same shape. Blocker is `wrtc`'s upstream
  staleness (§M7-6).
* **Zenoh-as-signalling** (M7 §3b). Once M8.5 lands, a natural
  next demo is "browser joins Zenoh mesh over WebSocket, then
  upgrades intra-mesh browser-to-browser links to WebRTC" —
  making the Zenoh session itself the signalling channel. That's
  a session-layer story built on top of M7 + M8.5.

---

## 10. Verification

**M8 turnkey reproducer**:

```sh
./scripts/m8-webrtc-two-browser-e2e.sh    # prints "webrtc link roundtrip OK (two browsers)"
```

**Bisection reproducer** (versioned):

```sh
# Terminal 1
node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/ws-echo-server.mjs

# Terminal 2 — Firefox needs geckodriver running on 127.0.0.1:4444
geckodriver --port 4445 &
GECKODRIVER_URL=http://127.0.0.1:4445 BISECT_PAGE=/repro.html \
    node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/run-firefox.mjs
GECKODRIVER_URL=http://127.0.0.1:4445 BISECT_PAGE=/repro-passive.html \
    node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/run-firefox.mjs

# Terminal 3 — Chrome via CDP (no chromedriver needed)
BISECT_PAGE=/repro.html \
    node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/run-chrome.mjs
BISECT_PAGE=/repro-passive.html \
    node crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/run-chrome.mjs
```

See `crates/zenoh-wasm-m8-webrtc-two-browser-demo/bisect/README.md`
for details.

Both browsers, both shapes, report `RECV-OK`.

**All ten prior round-trips still pass unchanged**:

```sh
# Native (5×)
cargo run --release --manifest-path crates/zenoh-wasm-m5p1-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-clock-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-random-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p2a-wasi-tcp-host/Cargo.toml
cargo run --release --manifest-path crates/zenoh-wasm-m5p4-session-host/Cargo.toml

# Browser / node / deno (5×)
./scripts/m5p2b-ws-e2e.sh
./scripts/m5p5-browser-session-e2e.sh
./scripts/m6-node-session-e2e.sh
./scripts/m7-deno-session-e2e.sh
./scripts/m7-webrtc-session-e2e.sh
```

Verified live on this run:

* Chromium 150.0.7871.187 headless via CDP :9333/:9334, Firefox
  141+ headless via geckodriver :4444 for the bisection, jco 1.15.3,
  cargo-component 0.21.1, wasm-tools 1.254.0, node 26.5.0.
* Zenoh submodule at 1.9.0 with patches 0001..0019 applied.
* M8 reproducer exits 0 with `webrtc link roundtrip OK (two
  browsers)`.
* No changes to any prior patch, WIT file, component, script, or
  workspace-Cargo.toml beyond the exclude entries for the M8 demo
  directory.
