// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 19 — N-browser WebRTC MESH driver.
//
// Extends the M8 two-browser session-level driver to N peers. Each
// browser runs with a self-chosen `peerId` (`?peerId=<id>`) and a
// shared `?token=`. They connect to the M19 signalling server which
// broadcasts join/leave events and routes offer/answer/ice frames
// pairwise. Each browser maintains:
//
//   * `pcMap: Map<peerId, RTCPeerConnection>` — one PC per peer pair.
//   * `dcMap: Map<peerId, RTCDataChannel>`    — one DC per peer pair.
//   * `sessConfigEndpoints`                    — one `ext/<token>:<self>-<other>`
//                                                for every PAIR direction.
//
// # Pairing initiator convention
//
// The joiner offers to every listed existing peer. When a `peers-list`
// arrives, this browser (fresh) creates an RTCPeerConnection to each
// existing peer, calls createDataChannel + createOffer, and sends the
// offer via signalling `{type:'offer', to:<other>, sdp}`. When a
// `peer-joined` arrives, this browser waits for that peer's offer;
// on `{type:'offer', from:<other>}` it creates an RTCPeerConnection,
// installs `ondatachannel`, calls setRemoteDescription + createAnswer,
// sends `{type:'answer', to:<other>, sdp}`.
//
// This deterministic direction avoids the SDP collision problem M8
// documents in its patch 0021 landing (both peers calling open_link
// deadlocks the Init/Open FSM).
//
// # Zenoh peer-mode topology
//
// Each pairwise DataChannel is registered with the M7 link-webrtc
// component under a per-pair token: `ext/<token>:<self>-<other>`
// (initiator side) and `ext/<token>:<other>-<self>` (responder side).
// The joiner is the initiator to existing peers; existing peers are
// the responder to the joiner. Session config threads:
//
//   * `connect.endpoints` — every pair's connect-token (both
//                            initiator and responder register connect,
//                            same as M9 patch 0021 semantics).
//   * `listen.endpoints`  — only when this peer is the responder for
//                            that pair (same asymmetry as M9).
//
// Zenoh peer-mode with multiple links routes samples via each peer's
// routing table — not full N² required for connectivity; a linear
// chain suffices, though N² gives lowest per-hop latency. For N=3 we
// use a full-mesh topology by default (every pair has its own DC).
//
// # Assertion (M19 roundtripn)
//
// Each peer publishes SAMPLE_COUNT samples on `demo/m19/<peerId>`
// then subscribes to `demo/m19/**` and counts distinct sources.
// Success requires observing at least (N-1) DISTINCT peer sources —
// i.e. each peer saw samples from every OTHER peer.
//
// Emits `M19_RESULT peer=<id> observed_peers=<K> expected_peers=<N-1> got=<n> total=<total>`
// per peer. The orchestrator scrapes these lines and asserts.

import { registerPreconnected } from '../host-impl/webrtc.js';
import { computeChordTopology } from './topology.mjs';
// M40-nat-impl-phase4 — SDP negotiation extensions (session-level
// trickle-ICE annotation + m=application max-message-size + bandwidth
// hint). Pure post-process on the string returned by createOffer /
// createAnswer; idempotent and forgiving of pre-existing lines. See
// docs/milestone-40-nat-impl-phase4.md for the full attribute list
// and the kill-switch story.
import { mungeSessionDescription } from './sdp-munge.mjs';

const params = new URLSearchParams(location.search);
const peerId = params.get('peerId') || `p-${Date.now().toString(36)}`;
const token = params.get('token') || `local-${Date.now().toString(36)}`;
const sigHost = params.get('sig') || `ws://${location.host.split(':')[0]}:9988`;
const zenohMode = (params.get('mode') || 'peer').toLowerCase();
const KEY_EXPR = params.get('key') || `demo/m19/${peerId}`;
const KEY_SEL = params.get('sel') || 'demo/m19/**';
const SAMPLE_COUNT = Math.max(1, Math.min(999, parseInt(params.get('count') || '5', 10)));
const SAMPLE_IDLE_TIMEOUT_MS = Math.max(500, parseInt(params.get('idlems') || '20000', 10));
// M33-mesh-scale — HOLD_AFTER_DONE_MS: after this peer reaches
// distinct=EXPECTED (fully observed all others), stay alive publishing
// lightweight keep-alives on our own key for HOLD_AFTER_DONE_MS ms
// before tearing down the session. The motivation is the Chord
// "finish-before-observed" race M32-multi-machine identified at
// N=60/N=80: a fast peer would hit distinct=N-1 within ~30s, close
// its DC/PC, and vanish from the Chord routing graph — leaving
// slower observers (still busy setting up their own subscriptions
// via multi-hop Chord forwarding) with no path to that peer's
// samples for the tail of their subscribe window.
//
// Holding the fast peer OPEN for HOLD_AFTER_DONE_MS after its own
// completion keeps its wasm session alive (pump still running,
// subscriber still draining, publisher still emitting) and — most
// importantly — keeps the peer's outbound face live so it continues
// forwarding successor traffic across Chord's multi-hop topology
// while the slower peers catch up. See docs/milestone-33-mesh-scale.md
// for the fix design and the N=60/80/100/120 stretch results.
//
// Default 30000 (30s). Set to 0 to opt out (restores pre-M33
// behaviour of tearing down as soon as own distinct-count is met).
// Threaded through from the orchestrator via ?holdAfterDoneMs=;
// scripts/m33-chord-*.sh use env `M19_HOLD_AFTER_DONE_MS`.
const HOLD_AFTER_DONE_MS = Math.max(0, parseInt(params.get('holdAfterDoneMs') || '30000', 10));
// M33-mesh-scale (N=80 flake fix): the keep-alive interval defaults to
// 5000ms (5s) rather than the original 500ms. At N=80+ the aggregate
// keep-alive traffic across all held peers (79 peers × 2 keep-alives
// per second in the 500ms case) overwhelmed each browser's wasm
// subscriber queue and Chrome's JS main thread, causing entire mesh
// shards to freeze around the T ≈ 80s mark. 5s intervals give
// (79 × 0.2) = 16 keep-alives/sec incoming per peer, well within
// what Chrome + wasm can handle at N=120. A late-subscribing observer
// only needs to see ONE fresh sample from us to record the distinct
// source, so a 5s cadence over a 30s hold (6 keep-alives) is
// plenty. Explicit low rate here is safer than trying to shape it
// per-N; larger N runs just get more room.
const HOLD_KEEPALIVE_INTERVAL_MS = Math.max(50, parseInt(params.get('holdKeepaliveMs') || '5000', 10));
// Expected number of OTHER peers (mesh size N - 1). Used to size the
// subscriber's "wait for all peers" loop. Threaded through from the
// orchestrator via ?expectedPeers=.
const EXPECTED_PEERS = Math.max(1, parseInt(params.get('expectedPeers') || '2', 10));
// M23-mesh (Item B) — mesh topology. `full` = every peer connects
// to every other peer (M19/M22 default). `chord` = each peer only
// connects to its O(log N) Chord successors + reciprocal edges;
// samples reach non-adjacent peers via Zenoh peer-mode forwarding
// (requires single-session multi-link, i.e. ?multiLink=1). The full
// peer roster is threaded through via ?allPeers=<csv> so every peer
// computes the same topology graph deterministically.
const TOPOLOGY = (params.get('topology') || 'full').toLowerCase();
const ALL_PEERS = (params.get('allPeers') || '').split(',').filter(Boolean);
// M35-chord-fragmentation — mesh setup timeout is env-tunable now.
// Pre-M35 the buggy Chord topology collapsed to a degree-2 ring, so
// each peer only had to open 2 pairs during setup — the hardcoded
// 60000ms deadline was plenty. The RING_BITS fingertip fix restores
// classic Chord degree (~14 pairs per peer at N=100, up to ~40 for
// hub-position peers), and 60s is no longer enough at N>=60 when
// the boot burst + sig-server routing tax stack up.
// Default is now 180000ms (3 min) which comfortably covers N=100+
// on the same-machine harness. Set `meshSetupTimeoutMs` in the URL
// to override per-run (larger for scale runs, smaller for CI).
const MESH_SETUP_TIMEOUT_MS = Math.max(
    5000,
    parseInt(params.get('meshSetupTimeoutMs') || '180000', 10),
);
// Ice servers passed through as JSON array. Empty = loopback host
// candidates only. See M19 landing doc for cross-machine deployment.
// M39-nat-impl-phase2 — the orchestrator side now auto-assembles the
// array via harness/ice-config.mjs::buildIceServers (STUN entry +
// optional operator-provided TURN entry from M19_TURN_* env vars).
// The driver stays passive: it just parses whatever the orchestrator
// sent and hands it to `new RTCPeerConnection`. WebRTC's built-in ICE
// handles the actual STUN reflex + TURN allocation using the URLs
// and credentials in this array — there is no hand-rolled TURN
// client in the browser.
const ICE_SERVERS = (() => {
    const raw = params.get('iceServers');
    if (!raw) return [];
    try {
        const parsed = JSON.parse(raw);
        if (!Array.isArray(parsed)) return [];
        return parsed;
    } catch (_e) { return []; }
})();
// Redact TURN credentials for any log line / /report POST that might
// echo the iceServers config. Only the array handed to
// RTCPeerConnection keeps the real values. Mirrors
// harness/ice-config.mjs::redactIceServers on the orchestrator side.
function redactIceServersForLog(list) {
    if (!Array.isArray(list)) return list;
    return list.map((entry) => {
        if (!entry || typeof entry !== 'object') return entry;
        const hasCred = entry.credential !== undefined && entry.credential !== null && entry.credential !== '';
        const hasUser = entry.username !== undefined && entry.username !== null && entry.username !== '';
        if (!hasCred && !hasUser) return { ...entry };
        return {
            ...entry,
            ...(hasUser ? { username: '<TURN-USERNAME>' } : {}),
            ...(hasCred ? { credential: '<TURN-CREDENTIAL>' } : {}),
        };
    });
}

// M38-nat-impl-phase1 — reflexive (public) IP:port for THIS browser,
// discovered by the orchestrator via a Node.js STUN client
// (harness/stun-client.mjs) BEFORE the browser is launched. The
// orchestrator threads the values through as URL query params
// `publicHost` and `publicPort`; when either is absent (STUN
// disabled, unreachable, or same-LAN deployment), both remain null
// and the peer registers with the sig-server without a public
// address entry. Downstream: the sig-server includes these in its
// peers-list / peer-joined broadcasts so every OTHER peer sees this
// peer's advertised public address. See docs/milestone-38-nat-impl-
// phase1.md §"Runbook" for how to verify.
const PUBLIC_HOST = params.get('publicHost') || '';
const PUBLIC_PORT_RAW = params.get('publicPort') || '';
const PUBLIC_PORT = (() => {
    const n = parseInt(PUBLIC_PORT_RAW, 10);
    if (!Number.isFinite(n) || n <= 0 || n > 65535) return 0;
    return n;
})();
const PUBLIC_ADDRESS = (PUBLIC_HOST && PUBLIC_PORT)
    ? { host: PUBLIC_HOST, port: PUBLIC_PORT }
    : null;

