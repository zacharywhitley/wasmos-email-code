// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 40 (Phase 4 of M37-nat-design) — SDP negotiation extensions
// for the M19 WebRTC mesh.
//
// # Scope
//
// A pure ESM helper that post-processes the SDP a peer emits from
// `pc.createOffer()` and `pc.createAnswer()`. Adds a small, defensive
// set of session/media attributes that harden TURN/ICE negotiation on
// constrained networks WITHOUT changing any wasm bytes, any Zenoh wire
// frame, or any signalling-server logic. The signalling server is a
// dumb relay for SDP payloads (`{type:'offer',sdp}` / `{type:'answer',
// sdp}`); every attribute added here lives inside those payloads and
// is invisible to the sig-server.
//
// # What lines get added
//
// | line                                | scope   | why |
// | :---                                | :---    | :--- |
// | `a=ice-options:trickle`             | session | RFC 8840 — explicitly advertise trickle-ICE support so a peer or gateway that supports non-trickle mode does not fall back to full-gathering. Chromium/Firefox emit this by default; adding it defensively guards against a peer/gateway that stripped it. |
// | `a=extmap-allow-mixed`              | session | RFC 8285 — allow the offerer and answerer to mix one- and two-byte header extensions in the same RTP session. Defensive only for DataChannel (no RTP), but browsers gate certain future features on this. |
// | `a=max-message-size:<N>`            | media (m=application) | RFC 8841 §6.1 — SCTP DataChannel max message size hint. Default in most browsers is 64 KiB; bumping to 256 KiB matches the M19 mesh's actual sample sizes with headroom for future large-batch bursts. |
// | `b=AS:<kbps>` on m=application      | media (m=application) | Session-bandwidth hint for the DataChannel media section. Advisory only — SCTP does its own flow control — but a TURN relay or middlebox that observes AS may prioritise or shape traffic accordingly. |
//
// Anything the browser already emitted with a different value is left
// intact — this module is idempotent and NEVER overwrites an existing
// attribute. Rationale: the browser knows more about its own DTLS /
// SCTP / ICE stack than we do; we only inject when the line is
// missing, so a re-munge (e.g. peer receives its own SDP back via
// something like a self-loop test) is a no-op.
//
// # ICE-lite mode
//
// Not applicable to this deployment. The M19 sig-server is a
// signalling-only relay — it does NOT act as a WebRTC endpoint, so
// there is nothing to advertise `a=ice-lite` about. If a future TURN
// deployment terminates media on the sig-server side, this file is
// the natural place to add the session-level `a=ice-lite` toggle.
//
// # Env-driven kill-switch
//
// The driver reads a URL query parameter (`sdpExtensionsDisabled=1`)
// that the orchestrator sets from `M19_SDP_EXTENSIONS_DISABLED=1` in
// its env. When the switch is on, `mungeSdp` returns its input
// verbatim — no injection, no formatting change. A/B comparison
// between munged and unmunged shows any behavioural delta the
// extensions introduce.
//
// # Idempotence
//
// Every added attribute is guarded by a "does this line already
// exist in the right scope?" check. Running `mungeSdp` twice on the
// same input returns bytewise-equal output. This matters because:
//   * a peer might mistakenly munge an already-munged SDP if a
//     future refactor moves the call site.
//   * pre-existing browser attributes (e.g. Chromium already emits
//     `a=extmap-allow-mixed` in recent versions) should not be
//     duplicated.
//
// # Redaction for logs
//
// `redactSdpForLog(sdp)` strips any `a=candidate:` lines (which may
// contain real ICE candidates and public IPs) and any `c=IN IP4 <ip>` /
// `o=... <ip>` addresses before the SDP hits a log line. The array /
// string handed to `pc.setLocalDescription` retains the real values —
// only the log surface is redacted. Matches the M39-nat-impl-phase2
// TURN-credential redaction pattern (`ice-config.mjs::redactIceServers`).

// Session-level attributes we want to see at least once above the
// first `m=` line. Each entry: { line, matches } where `matches` is
// a regex that identifies any prior version of this attribute so we
// can decline to add a duplicate. The `line` value is what we insert
// (never used to match existing lines — the two axes are separate).
const SESSION_LEVEL_ATTRS = [
    {
        line: 'a=ice-options:trickle',
        matches: /^a=ice-options:.*\btrickle\b/i,
        rationale: 'trickle-ICE (RFC 8840)',
    },
    {
        line: 'a=extmap-allow-mixed',
        matches: /^a=extmap-allow-mixed\b/i,
        rationale: 'mixed-length extmap (RFC 8285)',
    },
];

