// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 39 (Phase 2 of M37-nat-design) — TURN relay integration.
//
// # Scope
//
// A tiny env-driven module that assembles the `iceServers` array a
// browser peer's `RTCPeerConnection` consumes. Ships two exports:
//
//   * `buildIceServers(env)` — reads env, returns
//     `[{ urls: [...stun urls...] }, { urls: [...turn urls...],
//       username, credential }]`. Both entries are optional; a
//     no-env-set call returns just the Google STUN default (matches
//     the M37-nat-design Phase 1 recommendation for the fallback
//     `[]`-was-the-old-default flow).
//   * `redactIceServers(list)` — replaces any real TURN username /
//     credential values with `<TURN-USERNAME>` / `<TURN-CREDENTIAL>`
//     placeholders so a log line or landing doc can quote the shape
//     of the array without leaking operator credentials.
//
// # Env contract
//
// | Var                    | Default                                | Meaning |
// | :---                   | :---                                   | :--- |
// | `M19_STUN_SERVERS`     | `stun.l.google.com:19302`              | CSV of STUN URLs or host:port; each entry may include the `stun:` / `stuns:` scheme (added if missing). |
// | `M19_STUN_DISABLED`    | (unset)                                | `1` to omit the STUN entry entirely — for e.g. deployments that only want TURN, or for the "verify LAN-only fallback" path. |
// | `M19_TURN_URLS`        | (unset — no TURN entry)                | CSV of TURN URLs (`turn:host:port`, `turns:host:port`, or with `?transport=` suffix). Operator-provided; no public default because a real TURN server requires credentials and quota. |
// | `M19_TURN_USERNAME`    | (unset — no TURN entry)                | TURN long-term credential username. Skipped (with a logger warning) when `M19_TURN_URLS` is set but this is empty. |
// | `M19_TURN_CREDENTIAL`  | (unset — no TURN entry)                | TURN long-term credential password. Skipped (with a logger warning) when `M19_TURN_URLS` is set but this is empty. |
// | `M19_TURN_DISABLED`    | (unset)                                | `1` short-circuits TURN construction entirely — for operator-side kill-switch runs. |
// | `M19_ICE_RELAY_ONLY`   | (unset — `all` transport policy)       | M41: `1` forces `iceTransportPolicy: 'relay'` on `RTCPeerConnection` — filters out host + srflx candidates so the ONLY pairing path is through TURN. Used by the M41 local-coturn verification to prove TURN is on the wire. |
// | `ICE_SERVERS_JSON`     | (unset — auto-assemble)                | Pre-M39 escape hatch: if set to a valid `RTCIceServer[]` JSON array, wins the whole build and skips STUN + TURN assembly. Kept for backward compatibility with the M19 env flow. |
//
// # Precedence
//
//   1. `ICE_SERVERS_JSON` (pre-M39 flow) — if set + valid JSON array,
//      returned verbatim. Callers who want auto-assembly must unset it.
//   2. Auto-assembly — a STUN entry (unless `M19_STUN_DISABLED=1`) plus
//      an optional TURN entry (only when `M19_TURN_URLS` is set, credentials
//      are present, and `M19_TURN_DISABLED != 1`).
//
// If the returned array is empty (STUN disabled + TURN not configured)
// the caller should still hand it to `RTCPeerConnection({ iceServers: [] })`
// — that path yields host-candidate-only pairing, i.e. same-LAN /
// loopback reachability. That's the M19-webrtc-scale baseline and
// remains a supported deployment shape.
//
// # Why hand-rolled (again)
//
// Every other M19 harness component is stdlib-only. This module
// deliberately depends on nothing — pure functions over `process.env`
// so a test can pass a synthetic env object without side effects.

// Ensure a STUN URL is well-formed by prefixing `stun:` if the caller
// gave a bare `host:port`. Leaves `stun:`, `stuns:`, and any other
// scheme prefix intact. Returns the trimmed string.
function normaliseStunUrl(raw) {
    const s = raw.trim();
    if (!s) return '';
    if (/^(stun|stuns):/i.test(s)) return s;
    return `stun:${s}`;
}

// Same idea for TURN — leave `turn:`, `turns:`, `turn:?transport=...`
// intact; prefix `turn:` if the operator supplied a bare `host:port`.
function normaliseTurnUrl(raw) {
    const s = raw.trim();
    if (!s) return '';
    if (/^(turn|turns):/i.test(s)) return s;
    return `turn:${s}`;
}

// Split a CSV env value into a clean array, dropping empties.
function splitCsv(raw) {
    if (!raw) return [];
    return raw.split(',').map((s) => s.trim()).filter(Boolean);
}

// Default STUN server (M37-nat-design § "Google public STUN"). Kept in
// sync with stun-client.mjs's `DEFAULT_STUN_SERVERS` — both files
// point at the same underlying Google endpoint.
const DEFAULT_STUN_URL = 'stun:stun.l.google.com:19302';