// M40-nat-impl-phase3 — ICE candidate trickling toggle. Default is
// trickle-ON (the WebRTC textbook flow: send the SDP offer/answer
// immediately after `setLocalDescription`, then stream each candidate
// as `pc.onicecandidate` fires it via a dedicated `ice-candidate`
// signalling frame — plus a single `ice-candidate-done` marker when
// gathering completes). Setting `?iceTrickleDisabled=1` on the URL
// (threaded from `M19_ICE_TRICKLE_DISABLED=1` on the orchestrator
// env) flips the driver to the pre-trickle path: the peer waits for
// `iceGatheringState === "complete"` — meaning every host + srflx +
// (if TURN configured) relay candidate has been gathered — before
// sending the SDP; no `ice-candidate` frames go out at all because
// every candidate is embedded in the SDP `a=candidate` lines already.
//
// Purpose: A/B comparison of connection-establishment latency. Trickle
// wins by 200-500 ms in cross-NAT topologies because the offer/answer
// hits the remote peer before STUN reflex + (if TURN) TURN allocation
// complete; the DC can open on the first candidate pair while more
// candidates keep flowing. Non-trickle is the classic "wait for
// gathering-complete first" flow that older WebRTC stacks defaulted
// to before RFC 8838 (Trickle ICE) shipped.
const ICE_TRICKLE_DISABLED = (params.get('iceTrickleDisabled') || '') === '1';
// M40-nat-impl-phase4 — SDP negotiation extensions kill-switch. The
// orchestrator reads env `M19_SDP_EXTENSIONS_DISABLED=1` and threads
// it through as `?sdpExtensionsDisabled=1`. When true, every SDP
// produced by createOffer/createAnswer is handed to
// `setLocalDescription` VERBATIM — no session-level a=ice-options:
// trickle, no m=application max-message-size, no bandwidth hint.
// Enables A/B comparison against browser-native SDP for regression
// isolation.
const SDP_EXTENSIONS_DISABLED = params.get('sdpExtensionsDisabled') === '1';
// M41-nat-turn-live — `iceTransportPolicy` opt-in. Threaded from the
// orchestrator's `M19_ICE_RELAY_ONLY=1` env var as
// `?iceTransportPolicy=relay`. When present, this is passed to
// `new RTCPeerConnection({ iceServers, iceTransportPolicy })` which
// filters out `host` + `srflx` candidates entirely — the ONLY path
// the ICE agent will consider is a `relay` candidate obtained from a
// TURN allocation. Used by scripts/m41-nat-turn-local.sh to prove
// TURN is actually on the wire (a successful pairing under relay-only
// mode implies TURN allocated + relayed data). Absent (or an invalid
// value) means undefined -- byte-identical to the pre-M41 flow (WebRTC
// treats missing as `all`).
const ICE_TRANSPORT_POLICY = (() => {
    const raw = (params.get('iceTransportPolicy') || '').toLowerCase();
    // Per the WebRTC spec the only valid values are 'all' (default) and
    // 'relay'. Reject anything else to avoid handing the browser a
    // typo'd value that would throw at construction time.
    if (raw === 'relay' || raw === 'all') return raw;
    return undefined;
})();

const logEl = document.getElementById('log');
const logLines = [];
function log(msg) {
    const stamp = new Date().toISOString().slice(11, 23);
    const line = `[${stamp}] [${peerId}] ${msg}`;
    logLines.push(line);
    if (logEl) logEl.textContent = logLines.join('\n');
    console.log(line);
}

// M41-nat-latency-instrument — extras (default {}) merges into the
// /report payload alongside the legacy fields. Used to carry the
// per-pair `timings` map + the `iceTrickleDisabled` flag so the
// orchestrator can aggregate latency deltas across peers. Additive
// only: the pre-M41 fields (`peerId`, `token`, `status`, `detail`,
// `log`) are unchanged so any older orchestrator that predates M41
// still parses the payload cleanly (extras are ignored, not rejected).
async function reportResult(status, detail, extras = {}) {
    try {
        await fetch('/report', {
            method: 'POST',
            headers: { 'content-type': 'application/json' },
            body: JSON.stringify({
                peerId, token, status, detail, log: logLines.join('\n'),
                ...extras,
            }),
        });
    } catch (e) {
        console.error('failed to POST /report:', e);
    }
}

const enc = new TextEncoder();
const dec = new TextDecoder();

// ---------------------------------------------------------------------
// Signalling client
// ---------------------------------------------------------------------
class Signal {
    constructor(url) {
        this._ws = new WebSocket(url);
        this._openP = new Promise((resolve, reject) => {
            this._ws.addEventListener('open', () => resolve(), { once: true });
            this._ws.addEventListener('error', () => reject(new Error('sig open err')), { once: true });
        });
        this._handlers = new Map();
        this._ws.addEventListener('message', (evt) => {
            let msg;
            try {
                msg = JSON.parse(typeof evt.data === 'string' ? evt.data : dec.decode(evt.data));
            } catch (e) {
                log(`sig: bad JSON: ${e}`);
                return;
            }
            const h = this._handlers.get(msg.type);
            if (h) h(msg);
            else log(`sig: unhandled type=${msg.type}`);
        });
        this._ws.addEventListener('close', () => log('sig closed'));
        this._ws.addEventListener('error', () => log('sig errored'));
    }
    async waitOpen() { return this._openP; }
    on(type, fn) { this._handlers.set(type, fn); }
    send(msg) {
        if (this._ws.readyState === 1) this._ws.send(JSON.stringify(msg));
        else log(`sig: dropped (not open) type=${msg.type}`);
    }
    close() { try { this._ws.close(); } catch (_) {} }
}