// Media-level attributes to inject inside every `m=application` block.
// Additional media kinds (m=audio, m=video) are ignored — this project
// only ever negotiates DataChannels, so an audio/video block would be
// an unexpected surprise and better left untouched.
const APPLICATION_MEDIA_ATTRS = [
    {
        line: 'a=max-message-size:262144',
        matches: /^a=max-message-size:/i,
        rationale: 'SCTP max-message-size hint (RFC 8841)',
    },
    // b=AS is a session-bandwidth hint expressed in kbit/s. For a
    // DataChannel-only session it is advisory but harmless — TURN
    // shapers / middleboxes may observe it. 512 kbps is a
    // deliberately conservative value that matches the M19 mesh's
    // ~5 samples/s x ~30 bytes profile with wide headroom.
    {
        line: 'b=AS:512',
        matches: /^b=AS:/i,
        rationale: 'application bandwidth hint',
    },
];

// Split an SDP string on newlines while preserving the SDP's canonical
// CRLF line endings (RFC 4566 §5). Browsers emit `\r\n`; some hand-
// crafted test fixtures use `\n`. Detect on parse, restore on join.
function splitSdpLines(sdp) {
    const usesCrlf = sdp.includes('\r\n');
    const lines = sdp.split(/\r?\n/);
    return { lines, joiner: usesCrlf ? '\r\n' : '\n' };
}

// Return the index of the first `m=` line, or `lines.length` when
// there is no media section (unusual but shouldn't crash us).
function firstMediaIndex(lines) {
    for (let i = 0; i < lines.length; i++) {
        if (lines[i].startsWith('m=')) return i;
    }
    return lines.length;
}

// Return [startInclusive, endExclusive) for the media block whose
// `m=` line is at `mIdx`. The block extends up to (but not including)
// the next `m=` line, or the end of the SDP.
//
// Trailing empty lines (which the split of a trailing `\r\n` produces)
// are excluded from the block — inserting AFTER them would visually
// separate the injected attributes from the block they belong to.
// Inserting BEFORE them keeps the block cohesive and preserves the
// SDP's trailing `\r\n` on rejoin.
function mediaBlockRange(lines, mIdx) {
    let end = lines.length;
    for (let i = mIdx + 1; i < lines.length; i++) {
        if (lines[i].startsWith('m=')) { end = i; break; }
    }
    while (end > mIdx + 1 && lines[end - 1] === '') end--;
    return [mIdx, end];
}

// Return true if any line inside [start, end) matches `regex`. Used
// for the idempotence guard.
function rangeHas(lines, start, end, regex) {
    for (let i = start; i < end; i++) {
        if (regex.test(lines[i])) return true;
    }
    return false;
}

// Insert `newLine` at position `at`, returning a new array. Pure —
// does not mutate the input.
function insertAt(lines, at, newLine) {
    return lines.slice(0, at).concat([newLine], lines.slice(at));
}

// Core munger. Takes a raw SDP string, returns a munged string. When
// `disabled` is true, returns the input verbatim.
//
// `logger` (optional) is invoked with informational strings — one per
// line added, plus a summary. Callers can pipe to `console.log`.
export function mungeSdp(sdp, opts = {}, logger = () => {}) {
    if (typeof sdp !== 'string' || sdp.length === 0) return sdp;
    const disabled = opts.disabled === true;
    if (disabled) {
        logger('sdp-munge: disabled — returning input verbatim');
        return sdp;
    }
    const kind = opts.kind || 'offer'; // for logging only; both kinds get the same treatment

    let { lines, joiner } = splitSdpLines(sdp);
    let addedCount = 0;

    // ---- Session-level injections ----
    // Session-level attributes live above the first `m=` line. We
    // insert immediately BEFORE the first `m=` (or at end if none).
    // Iterate the desired list in order so a fresh call inserts them
    // in the documented order; a re-munge (idempotent path) skips
    // each one via `rangeHas`.
    let mIdx = firstMediaIndex(lines);
    for (const attr of SESSION_LEVEL_ATTRS) {
        if (rangeHas(lines, 0, mIdx, attr.matches)) continue;
        lines = insertAt(lines, mIdx, attr.line);
        mIdx++; // shift down; the m= line moved by one
        addedCount++;
        logger(`sdp-munge: [${kind}] +session ${attr.line}   (${attr.rationale})`);
    }

    // ---- Media-level (m=application) injections ----
    // Walk every m=application block. `m=` is followed by media-kind
    // (application/audio/video); we only touch the DataChannel block.
    // Insert new attributes immediately after the LAST `a=`/`c=`/`b=`
    // line in the block (before the next `m=` or end-of-SDP), which
    // is the SDP convention for adding new media attributes.
    let i = 0;
    while (i < lines.length) {
        if (!lines[i].startsWith('m=application')) { i++; continue; }
        const [start, end] = mediaBlockRange(lines, i);
        let insertAtIdx = end; // append at the end of the media block
        for (const attr of APPLICATION_MEDIA_ATTRS) {
            if (rangeHas(lines, start, insertAtIdx, attr.matches)) continue;
            lines = insertAt(lines, insertAtIdx, attr.line);
            insertAtIdx++; // subsequent inserts go after the one we just added
            addedCount++;
            logger(`sdp-munge: [${kind}] +m=application ${attr.line}   (${attr.rationale})`);
        }
        // Skip past this (now-larger) media block.
        i = insertAtIdx;
    }

    logger(`sdp-munge: [${kind}] injected ${addedCount} attribute(s)`);
    return lines.join(joiner);
}