// Build the `RTCIceServer[]` a peer's `RTCPeerConnection` should
// receive. Pure function over `env` — no I/O, no side effects.
//
// `logger` is an optional callback invoked with informational strings
// (e.g. "TURN entry with 2 url(s), credentials <redacted>"). Callers
// can pipe it to `console.log`; the default drops.
export function buildIceServers(env = process.env, logger = () => {}) {
    // Highest-precedence override — the pre-M39 env flow. Retained so
    // existing scripts / operators who already set `ICE_SERVERS_JSON`
    // keep working byte-identical.
    if (env.ICE_SERVERS_JSON) {
        try {
            const parsed = JSON.parse(env.ICE_SERVERS_JSON);
            if (Array.isArray(parsed)) {
                logger(`ice-config: ICE_SERVERS_JSON override (${parsed.length} entries)`);
                return parsed;
            }
            logger('ice-config: ICE_SERVERS_JSON is not a JSON array; falling through to auto-assembly');
        } catch (e) {
            logger(`ice-config: ICE_SERVERS_JSON invalid (${e.message}); falling through to auto-assembly`);
        }
    }

    const iceServers = [];

    // STUN — always on unless explicitly disabled. Peers behind
    // non-symmetric NAT reach one another via server-reflexive
    // candidates gathered from these URLs; symmetric-NAT peers fall
    // back to TURN (below) once WebRTC's ICE exhausts direct paths.
    if (env.M19_STUN_DISABLED === '1') {
        logger('ice-config: STUN disabled via M19_STUN_DISABLED=1');
    } else {
        const stunUrls = env.M19_STUN_SERVERS
            ? splitCsv(env.M19_STUN_SERVERS).map(normaliseStunUrl).filter(Boolean)
            : [DEFAULT_STUN_URL];
        if (stunUrls.length > 0) {
            iceServers.push({ urls: stunUrls });
            logger(`ice-config: STUN entry with ${stunUrls.length} url(s)`);
        }
    }

    // TURN — operator-provided, credentials required. Public TURN
    // servers exist but have quotas / auth requirements that make a
    // "bake a default" story user-hostile; per the M37 design doc
    // TURN is a deployment-specific decision, not a compiled-in fallback.
    if (env.M19_TURN_DISABLED === '1') {
        logger('ice-config: TURN disabled via M19_TURN_DISABLED=1');
    } else if (env.M19_TURN_URLS) {
        const turnUrls = splitCsv(env.M19_TURN_URLS).map(normaliseTurnUrl).filter(Boolean);
        const username = env.M19_TURN_USERNAME || '';
        const credential = env.M19_TURN_CREDENTIAL || '';
        if (turnUrls.length === 0) {
            logger('ice-config: M19_TURN_URLS set but empty after parse; skipping TURN entry');
        } else if (!username || !credential) {
            // TURN long-term-auth (RFC 8656 §7.2) requires both.
            // A partial config is almost always an operator mistake —
            // warn loudly so it surfaces at boot instead of at
            // "why isn't cross-NAT working" debug time.
            logger('ice-config: M19_TURN_URLS set but M19_TURN_USERNAME/M19_TURN_CREDENTIAL missing; skipping TURN entry (both are required)');
        } else {
            iceServers.push({ urls: turnUrls, username, credential });
            logger(`ice-config: TURN entry with ${turnUrls.length} url(s), credentials <redacted>`);
        }
    }

    return iceServers;
}

// Return a copy of `iceServers` with any TURN credentials replaced by
// literal `<TURN-USERNAME>` / `<TURN-CREDENTIAL>` placeholders. Used
// wherever the array (or a stringified form) might land in a log
// line, orchestrator stdout, or landing-doc snippet.
//
// Non-mutating: input entries are shallow-copied.
export function redactIceServers(iceServers) {
    if (!Array.isArray(iceServers)) return iceServers;
    return iceServers.map((entry) => {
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

// Convenience: `redactIceServers` + `JSON.stringify` in one call.
// Handy for log lines and error messages that would otherwise be a
// two-liner.
export function stringifyRedacted(iceServers) {
    return JSON.stringify(redactIceServers(iceServers));
}

// M41-nat-turn-live — resolve the `iceTransportPolicy` a peer should
// pass to `new RTCPeerConnection({ iceServers, iceTransportPolicy })`.
//
// Returns `'relay'` when `M19_ICE_RELAY_ONLY=1` — this forces WebRTC's
// ICE machinery to filter out `host` and `srflx` candidates entirely
// so the ONLY path considered for pairing is through a TURN allocation.
// Used by the M41 local-coturn verification to prove that TURN is on
// the wire (a passing test with `relay-only` mode implies TURN is
// actually working, not just that host-candidate pairing succeeded).
//
// Returns `undefined` otherwise — matches the WebRTC default (`all`)
// and means the caller should NOT pass an `iceTransportPolicy` key at
// all (constructor treats missing === `all`, so both are equivalent,
// but callers can serialise the return value cleanly).
export function getIceTransportPolicy(env = process.env) {
    if (env.M19_ICE_RELAY_ONLY === '1') return 'relay';
    return undefined;
}