// ---------------------------------------------------------------------
// M19 mesh: per-pair PeerConnection factory. Returns a Promise that
// resolves once THIS pair's RTCDataChannel is open. Registers the
// resulting DC with the M7 host-impl under a per-pair token.
//
// `mode` is 'offerer' or 'answerer'. Offerer creates the DataChannel
// and creates+sends the SDP offer; answerer waits for the offer,
// answers, and adopts the datachannel from `ondatachannel`.
// ---------------------------------------------------------------------
function makePairConn(sig, remotePeerId, mode) {
    // M41-nat-turn-live — only include `iceTransportPolicy` in the
    // config object when the URL param resolved to a valid value; a
    // literal `undefined` is fine but the conditional keeps the
    // constructor-arg shape byte-identical to the pre-M41 baseline
    // for the default (unset) path.
    const pcConfig = ICE_TRANSPORT_POLICY
        ? { iceServers: ICE_SERVERS, iceTransportPolicy: ICE_TRANSPORT_POLICY }
        : { iceServers: ICE_SERVERS };
    const pc = new RTCPeerConnection(pcConfig);
    const pairToken = mode === 'offerer'
        ? `${token}:${peerId}-${remotePeerId}`
        : `${token}:${remotePeerId}-${peerId}`;
    // The other side computes its dial-token by mirroring: initiator's
    // `<self>-<other>` becomes responder's `<other>-<self>` which
    // reads the same string. So `pairToken` is symmetric between the
    // pair — both sides use it to register their end of the DC and
    // both sides pass it into `connect.endpoints`.

    // M22 (fix for M20 item 10 regression): expose per-pair setup state
    // so the establishMesh peer-left handler can distinguish "pair is
    // done handshaking, safe to tear down" from "pair still connecting,
    // teardown would break session.open".
    //   * `isOpen` — flips true once the pair's DataChannel opens
    //     (i.e. when `pair.open()` resolves). Covers the ICE-churn
    //     window before session.open even starts.
    //   * `sessionReady` — set by openPairSession after session.open +
    //     subscribe complete. Covers the wasm Init/Open window during
    //     which a mistimed DC/PC close would suspend the guest task
    //     on JSPI forever. See the peer-left handler in establishMesh
    //     for the full rationale.
    const state = { isOpen: false, sessionReady: false };

    let dc = null;
    let dcOpenResolve, dcOpenReject;
    const dcOpenP = new Promise((r, j) => { dcOpenResolve = r; dcOpenReject = j; });
    setTimeout(() => dcOpenReject(new Error(`dc did not open with ${remotePeerId} (state=${dc ? dc.readyState : 'null'})`)), 30000);

    // M41-nat-latency-instrument — per-pair wall-clock timing capture
    // for A/B latency measurement of ICE trickling vs the pre-trickle
    // baseline. Every field is a `performance.now()` sample (fractional
    // ms since the browser navigation) or `null` if the event never
    // fired. Deltas between fields are what M41 downstream analysis
    // consumes; storing absolute stamps (rather than pre-computed
    // deltas) keeps the raw data auditable and lets a future analysis
    // pass compute new deltas without a driver-side change.
    //
    // Field meanings (see docs/milestone-41-nat-latency-instrument.md
    // for the causal-order diagram):
    //
    //   gatherStart                  — first `onicecandidate` fire OR
    //                                  `setLocalDescription` resolve,
    //                                  whichever comes first. The
    //                                  onicecandidate fire is the more
    //                                  reliable signal because it
    //                                  cannot fire until the ICE agent
    //                                  actually starts gathering.
    //                                  setLocalDescription is a
    //                                  fallback for the rare browser
    //                                  that reorders those events.
    //   firstCandidateSent           — the first `ice-candidate` frame
    //                                  put on the signalling wire.
    //                                  `firstCandidateSent - gatherStart`
    //                                  approximates "how fast does the
    //                                  ICE agent produce its first
    //                                  candidate" — near-0 for a
    //                                  local-host candidate, several
    //                                  hundred ms for a srflx / relay
    //                                  candidate on a residential NAT.
    //   remoteDescriptionSet         — when the remote SDP lands. In
    //                                  trickle mode this frees up the
    //                                  buffered-candidate flush path.
    //   gatheringComplete            — when
    //                                  `pc.iceGatheringState === 'complete'`.
    //                                  In non-trickle mode this is the
    //                                  gate that had to fire before
    //                                  the SDP could be sent.
    //   firstCandidatePairEstablished — when `pc.iceConnectionState`
    //                                  first flips to `'connected'` or
    //                                  `'checking'` (whichever
    //                                  transition happens first for
    //                                  the winning pair). Proxies
    //                                  "ICE agent found a viable pair".
    //   dataChannelOpen              — when the DC's `onopen` fires.
    //                                  The end-to-end handshake
    //                                  completion signal. This is what
    //                                  session.open blocks on.
    const timings = {
        gatherStart: null,
        firstCandidateSent: null,
        remoteDescriptionSet: null,
        gatheringComplete: null,
        firstCandidatePairEstablished: null,
        dataChannelOpen: null,
    };
    function stampGatherStart() {
        if (timings.gatherStart === null) timings.gatherStart = performance.now();
    }

    // M42-nat-live-browser — capture the selected candidate-pair
    // classification at dc-open time. Populated by captureIceStats()
    // from `pc.getStats()`; passed through to the /report payload for
    // orchestrator-side assertion. All IP addresses are redacted to
    // `<PUBLIC-IPv4>` / `<RELAY-IPv4>` / `<HOST-IPv4>` placeholders
    // before leaving the browser so nothing sensitive lands in the
    // orchestrator log or the shipped milestone doc.
    //
    // Fields:
    //   * localCandidateType / remoteCandidateType — RFC 8445
    //     candidate-type: 'host' | 'srflx' | 'prflx' | 'relay'.
    //     Relay-only mode requires BOTH sides be 'relay'.
    //   * relayProtocol — 'udp'|'tcp'|'tls' when the local candidate is
    //     a relay (RFC 8656 XOR-RELAYED-ADDRESS came in via this
    //     transport); null otherwise.
    //   * url — the ICE server URL that produced the candidate (STUN or
    //     TURN URL). Useful for cross-checking against the configured
    //     iceServers list.
    //   * localIpRedacted / remoteIpRedacted — placeholder tokens
    //     (loopback stays as literal 127.0.0.1; 10.*/172.16-31.*/
    //     192.168.* stay as literal RFC-1918; anything else becomes
    //     `<PUBLIC-IPv4>` / `<RELAY-IPv4>`).
    //   * portRedacted — placeholder `<PORT>`.
    //   * nominated — whether the pair was actually nominated.
    //   * state — 'succeeded' when ICE picked the pair.
    //   * error — populated when getStats() throws or no succeeded pair
    //     is found (rare — indicates a mis-diagnosed connectivity path).
    const iceStats = { captured: false };
    function redactIp(ip) {
        if (!ip) return null;
        // Loopback: safe to log literally.
        if (ip === '127.0.0.1' || ip === '::1') return ip;
        // IPv6: don't try to classify, just placeholder any non-loopback.
        if (ip.includes(':')) return '<PUBLIC-IPv6>';
        // RFC 1918 private ranges: safe to log literally (they don't
        // identify a public host and often help disambiguate a same-LAN
        // pair from a cross-NAT pair when debugging).
        const parts = ip.split('.').map((p) => parseInt(p, 10));
        if (parts.length !== 4 || parts.some((p) => Number.isNaN(p))) {
            return '<INVALID-IPv4>';
        }
        if (parts[0] === 10) return ip;
        if (parts[0] === 172 && parts[1] >= 16 && parts[1] <= 31) return ip;
        if (parts[0] === 192 && parts[1] === 168) return ip;
        // Link-local: safe to log literally.
        if (parts[0] === 169 && parts[1] === 254) return ip;
        // Anything else: placeholder. Distinguish relay from public
        // reflexive so the summary reads clearly.
        return '<PUBLIC-IPv4>';
    }
    async function captureIceStats(labelForLog) {
        if (iceStats.captured) return;
        iceStats.captured = true;
        try {
            const report = await pc.getStats();
            // Find the succeeded, nominated candidate-pair (or any
            // succeeded pair if none is nominated — some
            // implementations don't set nominated on the final pair).
            let selected = null;
            for (const s of report.values()) {
                if (s.type !== 'candidate-pair') continue;
                if (s.state !== 'succeeded') continue;
                if (s.nominated) { selected = s; break; }
                if (selected === null) selected = s;
            }
            if (!selected) {
                iceStats.error = 'no succeeded candidate-pair in getStats() report';
                log(`m42[${labelForLog}]: getStats — no succeeded candidate-pair`);
                return;
            }
            const local = report.get(selected.localCandidateId);
            const remote = report.get(selected.remoteCandidateId);
            iceStats.localCandidateType = local ? local.candidateType : null;
            iceStats.remoteCandidateType = remote ? remote.candidateType : null;
            iceStats.relayProtocol = local ? (local.relayProtocol || null) : null;
            iceStats.url = local ? (local.url || null) : null;
            const localIp = local ? (local.ip || local.address || null) : null;
            const remoteIp = remote ? (remote.ip || remote.address || null) : null;
            iceStats.localIpRedacted = redactIp(localIp);
            iceStats.remoteIpRedacted = redactIp(remoteIp);
            // Override placeholder when this is a relay candidate — the
            // orchestrator-side assertion + doc want the classification
            // to distinguish TURN relay from server-reflexive.
            if (iceStats.localCandidateType === 'relay' &&
                iceStats.localIpRedacted === '<PUBLIC-IPv4>') {
                iceStats.localIpRedacted = '<RELAY-IPv4>';
            }
            if (iceStats.remoteCandidateType === 'relay' &&
                iceStats.remoteIpRedacted === '<PUBLIC-IPv4>') {
                iceStats.remoteIpRedacted = '<RELAY-IPv4>';
            }
            iceStats.portRedacted = '<PORT>';
            iceStats.nominated = !!selected.nominated;
            iceStats.state = selected.state;
            log(`m42[${labelForLog}]: selected pair local=${iceStats.localCandidateType}@${iceStats.localIpRedacted}:${iceStats.portRedacted} remote=${iceStats.remoteCandidateType}@${iceStats.remoteIpRedacted}:${iceStats.portRedacted} relayProtocol=${iceStats.relayProtocol} url=${iceStats.url} nominated=${iceStats.nominated}`);
        } catch (e) {
            iceStats.error = e && e.message ? e.message : String(e);
            log(`m42[${labelForLog}]: getStats — err ${iceStats.error}`);
        }
    }

    function hookDc(channel) {
        dc = channel;
        dc.addEventListener('open', () => {
            log(`dc[${remotePeerId}]: open`);
            state.isOpen = true;
            // M41-nat-latency-instrument — dcOpen is the terminal event
            // for the handshake window; stamping it here (rather than in
            // the pair.open() await site) keeps the timing tied to the
            // actual browser-visible open transition, unaffected by
            // any queued microtask latency in the caller.
            timings.dataChannelOpen = performance.now();
            // M42-nat-live-browser — fire the getStats() capture as
            // soon as DC opens. Fire-and-forget so the DC-open path
            // stays synchronous; the promise settles by the time the
            // pair.open() resolution chain reaches the /report POST.
            captureIceStats(remotePeerId).catch(() => {});
            dcOpenResolve(dc);
        });
        dc.addEventListener('close', () => log(`dc[${remotePeerId}]: close`));
        dc.addEventListener('error', (e) => log(`dc[${remotePeerId}]: error ${e && e.error && e.error.message}`));
    }

    if (mode === 'offerer') {
        dc = pc.createDataChannel('zenoh', { ordered: true });
        hookDc(dc);
    } else {
        pc.addEventListener('datachannel', (evt) => {
            log(`pc[${remotePeerId}]: ondatachannel`);
            hookDc(evt.channel);
        });
    }

    pc.addEventListener('iceconnectionstatechange', () => {
        log(`pc[${remotePeerId}]: iceConnectionState=${pc.iceConnectionState}`);
        // M41-nat-latency-instrument — first-viable-pair-established
        // proxy. `'checking'` fires when the agent starts running
        // connectivity checks on a discovered pair; `'connected'`
        // fires when the first pair actually completes. Either is a
        // reasonable proxy for "the ICE round-trip found something
        // that works" — capture whichever fires first to keep the
        // measurement independent of how granularly a given browser
        // exposes the intermediate states.
        if (timings.firstCandidatePairEstablished === null &&
            (pc.iceConnectionState === 'checking' ||
             pc.iceConnectionState === 'connected')) {
            timings.firstCandidatePairEstablished = performance.now();
        }
    });
    pc.addEventListener('connectionstatechange', () =>
        log(`pc[${remotePeerId}]: connectionState=${pc.connectionState}`));
    pc.addEventListener('icegatheringstatechange', () => {
        // M41-nat-latency-instrument — gatheringComplete stamp. Fires
        // exactly once per pair when the ICE agent finishes gathering
        // (host + srflx + relay candidates, up to the configured
        // iceServers). In trickle mode this is diagnostic; in
        // non-trickle mode this is the gate that unblocks the SDP send.
        if (pc.iceGatheringState === 'complete' &&
            timings.gatheringComplete === null) {
            timings.gatheringComplete = performance.now();
        }
    });

    // M40-nat-impl-phase3 — buffer remote ICE candidates that arrive
    // BEFORE setRemoteDescription completes and flush them on resolve.
    // Race: with trickle-ICE, a remote peer can emit its first
    // `ice-candidate` frame before its offer/answer round-trip lands
    // here — `pc.addIceCandidate()` throws
    // `InvalidStateError: The remote description was null` in that
    // window. The buffer-and-flush guard was already present pre-M40
    // for the legacy `ice` frame; M40 keeps the same shape and reuses
    // it for the new `ice-candidate` frame path.
    let remoteSet = false;
    const pendingIce = [];
    async function addRemoteIce(cand) {
        if (cand === null) return;
        try { await pc.addIceCandidate(cand); }
        catch (e) { log(`pc[${remotePeerId}]: ice add err ${e.message}`); }
    }

    // M40-nat-impl-phase3 — per-pair trickle-frame counters. Surfaced
    // at pair open + on peer-left so operators can eyeball how many
    // candidates each side generated / observed. In steady-state a
    // typical residential-NAT peer emits ~3-5 candidates (host, srflx,
    // possibly relay) per pair; the `ice-candidate-done` marker fires
    // exactly once per side.
    const trickleStats = {
        sent: 0,
        sentDone: 0,
        recv: 0,
        recvDone: 0,
        recvBuffered: 0,
    };

    // M40-nat-impl-phase3 — trickle emission. Fires whenever the
    // WebRTC ICE agent gathers a new candidate. `evt.candidate === null`
    // is the "no more candidates" marker (equivalent to
    // `iceGatheringState === "complete"`); we translate it to a
    // dedicated `ice-candidate-done` frame so the receiver can log a
    // clean end-of-stream instead of having to sentinel-check on
    // `candidate === null` inside the `ice-candidate` handler.
    //
    // When `ICE_TRICKLE_DISABLED === true` we suppress all trickle
    // sends: every gathered candidate is already embedded in the SDP
    // `a=candidate` lines that go out with the offer/answer once
    // `iceGatheringState === "complete"` (see `waitForGatheringComplete`
    // below). Skipping the trickle frames in that mode keeps the
    // signalling channel identical to the pre-trickle WebRTC flow so
    // A/B comparisons are apples-to-apples.
    pc.addEventListener('icecandidate', (evt) => {
        // M41-nat-latency-instrument — first onicecandidate fire is
        // the earliest observable moment "the ICE agent started
        // gathering". Stamp gatherStart even when trickling is
        // disabled (the agent still gathers; the frames just don't go
        // out on the sig wire). This lets the non-trickle A/B baseline
        // report the same gatherStart origin as the trickle-on run.
        stampGatherStart();
        if (ICE_TRICKLE_DISABLED) return;
        if (evt.candidate) {
            const cand = evt.candidate.toJSON();
            sig.send({
                type: 'ice-candidate',
                to: remotePeerId,
                candidate: {
                    candidate: cand.candidate,
                    sdpMid: cand.sdpMid,
                    sdpMLineIndex: cand.sdpMLineIndex,
                    usernameFragment: cand.usernameFragment,
                },
            });
            trickleStats.sent++;
            // M41-nat-latency-instrument — firstCandidateSent stamp.
            // In trickle mode this is typically within a millisecond
            // or two of gatherStart (the first candidate is a host
            // candidate the agent already knew about). The delta
            // widens only if the sig-server send path is congested.
            if (timings.firstCandidateSent === null) {
                timings.firstCandidateSent = performance.now();
            }
        } else {
            sig.send({ type: 'ice-candidate-done', to: remotePeerId });
            trickleStats.sentDone++;
            log(`pc[${remotePeerId}]: gathering complete (sent ${trickleStats.sent} trickle candidate(s) + done marker)`);
        }
    });

    // M40-nat-impl-phase3 — non-trickle path helper. Returns a Promise
    // that resolves when `pc.iceGatheringState === "complete"`. Only
    // consumed by initiateOffer / handleOffer when trickling is
    // disabled; the SDP handed to the remote peer at that point
    // carries every gathered candidate in its `a=candidate` lines.
    function waitForGatheringComplete() {
        if (pc.iceGatheringState === 'complete') return Promise.resolve();
        return new Promise((resolve) => {
            const check = () => {
                if (pc.iceGatheringState === 'complete') {
                    pc.removeEventListener('icegatheringstatechange', check);
                    resolve();
                }
            };
            pc.addEventListener('icegatheringstatechange', check);
        });
    }

    // These handlers are registered PER PC — but the signalling
    // client's `on` is a single handler per type. So we return a
    // per-pair message handler and let the caller multiplex by
    // `msg.from` at the top level.
    // M40-nat-impl-phase4 — SDP munge helper called between
    // createOffer/createAnswer and setLocalDescription. Kept as a
    // one-liner delegator so:
    //   * both offer and answer paths compose cleanly with the shared
    //     `mungeSessionDescription` function (bytewise-identical
    //     treatment for either direction);
    //   * the M40-nat-impl-phase3 (ICE trickling) worktree can graft
    //     its own concerns into the same call site without a merge
    //     conflict — Phase 3 hooks around setLocal/setRemote and
    //     addIceCandidate; Phase 4 hooks between createOffer/Answer
    //     and setLocalDescription. Different windows on the same PC.
    function applySdpMunge(desc, kind) {
        return mungeSessionDescription(
            desc,
            { kind, disabled: SDP_EXTENSIONS_DISABLED },
            (msg) => log(`pc[${remotePeerId}]: ${msg}`),
        );
    }

    async function handleAnswer(sdp) {
        await pc.setRemoteDescription(sdp);
        log(`pc[${remotePeerId}]: setRemoteDescription (answer)`);
        // M41-nat-latency-instrument — remoteDescriptionSet stamp.
        // In the offerer's flow this fires after the answerer's
        // setLocalDescription round-trip lands, and is what enables
        // the buffer-and-flush guard to release any queued candidates.
        if (timings.remoteDescriptionSet === null) {
            timings.remoteDescriptionSet = performance.now();
        }
        remoteSet = true;
        // Flush any candidates buffered against the trickle race.
        if (pendingIce.length > 0) {
            log(`pc[${remotePeerId}]: flushing ${pendingIce.length} buffered candidate(s) after setRemoteDescription (answer)`);
        }
        for (const cand of pendingIce) await addRemoteIce(cand);
        pendingIce.length = 0;
    }
    async function handleOffer(sdp) {
        await pc.setRemoteDescription(sdp);
        log(`pc[${remotePeerId}]: setRemoteDescription (offer)`);
        // M41-nat-latency-instrument — remoteDescriptionSet stamp.
        // In the answerer's flow this fires immediately on offer
        // receipt (before the answerer even generates its own
        // localDescription).
        if (timings.remoteDescriptionSet === null) {
            timings.remoteDescriptionSet = performance.now();
        }
        remoteSet = true;
        // Flush any candidates buffered against the trickle race.
        if (pendingIce.length > 0) {
            log(`pc[${remotePeerId}]: flushing ${pendingIce.length} buffered candidate(s) after setRemoteDescription (offer)`);
        }
        for (const cand of pendingIce) await addRemoteIce(cand);
        pendingIce.length = 0;
        const rawAnswer = await pc.createAnswer();
        const answer = applySdpMunge(rawAnswer, 'answer');
        await pc.setLocalDescription(answer);
        // M41-nat-latency-instrument — setLocalDescription-triggered
        // fallback for gatherStart. The ICE agent begins gathering as
        // a side effect of setLocalDescription resolve; the first
        // `onicecandidate` fire will normally beat this stamp by a
        // microtask boundary, but capturing here too covers any
        // browser that reorders those events. `stampGatherStart` is
        // guarded to only take the first value it sees.
        stampGatherStart();
        // M40-nat-impl-phase3 — in trickle mode (default) send the
        // answer immediately; the answerer's own candidates ride out
        // as trickle frames as they're gathered. In non-trickle mode
        // block until gathering is complete so `pc.localDescription`
        // contains every candidate before we serialize it.
        if (ICE_TRICKLE_DISABLED) {
            log(`pc[${remotePeerId}]: setLocalDescription (answer) — waiting for gathering-complete (trickle disabled)`);
            await waitForGatheringComplete();
        } else {
            log(`pc[${remotePeerId}]: setLocalDescription (answer) — sending immediately (trickle enabled)`);
        }
        sig.send({ type: 'answer', to: remotePeerId, sdp: pc.localDescription });
    }
    // Legacy `ice` frame — retained for wire-compat with pre-M40
    // peers that haven't been rebuilt. Same buffer-and-flush guard
    // as the new `ice-candidate` handler, so mixed-generation meshes
    // still trickle correctly through the older frame type.
    async function handleIce(cand) {
        if (!remoteSet) {
            pendingIce.push(cand);
            trickleStats.recvBuffered++;
            return;
        }
        await addRemoteIce(cand);
    }
    // M40-nat-impl-phase3 — new frame type: per-candidate trickle
    // frame. Applies the same buffer-and-flush guard as the legacy
    // `ice` handler; the `candidate` payload matches
    // `RTCIceCandidateInit` (candidate / sdpMid / sdpMLineIndex /
    // usernameFragment) so `pc.addIceCandidate` accepts it verbatim.
    async function handleIceCandidate(cand) {
        trickleStats.recv++;
        if (!remoteSet) {
            pendingIce.push(cand);
            trickleStats.recvBuffered++;
            return;
        }
        await addRemoteIce(cand);
    }
    // M40-nat-impl-phase3 — end-of-candidates marker for the trickle
    // frame family. Diagnostic only: the RTCPeerConnection instance
    // does not need an explicit "add null candidate" call on the
    // receiver side — WebRTC's ICE agent already knows when its own
    // gathering completes, and remote-gathering-complete is inferred
    // from the peer's ICE trickle stream stopping. We log it purely so
    // operators can grep for the count of expected-end markers.
    async function handleIceCandidateDone() {
        trickleStats.recvDone++;
        log(`pc[${remotePeerId}]: remote gathering complete (received ${trickleStats.recv} trickle candidate(s) + done marker)`);
    }

    async function initiateOffer() {
        const rawOffer = await pc.createOffer();
        const offer = applySdpMunge(rawOffer, 'offer');
        await pc.setLocalDescription(offer);
        // M41-nat-latency-instrument — see the paired stamp in
        // handleOffer. Guarded to first-observation only, so the
        // usual onicecandidate-wins-the-race case leaves the stamp
        // untouched.
        stampGatherStart();
        // M40-nat-impl-phase3 — in trickle mode send the offer
        // immediately so the responder can begin its own gathering in
        // parallel. In non-trickle mode block until gathering
        // completes so the SDP embeds every candidate.
        if (ICE_TRICKLE_DISABLED) {
            log(`pc[${remotePeerId}]: setLocalDescription (offer) — waiting for gathering-complete (trickle disabled)`);
            await waitForGatheringComplete();
        } else {
            log(`pc[${remotePeerId}]: setLocalDescription (offer) — sending immediately (trickle enabled)`);
        }
        sig.send({ type: 'offer', to: remotePeerId, sdp: pc.localDescription });
    }

    async function open() {
        if (mode === 'offerer') await initiateOffer();
        const openedDc = await dcOpenP;
        registerPreconnected(pairToken, openedDc);
        log(`pair[${remotePeerId}]: registered token=${pairToken}`);
        return { pc, dc: openedDc, pairToken };
    }

    // M20 (item 10): graceful teardown. Called from the peer-left
    // handler after the signalling server broadcasts the leaver's
    // absence. Closes the DC first (best-effort — may already be
    // closed by the remote side) then the PC. Idempotent so callers
    // don't need to guard.
    function close() {
        try { if (dc && dc.readyState !== 'closed') dc.close(); } catch (_) {}
        try { if (pc && pc.connectionState !== 'closed') pc.close(); } catch (_) {}
    }

    return {
        open,
        close,
        handleAnswer,
        handleOffer,
        handleIce,
        // M40-nat-impl-phase3 — new trickle frame handlers +
        // observability counters. The old `handleIce` name is
        // preserved for the legacy `ice` frame (pre-M40 wire
        // compat); the new `ice-candidate` / `ice-candidate-done`
        // frame types route through the dedicated handlers below.
        handleIceCandidate,
        handleIceCandidateDone,
        trickleStats,
        // M41-nat-latency-instrument — per-pair wall-clock timing
        // capture, exposed on the pair handle so establishMesh can
        // print it at "pair[..]: open complete" time and threadthe
        // full object through to the /report payload. See the
        // top-of-function comment on `timings` for field semantics.
        timings,
        // M42-nat-live-browser — selected-candidate-pair classification
        // (redacted). Populated by captureIceStats() shortly after DC
        // open; may still be {captured:false} for a few ms after DC
        // open if the getStats() promise hasn't resolved. The
        // collectPairTimings assembly waits one microtask tick beyond
        // the mesh sample loop's completion so by the time the /report
        // POST fires this field is stable.
        iceStats,
        mode,
        pairToken,
        remoteId: remotePeerId,
        state,
    };
}