// Return a copy of an RTCSessionDescriptionInit-shaped object with
// its `.sdp` string munged. Non-mutating — caller receives a fresh
// object; the source RTCSessionDescription (which is frozen in modern
// browsers anyway) is untouched.
export function mungeSessionDescription(desc, opts = {}, logger = () => {}) {
    if (!desc || typeof desc !== 'object' || typeof desc.sdp !== 'string') return desc;
    const munged = mungeSdp(desc.sdp, opts, logger);
    return { type: desc.type, sdp: munged };
}

// Redact potentially-sensitive strings before an SDP hits a log line.
// Strips:
//   * `a=candidate:` lines (real ICE candidates including public IPs)
//   * public IPv4 addresses inside `c=IN IP4 <ip>` / `o=... <ip>` lines
//   * IPv6 addresses inside `c=IN IP6 <ip>` / `o=... <ip>` lines
//
// The `pc.setLocalDescription(...)` path receives the un-redacted SDP.
// Only log surfaces (browser console, /report POST body, verification
// script diff output) call through here. Matches the redaction
// pattern the M39 TURN-credential path established.
export function redactSdpForLog(sdp) {
    if (typeof sdp !== 'string') return sdp;
    const { lines, joiner } = splitSdpLines(sdp);
    const out = [];
    for (const line of lines) {
        if (line.startsWith('a=candidate:')) {
            out.push('a=candidate:<REDACTED>');
            continue;
        }
        if (line.startsWith('c=IN IP4 ') || line.startsWith('c=IN IP6 ')) {
            const prefix = line.slice(0, 'c=IN IP4 '.length);
            out.push(`${prefix}<REDACTED>`);
            continue;
        }
        if (line.startsWith('o=')) {
            // o=<username> <session-id> <session-version> IN <IPvN> <address>
            // Strip only the trailing address token.
            const parts = line.split(' ');
            if (parts.length >= 6) {
                parts[parts.length - 1] = '<REDACTED>';
                out.push(parts.join(' '));
                continue;
            }
        }
        out.push(line);
    }
    return out.join(joiner);
}

// Convenience: compute a compact stats snapshot describing how the
// munged SDP differs from its pre-munge form. Used by the verification
// script and the driver's boot log. Returns:
//   { addedLines: [string], preSessionAttrs: N, postSessionAttrs: N,
//     preAppMediaAttrs: N, postAppMediaAttrs: N }
export function sdpDiff(preSdp, postSdp) {
    const pre = splitSdpLines(preSdp).lines;
    const post = splitSdpLines(postSdp).lines;
    // Very small edit-distance approximation: any line in `post` that
    // is not in `pre` (with identical text) is considered "added". Fine
    // for our append-only munger; would need more care if munging ever
    // rewrote existing lines.
    const preSet = new Set(pre);
    const addedLines = [];
    for (const line of post) {
        if (!preSet.has(line)) addedLines.push(line);
    }
    return {
        addedLines,
        preLines: pre.length,
        postLines: post.length,
    };
}

// Public constant surface — enables callers (verification scripts,
// docs, future refactors) to introspect what would be added without
// running the munger.
export const PHASE4_SESSION_LINES = SESSION_LEVEL_ATTRS.map((a) => a.line);
export const PHASE4_APPLICATION_MEDIA_LINES = APPLICATION_MEDIA_ATTRS.map((a) => a.line);