// ---------------------------------------------------------------------
// Top-level mesh orchestration. Returns a Map<peerId, pairToken>
// so the session config can enumerate every connect / listen endpoint.
//
// `chordSet` (M23-mesh Item B): when non-null, only peers in this Set
// participate in pair-creation on this browser. Both sides filter
// consistently because Chord's `bidirectional` output is symmetric
// (peer X's set contains Y iff peer Y's set contains X).
// ---------------------------------------------------------------------
async function establishMesh(sig, expectedPeers, chordSet = null) {
    const pairs = new Map(); // remotePeerId → pairHandle
    // M38-nat-impl-phase1 — cache of remote peers' STUN-discovered
    // reflexive addresses (populated from `peers-list.publicAddresses`
    // on join and from each `peer-joined.publicAddress` thereafter).
    // Used by the topology.mjs `describeIceCandidatePreference`
    // helper to pick whether the local peer should log a "prefer
    // public candidate" hint when the local host isn't in the same
    // LAN subnet. In Phase 1 this is diagnostic-only — WebRTC's
    // built-in ICE (RFC 5245 priority algorithm) still decides which
    // candidate pair actually wins. A future phase (see the M37
    // design doc §"Phase 3 ICE trickling") would use this map to
    // trickle a manual server-reflexive candidate.
    const remotePublicAddresses = new Map();
    // M20 (item 10): optional callback invoked from the peer-left
    // handler after the pair's PC/DC are closed and the pair is
    // removed from `pairs`. The mesh-demo's runMeshSession installs
    // this to tear down the pair's Zenoh session cleanly (drainers,
    // subscribers, session.close) — without it the sample loop
    // would keep polling a dead `sub` and spin forever.
    let onPeerLeftCb = null;

    // Multiplex signalling frames by `msg.from`.
    //
    // M40-nat-impl-phase3 — added `ice-candidate` + `ice-candidate-done`
    // dispatch entries alongside the legacy `ice` (which is now the
    // pre-M40 wire-compat fallback). The signalling server routes any
    // typed frame with a `to` field, so the new frame types reach the
    // right peer with no server-side dispatch change — only the
    // driver's per-type handler wiring needs to know about them.
    function dispatchByFrom(msg) {
        const from = msg.from;
        if (!from) { log(`sig: no 'from' on ${msg.type} — ignoring`); return; }
        const pair = pairs.get(from);
        if (!pair) { log(`sig: message from unknown peer ${from} type=${msg.type} — ignoring`); return; }
        if (msg.type === 'offer') pair.handleOffer(msg.sdp).catch((e) => log(`handleOffer err from ${from}: ${e.message}`));
        else if (msg.type === 'answer') pair.handleAnswer(msg.sdp).catch((e) => log(`handleAnswer err from ${from}: ${e.message}`));
        else if (msg.type === 'ice') pair.handleIce(msg.candidate).catch((e) => log(`handleIce err from ${from}: ${e.message}`));
        else if (msg.type === 'ice-candidate') pair.handleIceCandidate(msg.candidate).catch((e) => log(`handleIceCandidate err from ${from}: ${e.message}`));
        else if (msg.type === 'ice-candidate-done') pair.handleIceCandidateDone().catch((e) => log(`handleIceCandidateDone err from ${from}: ${e.message}`));
    }
    sig.on('offer', dispatchByFrom);
    sig.on('answer', dispatchByFrom);
    sig.on('ice', dispatchByFrom);
    sig.on('ice-candidate', dispatchByFrom);
    sig.on('ice-candidate-done', dispatchByFrom);

    // When a `peers-list` arrives, this browser is the joiner. It
    // becomes the OFFERER to every listed existing peer.
    const meshReadyP = new Promise((resolve, reject) => {
        const openedPairs = new Set();
        const targetPairs = expectedPeers; // N-1 pairs total

        function maybeResolve() {
            if (openedPairs.size >= targetPairs) resolve();
        }

        function addPair(remoteId, mode) {
            if (pairs.has(remoteId)) return;
            const pair = makePairConn(sig, remoteId, mode);
            pairs.set(remoteId, pair);
            log(`pair[${remoteId}]: created (mode=${mode})`);
            pair.open().then((handle) => {
                openedPairs.add(remoteId);
                // M40-nat-impl-phase3 — surface per-pair trickle
                // counts at open time. A well-formed trickle session
                // has sent > 0 (unless ICE_TRICKLE_DISABLED), sentDone
                // == 1, recv > 0, recvDone == 1. Buffered > 0 means
                // the race guard actually caught candidates arriving
                // before setRemoteDescription — good evidence the
                // flush path is exercised in the wild.
                const t = pair.trickleStats;
                log(`pair[${remoteId}]: open complete (${openedPairs.size}/${targetPairs}) trickle=${ICE_TRICKLE_DISABLED ? 'disabled' : 'enabled'} sent=${t.sent}+${t.sentDone}done recv=${t.recv}+${t.recvDone}done buffered=${t.recvBuffered}`);
                // M41-nat-latency-instrument — one-line summary of
                // the per-pair timing capture. Each `dX=Yms` is
                // rounded to the nearest ms (`toFixed(0)`) so the log
                // line stays compact; the raw `performance.now()`
                // values still ride in the /report payload for
                // downstream aggregation. `dGather` is the reference
                // origin (0ms); the rest are deltas from gatherStart.
                // `n/a` means the event never fired for this pair.
                const T = pair.timings;
                const fmt = (a, b) => (a === null || b === null) ? 'n/a' : `${(b - a).toFixed(0)}ms`;
                log(`pair[${remoteId}]: timings dGatherToFirstCand=${fmt(T.gatherStart, T.firstCandidateSent)} dGatherToRemoteDesc=${fmt(T.gatherStart, T.remoteDescriptionSet)} dGatherToPairEstablished=${fmt(T.gatherStart, T.firstCandidatePairEstablished)} dGatherToGatherComplete=${fmt(T.gatherStart, T.gatheringComplete)} dGatherToDcOpen=${fmt(T.gatherStart, T.dataChannelOpen)}`);
                maybeResolve();
            }).catch((e) => {
                log(`pair[${remoteId}]: open failed: ${e.message}`);
                reject(e);
            });
        }

        sig.on('peers-list', (msg) => {
            log(`sig: peers-list peers=[${(msg.peers || []).join(',')}]`);
            // M38-nat-impl-phase1 — record any advertised
            // publicAddresses for later reference. Absent entries
            // (undefined) and null entries are equivalent: the peer
            // did not advertise a reflexive address.
            if (msg.publicAddresses && typeof msg.publicAddresses === 'object') {
                let recorded = 0;
                for (const [id, addr] of Object.entries(msg.publicAddresses)) {
                    if (addr && addr.host && addr.port) {
                        remotePublicAddresses.set(id, addr);
                        recorded++;
                    }
                }
                if (recorded > 0) log(`m38: recorded ${recorded} advertised publicAddress entries from peers-list`);
            }
            for (const other of msg.peers || []) {
                // M23-mesh (Item B): skip peers not in my Chord
                // successor set. Both sides skip symmetrically, so
                // the OTHER peer's `peer-joined` handler also skips
                // this peer and never creates an answerer for us.
                if (chordSet && !chordSet.has(other)) {
                    log(`chord: skip offer to ${other} (not in successor set)`);
                    continue;
                }
                addPair(other, 'offerer');
            }
            // If the list is empty (we're the first peer), nothing to
            // do here; peer-joined handlers will fire as others join.
            maybeResolve();
        });
        sig.on('peer-joined', (msg) => {
            // M38-nat-impl-phase1 — remote peer's advertised
            // reflexive address rides along in the peer-joined
            // frame; record it so `topology.describeIceCandidate
            // Preference` can advise on cross-subnet reachability.
            if (msg.publicAddress && msg.publicAddress.host && msg.publicAddress.port) {
                remotePublicAddresses.set(msg.peer, msg.publicAddress);
                log(`sig: peer-joined peer=${msg.peer} public=${msg.publicAddress.host}:${msg.publicAddress.port}`);
            } else {
                log(`sig: peer-joined peer=${msg.peer}`);
            }
            if (chordSet && !chordSet.has(msg.peer)) {
                log(`chord: skip accept from ${msg.peer} (not in successor set)`);
                return;
            }
            addPair(msg.peer, 'answerer');
        });
        sig.on('peer-left', (msg) => {
            log(`sig: peer-left peer=${msg.peer}`);
            // M20 (item 10): graceful peer-left. The peer is GONE
            // (WS closed on the sig server), not merely disconnected —
            // so M8's reconnect logic wouldn't help. Instead, close
            // this side's PC + DC cleanly, evict the pair from `pairs`,
            // and fire the mesh-demo's `onPeerLeft` callback so the
            // caller (runMeshSession) can drain and close the pair's
            // Zenoh session. See the M20 landing doc §"Item 10 —
            // graceful peer-left" for the state-machine walkthrough.
            //
            // M22 fix (approach A — guard on pair setup state): the
            // original M20 handler tore down UNCONDITIONALLY. Under
            // startup ICE churn, a transient WS blip on the leaver's
            // signalling connection can trigger a spurious peer-left
            // broadcast from the sig server while the pair is still
            // in ICE OR mid-way through `session.open`. Tearing down
            // PC/DC at either point breaks the in-flight Init/Open
            // (the DC-close listener at hookDc only logs; it doesn't
            // reject dcOpenP; the wasm guest's read suspends via JSPI
            // and has no self-timeout), and the mesh-wide
            // Promise.all(openPairSession) never resolves for the
            // surviving peers. Guard on TWO flags:
            //   * `state.isOpen` — flips true when the DC opens
            //     (covers the ICE-churn window before session.open).
            //   * `state.sessionReady` — flips true when openPairSession
            //     resolves, i.e. when session.open + subscribe are done
            //     (covers the wasm Init/Open window that the M21-verify
            //     doc specifically identified: "some pairs stall after
            //     the session.open config: {…} line").
            // For pairs still initialising we drop the frame; the
            // per-pair PAIR_SESSION_OPEN_TIMEOUT_MS deadline in
            // openPairSession and the existing 30 s DC-open timeout
            // in makePairConn together unwind true departures cleanly.
            // See docs/milestone-22-webrtc-fix.md.
            const remoteId = msg.peer;
            const pair = pairs.get(remoteId);
            if (!pair) {
                log(`peer-left: no pair for ${remoteId} — nothing to do`);
                return;
            }
            if (!pair.state.isOpen) {
                log(`peer-left: pair[${remoteId}] not yet open (isOpen=false) — dropping spurious peer-left during ICE handshake`);
                return;
            }
            if (!pair.state.sessionReady) {
                log(`peer-left: pair[${remoteId}] DC open but session.open still in flight — dropping to avoid stalling Init/Open`);
                return;
            }
            pair.leftSignalled = true;
            try { pair.close(); } catch (e) { log(`peer-left: close warn for ${remoteId}: ${e.message}`); }
            pairs.delete(remoteId);
            // Fire the mesh-demo's callback (installed by
            // runMeshSession) so it can tear down the session-layer
            // resources bound to this pair.
            if (typeof onPeerLeftCb === 'function') {
                try { onPeerLeftCb(remoteId); }
                catch (e) { log(`peer-left: onPeerLeftCb err for ${remoteId}: ${e.message}`); }
            }
        });

        setTimeout(() => reject(new Error(`mesh setup timeout (${openedPairs.size}/${targetPairs} pairs)`)), MESH_SETUP_TIMEOUT_MS);
    });

    await meshReadyP;
    log(`mesh: all ${pairs.size} pair(s) open`);
    return {
        pairs,
        // M20 (item 10): callback setter for runMeshSession to install
        // its per-pair-session teardown routine.
        setOnPeerLeft(fn) { onPeerLeftCb = fn; },
        // M38-nat-impl-phase1 — publicAddresses map (peerId →
        // { host, port }) surfaces cross-NAT reachability info to
        // callers that want to log or reason about it. Empty when
        // every peer is same-LAN or when STUN was disabled.
        remotePublicAddresses,
    };
}

// ---------------------------------------------------------------------
// M16-b WasmMutex + pump loop (copied verbatim from M8 driver — same
// semantics, kept local so the M19 harness has no cross-crate JS
// import beyond the transpiled bundle and the host-impl).
// ---------------------------------------------------------------------
class WasmMutex {
    constructor() { this._tail = Promise.resolve(); this._locked = false; }
    async runExclusive(fn) {
        let release;
        const slot = new Promise((r) => { release = r; });
        const prev = this._tail;
        this._tail = slot;
        await prev;
        this._locked = true;
        try {
            return await fn();
        } finally {
            this._locked = false;
            release();
        }
    }
    async tryRun(fn) {
        if (this._locked) return undefined;
        return this.runExclusive(fn);
    }
}

function startPumpLoop(sess, mutex) {
    if (typeof sess.pump !== 'function') {
        log('pump: sess.pump not exported — skipping');
        return () => {};
    }
    const PARK_MS = 1;
    const INTERVAL_MS = 500;
    let stopped = false;
    const timer = setInterval(() => {
        if (stopped) return;
        void mutex.tryRun(async () => {
            try { await sess.pump(PARK_MS); } catch (_e) {}
        });
    }, INTERVAL_MS);
    log(`pump: started (park=${PARK_MS}ms, interval=${INTERVAL_MS}ms)`);
    return () => {
        stopped = true;
        clearInterval(timer);
        log('pump: stopped');
    };
}

async function loadSessionModule() {
    const mod = await import('../js-out/session-webrtc.js');
    return mod.session;
}

// M19: fresh wasm-instance loader — same module bytes, but a
// per-instance ES-module URL so the browser instantiates a NEW wasm
// instance with its own tokio runtime + guest state. Necessary
// because concurrent `session.open` calls into a shared wasm instance
// fail with an opaque error (the wasm runtime setup isn't
// reentrant), and even sequential opens hang after the first one
// (persistent scheduler state from session 1 blocks session 2's
// Init/Open FSM). Cache-busted dynamic import gives each pair its
// own island. See the M19 landing doc retro §"multi-session
// isolation" for why this is the pragmatic fit within the M19
// constraints.
async function loadFreshSessionModule(nonce) {
    const mod = await import(`../js-out/session-webrtc.js?nonce=${encodeURIComponent(nonce)}`);
    return mod.session;
}

// ---------------------------------------------------------------------
// Per-pair Zenoh session — one two-peer session per RTCDataChannel,
// byte-identical to the M16-b shape.
//
// # Why one-session-per-pair rather than one-session-for-the-whole-mesh
//
// Patch 0021's `accept_external_endpoints` is sequential (see
// `docs/milestone-9-patch-0021-peer-mode-wasm.md` §"Accept path");
// each listen endpoint blocks the accept future until its Init/Open
// FSM completes, and if multiple pairs' InitSyn are interleaved the
// wasm's start_peer deadlocks. Upstream 1.9.0's
// `connect_peers_single_link` additionally returns early on the FIRST
// successful peer_connector (line ~624 in orchestrator.rs), so a
// multi-connect hub side also fails to establish subsequent links.
//
// The cleanest fit within the M19 constraints (no upstream / session
// component / WIT / wrapper changes) is: every pair runs its own
// two-peer session, exactly like M16-b — the proven-working shape.
// The mesh at the browser layer is real (N-1 direct RTCDataChannels
// per peer, N-1 wasm sessions, N-1 pumps), and cross-peer routing
// happens in JS via fan-out publish + merge subscribe.
//
// This trades "one Zenoh peer-routed session across the whole mesh"
// (attractive but blocked by upstream) for "N-1 pairwise Zenoh
// sessions with JS-level fan-out" (works today, needs no upstream
// changes). Future work: partial patch to
// `connect_peers_single_link` + `accept_external_endpoints` to make
// them scale to N-links-per-session — deferred to M20-webrtc-scale.
// ---------------------------------------------------------------------
function buildPairSessionConfig(pair) {
    // Per-pair token identifies THIS end of the DC. The remote peer
    // registers under the same token (see makePairConn — both sides
    // resolve to the same `pairToken` string). For patch 0021's
    // asymmetric role config: initiator = connect only, responder =
    // connect + listen. `pair.mode` is `'offerer' | 'answerer'`;
    // answerer takes the responder role.
    //
    // M26 — router mode uses the same accept/connect asymmetry. Patch
    // 0038's wasm `start_router` mirrors patch 0021's peer-mode
    // interleave (both call `TransportManager::accept_external_
    // endpoints` on the listen side and `connect_peers_single_link`
    // on the connect side), and the Init/Open FSM deadlock the
    // asymmetry defends against (both sides calling `open_link`
    // against opposite ends of a duplex DC) is orthogonal to which
    // HAT is chosen — it lives one layer below in the transport
    // establishment path. So `mode: "router"` needs the same
    // `listen` slot on the answerer as `mode: "peer"` does.
    const endpoint = `ext/${pair.pairToken}`;
    const listenPart = ((zenohMode === 'peer' || zenohMode === 'router') && pair.mode === 'answerer')
        ? `, listen: { endpoints: ["${endpoint}"] }`
        : '';
    return `{ mode: "${zenohMode}", connect: { timeout_ms: 0, endpoints: ["${endpoint}"] }${listenPart}, scouting: { multicast: { enabled: false } } }`;
}

// One session-open + one pump per pair, running against a FRESH
// wasm instance loaded per-pair via cache-busted dynamic import.
// Each pair gets its own WasmMutex because it's talking to its own
// wasm instance (no cross-pair collisions).
//
// Isolation rationale: sharing one wasm instance across pairs hits
// two upstream constraints — (a) concurrent session.opens into the
// same wasm confuse the jco-transpiled setup and fail with an opaque
// error, and (b) even sequential opens leave persistent scheduler
// state that prevents subsequent pair sessions from completing
// Init/Open. Fresh instances trade RAM (~2.5 MB per pair) for
// isolation. See M19 landing doc retro §"multi-session isolation".
//
// M22: bounded session.open timeout. If the wasm Init/Open FSM stalls
// (e.g. because the DC is closed under it by a mistimed peer-left
// teardown, or because a preexisting concurrent-open race between
// parallel pair sessions produces a symmetric wait), the guest task
// has no self-timeout — it will suspend on JSPI forever. Without a
// wrapping deadline the whole mesh Promise.all in runMeshSession
// hangs and the orchestrator only escapes via its 180 s overall
// timer. A per-pair deadline surfaces the failure as a clean reject
// so the test terminates deterministically. Kept generous (60 s)
// to leave plenty of headroom above the DC-open timeout (30 s) plus
// the expected steady-state Init/Open budget (< 500 ms observed on
// this test hardware).
const PAIR_SESSION_OPEN_TIMEOUT_MS = Math.max(
    5000,
    parseInt(params.get('pairOpenTimeoutMs') || '60000', 10),
);
async function openPairSession(pair) {
    const wasmMutex = new WasmMutex();
    const session = await loadFreshSessionModule(pair.pairToken);
    log(`pair[${pair.remoteId}]: fresh session module loaded (token=${pair.pairToken})`);
    const configJson5 = buildPairSessionConfig(pair);
    log(`pair[${pair.remoteId}]: session.open config: ${configJson5}`);
    let openTimer;
    const openDeadlineP = new Promise((_, reject) => {
        openTimer = setTimeout(
            () => reject(new Error(`pair[${pair.remoteId}]: session.open timed out after ${PAIR_SESSION_OPEN_TIMEOUT_MS} ms`)),
            PAIR_SESSION_OPEN_TIMEOUT_MS,
        );
    });
    let sess;
    try {
        sess = await Promise.race([
            wasmMutex.runExclusive(() => session.open(configJson5)),
            openDeadlineP,
        ]);
    } catch (e) {
        if (e && e.message && e.message.includes('timed out')) throw e;
        const tag = e && e.payload && e.payload.tag;
        const val = e && e.payload && e.payload.val;
        throw new Error(`pair[${pair.remoteId}]: session.open err: tag=${tag} val=${val} raw=${JSON.stringify(e)}`);
    } finally {
        clearTimeout(openTimer);
    }
    log(`pair[${pair.remoteId}]: session opened`);
    const stopPump = startPumpLoop(sess, wasmMutex);
    const sub = await wasmMutex.runExclusive(() => sess.subscribe(KEY_SEL));
    log(`pair[${pair.remoteId}]: subscribed ${KEY_SEL}`);
    // M22: mark this pair as fully ready for teardown. The peer-left
    // handler in establishMesh uses this in tandem with pair.state.isOpen
    // to distinguish "safe to close" from "still initialising"; see the
    // handler docstring for the rationale.
    pair.state.sessionReady = true;
    return { sess, sub, mutex: wasmMutex, stopPump, pair };
}

// ---------------------------------------------------------------------
// M23-mesh (Item A) — single-session multi-link mesh session. Patch
// 0028 removes the two upstream constraints that previously required
// the per-pair-session shape (see M19 landing doc §"one-session-per-
// pair"):
//   * `Runtime::connect_peers_single_link` used to early-return after
//     the first ext/ endpoint connected; 0028 wasm-cfg-gates the
//     early return so every ext/ endpoint gets its own link.
//   * `TransportManager::accept_external_endpoints` used to run its
//     inner loop sequentially, deadlocking at N ≥ 3 mesh; 0028 wraps
//     each endpoint's accept future in `join_all` so they progress
//     cooperatively.
//
// With 0028 in place, each browser can open ONE session whose config
// enumerates all N-1 ext/ endpoints in `connect.endpoints` (both
// initiator and responder side per patch 0021 semantics) and the
// answerer-side endpoints in `listen.endpoints`. All N-1 DCs are
// registered under the same shared `preconnected` map BEFORE
// session.open, so the wasm session's per-endpoint
// `link-network::connect(token)` finds each DC directly. The
// resulting Session object holds N-1 links; Zenoh peer routing
// takes care of both direct delivery (to peers on the other end of
// each link) and multi-hop forwarding (to peers reachable only via
// another link — required for the partial-mesh Chord case in Item B).
//
// Compared to the per-pair-session shape:
//   * Memory: ONE wasm instance per browser (~2.5 MB) instead of
//     N-1 (was 5 MB at N=3, 10 MB at N=5).
//   * Setup: ONE session.open (with N-1 endpoints processed by patch
//     0028's parallel accept) vs N-1 concurrent session.opens.
//   * Publish: ONE put per iteration; Zenoh's routing table fans out
//     across links vs the driver's per-pair-session fan-out.
//   * Peer-left: close the specific pair's DC/PC only; the session
//     keeps its remaining links alive. The upstream transport-close
//     path (patch 0020) drives per-link teardown without dropping
//     the whole session.
//
// See docs/milestone-23-mesh.md §"Item A" for the migration walkthrough.
async function runMeshSessionSingleLink(mesh) {
    const { pairs, setOnPeerLeft } = mesh;
    log(`single-link: opening ONE session across ${pairs.size} links (patch 0028)`);

    // Build ONE config that enumerates every pair's ext/ endpoint.
    // Initiator (offerer) side: connect only. Responder (answerer)
    // side: connect + listen — same asymmetry patch 0021 encodes for
    // the per-pair case, just aggregated into one config.
    const connectEndpoints = [];
    const listenEndpoints = [];
    for (const pair of pairs.values()) {
        connectEndpoints.push(`ext/${pair.pairToken}`);
        if (pair.mode === 'answerer') {
            listenEndpoints.push(`ext/${pair.pairToken}`);
        }
    }
    const connectPart = connectEndpoints.map((e) => `"${e}"`).join(',');
    // M26 — same asymmetry treatment for router mode as for peer.
    // See `buildPairSessionConfig` above for the rationale (the
    // Init/Open FSM deadlock defence is HAT-agnostic; both peer HAT
    // and router HAT need the answerer-side listen entry when the
    // DC is a duplex ext/ locator).
    const listenPart = ((zenohMode === 'peer' || zenohMode === 'router') && listenEndpoints.length > 0)
        ? `, listen: { endpoints: [${listenEndpoints.map((e) => `"${e}"`).join(',')}] }`
        : '';
    // NOTE: `routing.peer.mode` / `routing.peer.linkstate` are marked
    // deprecated in upstream 1.9.0 (see zenoh-config/src/lib.rs
    // DeprecatedRoutingPeer) — peer routing selection is fixed on the
    // linkstate protocol path already. No config knob to set here.
    const configJson5 = `{ mode: "${zenohMode}", connect: { timeout_ms: 0, endpoints: [${connectPart}] }${listenPart}, scouting: { multicast: { enabled: false } } }`;
    log(`single-link: session.open config: ${configJson5}`);

    const wasmMutex = new WasmMutex();
    // Nonce ties to this peer (not per-pair) — one wasm instance per
    // browser. Same cache-bust mechanism M19 used for per-pair
    // isolation is reused for per-browser isolation.
    const session = await loadFreshSessionModule(`${peerId}-multilink-${Date.now()}`);
    log(`single-link: fresh session module loaded (peerId=${peerId})`);

    let openTimer;
    const openDeadlineP = new Promise((_, reject) => {
        openTimer = setTimeout(
            () => reject(new Error(`single-link: session.open timed out after ${PAIR_SESSION_OPEN_TIMEOUT_MS} ms`)),
            PAIR_SESSION_OPEN_TIMEOUT_MS,
        );
    });
    let sess;
    try {
        sess = await Promise.race([
            wasmMutex.runExclusive(() => session.open(configJson5)),
            openDeadlineP,
        ]);
    } catch (e) {
        if (e && e.message && e.message.includes('timed out')) throw e;
        const tag = e && e.payload && e.payload.tag;
        const val = e && e.payload && e.payload.val;
        throw new Error(`single-link: session.open err: tag=${tag} val=${val} raw=${JSON.stringify(e)}`);
    } finally {
        clearTimeout(openTimer);
    }
    log(`single-link: session opened with ${connectEndpoints.length} link(s)`);
    // Flip sessionReady on ALL pairs so the M22 peer-left guard
    // recognises them as safe to tear down individually.
    for (const pair of pairs.values()) pair.state.sessionReady = true;

    const stopPump = startPumpLoop(sess, wasmMutex);
    const sub = await wasmMutex.runExclusive(() => sess.subscribe(KEY_SEL));
    log(`single-link: subscribed ${KEY_SEL}`);

    // M23-mesh (Item A probe): the WIT surface doesn't expose a
    // link-count getter (see `wit/session.wit` — session resource has
    // put/subscribe/close/pump but no `link-count()`), so we assert
    // multi-link by (a) counting successful DC opens in the mesh
    // establishment above and (b) observing at least one sample from
    // every OTHER peer. If any pair's DC failed to open OR the
    // session's routing did not deliver from all peers, the
    // distinctSources check in the drainer below will catch it.
    log(`single-link: probe — ${pairs.size} pair(s) registered; distinct-source count is the true multi-link witness`);

    // Peer-left teardown: with a single session we only close the
    // pair's PC/DC — the session stays alive with N-2 links. The
    // upstream transport layer (patch 0020) drives per-link
    // fire-and-signal close when the DC's underlying transport
    // terminates, so no explicit session-side teardown is needed.
    if (typeof setOnPeerLeft === 'function') {
        setOnPeerLeft((remoteId) => {
            log(`peer-left: pair[${remoteId}] link torn down (session survives with remaining links)`);
        });
    }

    // Give peer-mode declarations a moment to propagate across the
    // fresh peer routing table (subscriber declarations must reach
    // all N-1 remote peers before we start publishing).
    // M28: SETTLE_MS overrides the default 2000ms; router HAT's tree
    // computation runs on a 100ms delay + one-tick queue and needs
    // more convergence time under Chord's sparse graph than peer HAT's
    // single-hop declaration propagation.
    const SETTLE_MS = Math.max(500, parseInt(params.get('settlems') || '2000', 10));
    log(`m19: settle before publish for ${SETTLE_MS}ms`);
    await new Promise((r) => setTimeout(r, SETTLE_MS));

    const observed = [];
    const distinctSources = new Set();
    let ownSamples = 0;
    const start = Date.now();
    let lastSampleAt = start;
    let drainStopped = false;

    // ONE drainer — the single session's subscriber sees samples from
    // ALL other peers (direct link OR forwarded via peer-mode routing).
    //
    // M33: drainer no longer returns early on distinctSources.size ==
    // EXPECTED_PEERS. Keeping the sub receive loop active during the
    // HOLD_AFTER_DONE_MS grace ensures we don't stall the receive path
    // against the underlying transport (Zenoh's subscriber queue is
    // bounded; leaving it unread while a fast peer holds keeps back-
    // pressure off the RX path). The outer control (drainStopped in
    // the `finally` block) is authoritative for when the drainer exits.
    async function drain() {
        while (!drainStopped) {
            try {
                const sample = await wasmMutex.runExclusive(() => sub.nextSample());
                if (sample) {
                    lastSampleAt = Date.now();
                    const src = sample.keyExpr.split('/').pop() || '?';
                    if (src === peerId) ownSamples++;
                    else distinctSources.add(src);
                    observed.push({ src, key: sample.keyExpr, len: sample.payload.length });
                    if (observed.length <= 5 || observed.length % 5 === 0) {
                        log(`m19: got #${observed.length} src=${src} key=${sample.keyExpr}`);
                    }
                } else {
                    await new Promise((r) => setTimeout(r, 25));
                }
            } catch (e) {
                log(`drain err: ${e.message}`);
                return;
            }
        }
    }
    const drainer = drain();

    try {
        log(`m19: publishing ${SAMPLE_COUNT} samples on ${KEY_EXPR} (single-session multi-link)`);
        const putStart = Date.now();
        for (let i = 0; i < SAMPLE_COUNT; i++) {
            const payload = enc.encode(`hello-m19-${peerId}#${i}`);
            // ONE put — Zenoh routes across every link in this session.
            await wasmMutex.runExclusive(() => sess.put(KEY_EXPR, payload));
            await new Promise((r) => setTimeout(r, 50));
        }
        log(`m19: publish loop done in ${Date.now() - putStart}ms`);

        while (distinctSources.size < EXPECTED_PEERS) {
            if (Date.now() - lastSampleAt > SAMPLE_IDLE_TIMEOUT_MS) {
                log(`m19: idle timeout after ${observed.length} samples; distinctSources=${distinctSources.size}/${EXPECTED_PEERS}`);
                break;
            }
            await new Promise((r) => setTimeout(r, 100));
        }

        const dt = Date.now() - start;
        log(`m19: distinct=${distinctSources.size}/${EXPECTED_PEERS} total=${observed.length} own=${ownSamples} dt=${dt}ms`);
        const distinctCsv = [...distinctSources].join(',');
        const resultLine = `M19_RESULT peer=${peerId} observed_peers=${distinctSources.size} expected_peers=${EXPECTED_PEERS} total=${observed.length} distinct=[${distinctCsv}] dt=${dt}ms mode=single-link links=${pairs.size}`;
        console.log(resultLine);
        log(resultLine);

        // M33-mesh-scale — HOLD_AFTER_DONE_MS grace. If we hit
        // distinct=EXPECTED, keep the session (pump + drainer +
        // publisher) alive so we continue forwarding Chord-successor
        // traffic to peers whose own subscribes are still catching up
        // via multi-hop. Publish a lightweight keep-alive on our own
        // key every HOLD_KEEPALIVE_INTERVAL_MS so late-subscribing
        // observers still see fresh samples from us; the drainer stays
        // active to absorb any late arrivals from other peers.
        //
        // If we DIDN'T hit distinct=EXPECTED, skip the hold — nothing
        // to hold for. We fall through to teardown and the caller's
        // reportResult('fail') path.
        if (distinctSources.size >= EXPECTED_PEERS && HOLD_AFTER_DONE_MS > 0) {
            log(`m19: HOLD_AFTER_DONE_MS grace ${HOLD_AFTER_DONE_MS}ms (keep-alive interval ${HOLD_KEEPALIVE_INTERVAL_MS}ms) — keeping session open for slow observers`);
            const holdStart = Date.now();
            let keepAliveI = 0;
            while (Date.now() - holdStart < HOLD_AFTER_DONE_MS) {
                try {
                    const kaPayload = enc.encode(`hold-m19-${peerId}#${keepAliveI++}`);
                    await wasmMutex.runExclusive(() => sess.put(KEY_EXPR, kaPayload));
                } catch (e) {
                    log(`m19: hold keep-alive err: ${e.message} — stopping hold early`);
                    break;
                }
                await new Promise((r) => setTimeout(r, HOLD_KEEPALIVE_INTERVAL_MS));
            }
            log(`m19: hold complete (${keepAliveI} keep-alives sent over ${Date.now() - holdStart}ms)`);
        } else {
            // Preserve pre-M33 3s post-completion grace so remote peers
            // observe our final SAMPLE_COUNT samples before we vanish.
            await new Promise((r) => setTimeout(r, 3000));
        }

        if (distinctSources.size < EXPECTED_PEERS) {
            throw new Error(`m19: only observed ${distinctSources.size}/${EXPECTED_PEERS} peer sources`);
        }
    } finally {
        drainStopped = true;
        stopPump();
        try { await wasmMutex.runExclusive(() => sub.close()); }
        catch (e) { log(`sub close warn: ${e}`); }
        try { await wasmMutex.runExclusive(() => sess.close()); }
        catch (e) { log(`sess close warn: ${e}`); }
        await drainer.catch(() => {});
    }
}

async function runMeshSession(mesh) {
    // M23-mesh (Item A dispatch): pick the session-shape based on
    // ?multiLink=. DEFAULT IS SINGLE-LINK now that patch 0028's
    // consumer landed and both N=3 and N=5 pass 5/5 in the M23
    // verification runs (see docs/milestone-23-mesh.md §"Item A").
    // The pre-M23 per-pair-session path (`?multiLink=0`) is
    // preserved for regression comparisons — it stayed at ~4/5 in
    // the same run set and the M22-webrtc-fix doc's ~5/6 baseline
    // came from BEFORE the sig-server debounce (Item D) landed,
    // which subsumes some of the same failure modes.
    const explicit = params.get('multiLink');
    const useMultiLink = explicit === null ? true : explicit !== '0';
    if (useMultiLink) return runMeshSessionSingleLink(mesh);
    return runMeshSessionPerPair(mesh);
}

async function runMeshSessionPerPair(mesh) {
    const { pairs, setOnPeerLeft } = mesh;
    // Optional M23-mesh (Item C) grace delay before session.open in
    // the per-pair path. Empirically this delay had a small negative
    // effect on the per-pair path's baseline (M22 5/6 → ~3/5 with
    // 750 ms grace), so the default is 0. The M23 primary fix for
    // the residual per-pair race is `?multiLink=1` (Item A path,
    // 5/5 in verification). Kept as a URL knob for future
    // per-pair experiments.
    const SESSION_OPEN_GRACE_MS = Math.max(
        0,
        parseInt(params.get('sessionOpenGraceMs') || '0', 10),
    );
    if (SESSION_OPEN_GRACE_MS > 0) {
        log(`mesh: grace ${SESSION_OPEN_GRACE_MS}ms before session.open`);
        await new Promise((r) => setTimeout(r, SESSION_OPEN_GRACE_MS));
    }
    // Open ALL pair-sessions in PARALLEL — each with its own fresh
    // wasm instance so there's no cross-pair contention. Both sides
    // of every pair fire session.open concurrently, so their
    // DataChannel wrappers (and message listeners) attach within
    // the same tick and no InitSyn/InitAck frames are lost.
    log(`mesh: opening ${pairs.size} pair session(s) in parallel (fresh wasm per pair)`);
    const pairSessions = await Promise.all(
        [...pairs.values()].map((pair) => openPairSession(pair))
    );
    log(`mesh: all ${pairSessions.length} session(s) opened`);

    // M20 (item 10): index pair-sessions by remoteId for peer-left
    // callback lookup, and install the teardown routine. Peer-left
    // arrives as a signalling event; the callback closes the pair's
    // sub + sess + pump so the sample loop's drainer for that pair
    // exits cleanly (rather than spinning on a dead sub).
    const pairSessionByRemoteId = new Map(
        pairSessions.map((ps) => [ps.pair.remoteId, ps]),
    );
    const leftRemoteIds = new Set();
    if (typeof setOnPeerLeft === 'function') {
        setOnPeerLeft(async (remoteId) => {
            log(`peer-left: tearing down pair session for ${remoteId}`);
            const ps = pairSessionByRemoteId.get(remoteId);
            if (!ps) {
                log(`peer-left: no pair session for ${remoteId}`);
                return;
            }
            leftRemoteIds.add(remoteId);
            pairSessionByRemoteId.delete(remoteId);
            try { ps.stopPump(); } catch (_) {}
            try { await ps.mutex.runExclusive(() => ps.sub.close()); }
            catch (e) { log(`peer-left: sub close warn ${remoteId}: ${e}`); }
            try { await ps.mutex.runExclusive(() => ps.sess.close()); }
            catch (e) { log(`peer-left: sess close warn ${remoteId}: ${e}`); }
            log(`peer-left: tore down pair session for ${remoteId}`);
        });
    }

    // Give both sides of every pair a moment to propagate subscription
    // declarations across the pair-session's TX/RX loops.
    await new Promise((r) => setTimeout(r, 2000));

    // Merge subscriber: drain samples from every pair's `sub` into a
    // single shared buffer. Zenoh's per-subscription queue lives inside
    // each session; we round-robin poll across sessions. Deduplication
    // by (key, payload) across sessions is not needed because each
    // publisher sends on its OWN key expression and each subscriber
    // observes one instance per unique source, per session — the
    // JS-layer merge is a simple set-add on distinct sources.
    const observed = [];
    const distinctSources = new Set();
    let ownSamples = 0;
    const start = Date.now();
    let lastSampleAt = start;
    let drainStopped = false;

    // M33: pollOne no longer returns early on distinctSources full —
    // outer `drainStopped` is authoritative so the RX loop stays live
    // through the HOLD_AFTER_DONE_MS grace. See runMeshSessionSingleLink
    // for the full rationale.
    async function pollOne(ps) {
        while (!drainStopped) {
            try {
                const sample = await ps.mutex.runExclusive(() => ps.sub.nextSample());
                if (sample) {
                    lastSampleAt = Date.now();
                    const src = sample.keyExpr.split('/').pop() || '?';
                    if (src === peerId) {
                        ownSamples++;
                    } else {
                        distinctSources.add(src);
                    }
                    observed.push({ src, key: sample.keyExpr, len: sample.payload.length });
                    if (observed.length <= 5 || observed.length % 5 === 0) {
                        log(`m19: got #${observed.length} src=${src} via pair[${ps.pair.remoteId}] key=${sample.keyExpr}`);
                    }
                } else {
                    await new Promise((r) => setTimeout(r, 25));
                }
            } catch (e) {
                log(`pollOne pair[${ps.pair.remoteId}] err: ${e.message}`);
                return;
            }
        }
    }

    // Start drainers for every pair; each drainer runs to completion
    // when distinctSources reaches EXPECTED_PEERS or drainStopped is
    // set below.
    const drainers = pairSessions.map((ps) => pollOne(ps));

    try {
        // Publisher: fan out each `put` across all pair sessions. In
        // full-mesh this reaches every peer directly; in the star or
        // partial-mesh future work, Zenoh's declaration propagation
        // would carry the sample to non-adjacent peers.
        log(`m19: publishing ${SAMPLE_COUNT} samples on ${KEY_EXPR} across ${pairSessions.length} session(s)`);
        const putStart = Date.now();
        for (let i = 0; i < SAMPLE_COUNT; i++) {
            const payload = enc.encode(`hello-m19-${peerId}#${i}`);
            // Publish on every pair's session concurrently. Each pair's
            // mutex serialises WIT calls within that session; across
            // sessions the puts can go in parallel.
            await Promise.all(
                pairSessions.map((ps) => ps.mutex.runExclusive(() => ps.sess.put(KEY_EXPR, payload)))
            );
            await new Promise((r) => setTimeout(r, 50));
        }
        log(`m19: publish loop done in ${Date.now() - putStart}ms`);

        // Wait for distinctSources to reach EXPECTED_PEERS OR idle
        // timeout. Because drainers may still be in-flight when this
        // condition is met, poll here and then explicitly stop drainers.
        while (distinctSources.size < EXPECTED_PEERS) {
            if (Date.now() - lastSampleAt > SAMPLE_IDLE_TIMEOUT_MS) {
                log(`m19: idle timeout after ${observed.length} samples; distinctSources=${distinctSources.size}/${EXPECTED_PEERS}`);
                break;
            }
            await new Promise((r) => setTimeout(r, 100));
        }

        const dt = Date.now() - start;
        log(`m19: distinct=${distinctSources.size}/${EXPECTED_PEERS} total=${observed.length} own=${ownSamples} dt=${dt}ms`);
        const distinctCsv = [...distinctSources].join(',');
        const resultLine = `M19_RESULT peer=${peerId} observed_peers=${distinctSources.size} expected_peers=${EXPECTED_PEERS} total=${observed.length} distinct=[${distinctCsv}] dt=${dt}ms`;
        console.log(resultLine);
        log(resultLine);

        // M33-mesh-scale — HOLD_AFTER_DONE_MS grace also in the
        // per-pair path (legacy `?multiLink=0`). See the single-link
        // path above for the full rationale. Fan out each keep-alive
        // across every still-live pair session, exactly as the main
        // publish loop does.
        if (distinctSources.size >= EXPECTED_PEERS && HOLD_AFTER_DONE_MS > 0) {
            log(`m19: HOLD_AFTER_DONE_MS grace ${HOLD_AFTER_DONE_MS}ms (keep-alive interval ${HOLD_KEEPALIVE_INTERVAL_MS}ms, per-pair) — keeping sessions open for slow observers`);
            const holdStart = Date.now();
            let keepAliveI = 0;
            while (Date.now() - holdStart < HOLD_AFTER_DONE_MS) {
                try {
                    const kaPayload = enc.encode(`hold-m19-${peerId}#${keepAliveI++}`);
                    await Promise.all(
                        pairSessions.map((ps) => {
                            if (leftRemoteIds.has(ps.pair.remoteId)) return Promise.resolve();
                            return ps.mutex.runExclusive(() => ps.sess.put(KEY_EXPR, kaPayload))
                                .catch((e) => log(`m19: hold keep-alive pair[${ps.pair.remoteId}] err: ${e.message}`));
                        }),
                    );
                } catch (e) {
                    log(`m19: hold keep-alive err: ${e.message} — stopping hold early`);
                    break;
                }
                await new Promise((r) => setTimeout(r, HOLD_KEEPALIVE_INTERVAL_MS));
            }
            log(`m19: hold complete (${keepAliveI} keep-alives sent over ${Date.now() - holdStart}ms)`);
        } else {
            // Give other peers a moment to observe our final samples
            // before we tear down our sessions (pre-M33 behaviour).
            await new Promise((r) => setTimeout(r, 3000));
        }

        if (distinctSources.size < EXPECTED_PEERS) {
            throw new Error(`m19: only observed ${distinctSources.size}/${EXPECTED_PEERS} peer sources`);
        }
    } finally {
        drainStopped = true;
        // Stop pumps + close subs + close sessions for every pair
        // still present. Pairs already torn down by the peer-left
        // handler (M20 item 10) are skipped via the leftRemoteIds
        // set — attempting to close them again would race the async
        // teardown already in flight.
        for (const ps of pairSessions) {
            if (leftRemoteIds.has(ps.pair.remoteId)) {
                log(`pair[${ps.pair.remoteId}]: skip close (already torn down via peer-left)`);
                continue;
            }
            ps.stopPump();
            try { await ps.mutex.runExclusive(() => ps.sub.close()); }
            catch (e) { log(`pair[${ps.pair.remoteId}]: sub close warn: ${e}`); }
            try { await ps.mutex.runExclusive(() => ps.sess.close()); }
            catch (e) { log(`pair[${ps.pair.remoteId}]: sess close warn: ${e}`); }
        }
    }
}

// ---------------------------------------------------------------------
// Main
// ---------------------------------------------------------------------
(async () => {
    // M41-nat-latency-instrument — mesh is declared outside the
    // try/catch so the /report POST in either success OR failure can
    // surface whatever per-pair timings were captured before the
    // failure (or all of them on success). A partial mesh (e.g. an
    // ICE failure on pair 2 of 3) still surfaces the timings for the
    // pair(s) that did open, which is exactly what an operator wants
    // when diagnosing intermittent trickle-latency issues.
    let mesh = null;
    try {
        log(`start: peerId=${peerId} token=${token} mode=${zenohMode} expected=${EXPECTED_PEERS} sig=${sigHost}`);
        if (typeof WebAssembly.Suspending !== 'function') {
            log('WARN: WebAssembly.Suspending not present — JSPI likely disabled');
        }
        if (ICE_SERVERS.length > 0) {
            // M39-nat-impl-phase2 — never log raw TURN credentials.
            // ICE_SERVERS is passed intact to RTCPeerConnection; only
            // the log-line surface is redacted.
            log(`iceServers=${JSON.stringify(redactIceServersForLog(ICE_SERVERS))}`);
        } else {
            log('iceServers=[] (loopback host candidates only)');
        }
        // M41-nat-turn-live — echo the resolved iceTransportPolicy so
        // operators eyeball the relay-only opt-in in the same log
        // stream as iceServers.
        if (ICE_TRANSPORT_POLICY) {
            log(`m41: iceTransportPolicy=${ICE_TRANSPORT_POLICY}`);
        }
        // M38-nat-impl-phase1 — log the local peer's STUN-discovered
        // reflexive address (or "none" when the orchestrator did not
        // supply one). This is the ground-truth line an operator or
        // an assertion script greps for to confirm STUN discovery
        // ran end-to-end.
        if (PUBLIC_ADDRESS) {
            log(`m38: publicAddress=${PUBLIC_ADDRESS.host}:${PUBLIC_ADDRESS.port} (STUN discovery)`);
        } else {
            log('m38: publicAddress=none (STUN disabled/unreachable, LAN-only mode)');
        }
        // M40-nat-impl-phase3 — log the trickle-mode toggle. Ground
        // truth for assertion scripts + operators eyeballing whether
        // the run under investigation is trickled or the non-trickle
        // A/B baseline.
        log(`m40: ice-trickle=${ICE_TRICKLE_DISABLED ? 'disabled (wait for gathering-complete before sending SDP)' : 'enabled (send SDP immediately + trickle candidates)'}`);
        // M40-nat-impl-phase4 — log the SDP munging state. When
        // disabled, every createOffer/createAnswer flows through to
        // setLocalDescription verbatim (browser-native SDP). When
        // enabled (default), the sdp-munge module injects the
        // session-level trickle-ICE hint and the m=application max-
        // message-size / bandwidth attributes documented in
        // docs/milestone-40-nat-impl-phase4.md.
        if (SDP_EXTENSIONS_DISABLED) {
            log('m40: sdp-extensions=disabled (browser-native SDP, no munging)');
        } else {
            log('m40: sdp-extensions=enabled (session +trickle,extmap-allow-mixed; m=application +max-message-size,b=AS)');
        }

        // Connect signalling. URL shape is
        //   /mesh/<token>?peerId=<id>[&publicHost=<h>&publicPort=<p>].
        // M38-nat-impl-phase1 — publicHost/publicPort are optional
        // additions; the sig-server treats missing values as
        // "publicAddress: null" and every pre-M38 sig-server ignores
        // the params silently. Same wire compatibility as every
        // other backward-compatible sig-server extension in the
        // M19 → M38 arc.
        const publicParams = PUBLIC_ADDRESS
            ? `&publicHost=${encodeURIComponent(PUBLIC_ADDRESS.host)}&publicPort=${PUBLIC_ADDRESS.port}`
            : '';
        const sigUrl = `${sigHost}/mesh/${encodeURIComponent(token)}?peerId=${encodeURIComponent(peerId)}${publicParams}`;
        log(`sig: connecting to ${sigUrl}`);
        const sig = new Signal(sigUrl);
        await sig.waitOpen();
        log('sig: open');

        // M23-mesh (Item B): Chord successor set (null if full-mesh).
        // Both `establishMesh` and the pair-count sizing depend on
        // this — full-mesh expects N-1 pairs, Chord expects
        // `chordSet.size` pairs.
        let chordSet = null;
        let expectedPairs = EXPECTED_PEERS;
        if (TOPOLOGY === 'chord') {
            if (ALL_PEERS.length === 0) {
                throw new Error('topology=chord requires ?allPeers=<csv>');
            }
            const topo = await computeChordTopology(peerId, ALL_PEERS, token);
            chordSet = topo.bidirectional;
            expectedPairs = chordSet.size;
            log(`chord: mode=${topo.mode} bidirectional=[${[...chordSet].join(',')}] (${chordSet.size} pairs)`);
        }

        // Establish the mesh of RTCDataChannels.
        mesh = await establishMesh(sig, expectedPairs, chordSet);
        log(`mesh: ready with ${mesh.pairs.size} pair(s)`);

        // M38-nat-impl-phase1 — summarise remote peers' advertised
        // public addresses. `describeIceCandidatePreference` (in
        // topology.mjs) surfaces a hint per pair: same-LAN peers
        // prefer host candidates by default; cross-subnet peers get
        // a "prefer public candidate" log line as documentation for
        // operators diagnosing NAT traversal. The actual candidate
        // selection is still WebRTC's job (RFC 5245 priority) — this
        // is diagnostic-only in Phase 1.
        try {
            const { describeIceCandidatePreference } =
                await import('./topology.mjs');
            const hints = describeIceCandidatePreference({
                localPublicAddress: PUBLIC_ADDRESS,
                remotePublicAddresses: mesh.remotePublicAddresses,
                pairs: [...mesh.pairs.keys()],
            });
            for (const h of hints.summaryLines) log(`m38: ${h}`);
        } catch (e) {
            log(`m38: describeIceCandidatePreference skipped: ${e.message}`);
        }

        // Run the session-level publisher+subscriber loop.
        await runMeshSession(mesh);

        try { sig.close(); } catch (_) {}
        await reportResult('ok', `mesh roundtrip OK peerId=${peerId}`, collectPairTimings(mesh));
        document.title = `${peerId} OK`;
        log('DONE');
    } catch (err) {
        const detail = err && err.stack ? err.stack : String(err);
        log(`FAIL: ${detail}`);
        document.title = `${peerId} FAIL`;
        await reportResult('fail', detail, collectPairTimings(mesh));
    }
})();

// M41-nat-latency-instrument — assemble the extras object that the
// orchestrator reads for per-run latency aggregation. Split out from
// the main IIFE so the fail and ok paths use bytewise-identical shape.
// Fields:
//   * `iceTrickleDisabled` — mirrors the URL query param so the
//     orchestrator can group the per-run aggregate by the A/B side
//     without cross-referencing the env var.
//   * `pairTimings` — { remoteId: { gatherStart, firstCandidateSent,
//                                    remoteDescriptionSet, gatheringComplete,
//                                    firstCandidatePairEstablished, dataChannelOpen } }.
//     Timing values are `performance.now()` samples (fractional ms
//     since page nav) or null when the event never fired for that
//     pair. Empty object when mesh never got to establishMesh.
function collectPairTimings(m) {
    const pairTimings = {};
    // M42-nat-live-browser — parallel map keyed by remoteId of the
    // redacted selected-candidate-pair classification (`localCandidateType`,
    // `remoteCandidateType`, `relayProtocol`, redacted IPs / port).
    // Every leaf value is either a small enum string, a redacted
    // placeholder, or a boolean — no raw addresses ever ride the wire.
    const pairIceStats = {};
    if (m && m.pairs) {
        for (const [remoteId, pair] of m.pairs) {
            if (pair && pair.timings) pairTimings[remoteId] = { ...pair.timings };
            if (pair && pair.iceStats) pairIceStats[remoteId] = { ...pair.iceStats };
        }
    }
    return {
        iceTrickleDisabled: ICE_TRICKLE_DISABLED,
        pairTimings,
        pairIceStats,
    };
}
