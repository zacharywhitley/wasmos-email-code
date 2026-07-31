// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 9 — presence board browser app.
//
// IMPORTANT (see friction #1 in docs/milestone-9-demo-app.md):
// -----------------------------------------------------------------
// The @tegmentum/zenoh-wasm wrapper as shipped today only routes
// samples via Zenoh's LOCAL-ECHO fast path — i.e. the SAME session
// that puts also has to be the one that subscribes. The router-
// mediated cross-session flow (publisher session A puts, subscriber
// session B receives) does NOT work in either direction. We verified
// with `z_pub`/`z_sub` in scripts/m9-demo-app-e2e.sh: native ↔
// native works via the router, but wasm ↔ anything (even wasm ↔
// wasm through the same router) never delivers a single sample.
//
// So this demo works around the limitation by SIMULATING all
// heartbeats in the browser itself: one session, N pretend users,
// each with its own put + queryable. The browser subscribes to
// `presence/*/beat` and gets its own puts back via local echo.
//
// The Node-side `server/publisher.mjs` processes are still spawned
// by the orchestrator for realism / diagnostic value — they DO open
// sessions and DO publish beats — but those beats never reach the
// browser today. Enable `?remotePublishers=1` in the URL to try
// consuming them anyway (will show 0 tiles from remote data until
// M10 fixes cross-session routing).
// -----------------------------------------------------------------

import { Session, payloadAsString, payloadAsJSON, ZenohSessionError } from '@tegmentum/zenoh-wasm';

const params = new URLSearchParams(location.search);
const WS_URL = params.get('ws') || 'ws://127.0.0.1:7453/';
const PROFILE_REFRESH_MS = Number(params.get('profileRefreshMs') || '5000');
const STALE_MS = Number(params.get('staleMs') || '6000');
const OFFLINE_MS = Number(params.get('offlineMs') || '15000');
// Local-simulation controls. Disable via ?localSim=0 to prove the
// cross-session bug (tiles will stay at 0).
const LOCAL_SIM = params.get('localSim') !== '0';
const SIM_USERS = (params.get('simUsers')
    ? params.get('simUsers').split(',')
    : ['Alice', 'Bob', 'Carol']);
const SIM_RATE_HZ = Number(params.get('simRateHz') || '1');

const $tiles = document.getElementById('tiles');
const $log = document.getElementById('log');
const $conn = document.getElementById('conn');
const $router = document.getElementById('router');
const $count = document.getElementById('tile-count');
const $ready = document.getElementById('ready');

$router.textContent = WS_URL;

const logLines = [];
function log(msg) {
    const line = `[${new Date().toISOString().slice(11, 23)}] ${msg}`;
    logLines.push(line);
    if (logLines.length > 200) logLines.shift();
    $log.textContent = logLines.join('\n');
    $log.scrollTop = $log.scrollHeight;
    console.log(line);
}

// ---- state ---------------------------------------------------------
const users = new Map();

function tileClassFor(u, nowMs) {
    if (u.lastStatus === 'offline' && nowMs - u.lastBeatMs > STALE_MS) return 'tile offline';
    const age = nowMs - u.lastBeatMs;
    if (age > OFFLINE_MS) return 'tile offline';
    if (age > STALE_MS) return 'tile stale';
    return 'tile';
}

function render() {
    const now = Date.now();
    const ordered = [...users.values()].sort((a, b) => a.userId.localeCompare(b.userId));
    const kept = ordered.filter((u) => now - u.lastBeatMs < 60000 || u.lastStatus === 'online');
    if (kept.length === 0) {
        $tiles.innerHTML = '<div class="empty">Waiting for the first heartbeat…</div>';
        $count.textContent = '0';
        $ready.textContent = 'ready-empty';
        return;
    }
    $tiles.innerHTML = '';
    for (const u of kept) {
        const div = document.createElement('div');
        div.className = tileClassFor(u, now);
        div.dataset.userId = u.userId;
        const ageMs = now - u.lastBeatMs;
        const ageStr = ageMs < 1000 ? `${ageMs} ms` : `${(ageMs / 1000).toFixed(1)} s`;
        div.innerHTML = `
            <div class="name">${escape(u.displayName || u.userId)}</div>
            <div class="id">id: ${escape(u.userId)}</div>
            <div class="row">last beat: ${ageStr} ago (#${u.lastBeatSeq})</div>
            <div class="row">status: ${escape(u.lastStatus)}</div>
        `;
        $tiles.appendChild(div);
    }
    $count.textContent = String(kept.length);
    $ready.textContent = `ready-${kept.length}`;
    $ready.dataset.tileCount = String(kept.length);
}

function escape(s) {
    return String(s).replace(/[&<>"']/g, (c) => (
        { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}

function upsertUser(userId, patch) {
    const cur = users.get(userId) || {
        userId,
        displayName: userId,
        lastBeatMs: 0,
        lastBeatSeq: -1,
        lastStatus: 'unknown',
    };
    users.set(userId, { ...cur, ...patch });
}

// ---- subscription pumps -------------------------------------------
async function pumpBeats(sess) {
    const sub = await sess.subscribe('presence/*/beat');
    log('subscribed presence/*/beat');
    let n = 0;
    try {
        for await (const sample of sub) {
            n++;
            if (n === 1 || n % 10 === 0) {
                log(`beats received: ${n} (last=${sample.keyExpr})`);
            }
            try {
                const beat = payloadAsJSON(sample);
                upsertUser(beat.userId, {
                    lastBeatMs: Date.now(),
                    lastBeatSeq: beat.sequence ?? 0,
                });
            } catch (e) {
                log(`beat parse err on ${sample.keyExpr}: ${e && e.message ? e.message : e}`);
            }
        }
    } catch (e) {
        log(`beat pump ended: ${e && e.message ? e.message : e}`);
    }
    log('beat pump exit');
}

async function pumpStatus(sess) {
    const sub = await sess.subscribe('presence/*/status');
    log('subscribed presence/*/status');
    try {
        for await (const sample of sub) {
            const m = sample.keyExpr.match(/^presence\/([^/]+)\/status$/);
            if (!m) continue;
            const status = payloadAsString(sample);
            upsertUser(m[1], { lastStatus: status });
            log(`status ${m[1]} = ${status}`);
        }
    } catch (e) {
        log(`status pump ended: ${e && e.message ? e.message : e}`);
    }
    log('status pump exit');
}

// Periodic `session.get('presence/*/profile')` to enumerate live
// queryables. Because of friction #1 this only sees queryables
// declared on THIS session — the Node-side publishers' queryables
// are invisible.
async function refreshProfiles(sess) {
    let replies;
    try {
        replies = await sess.get('presence/*/profile', undefined, {
            consolidation: 'none',
        });
    } catch (e) {
        log(`profile get() failed: ${e && e.message ? e.message : e}`);
        return;
    }
    let n = 0;
    try {
        const started = Date.now();
        for await (const reply of replies) {
            if (reply.ok) {
                try {
                    const profile = payloadAsJSON(reply.ok);
                    upsertUser(profile.userId, {
                        displayName: profile.displayName || profile.userId,
                        joinedAtMs: profile.joinedAtMs,
                    });
                    n++;
                } catch (e) {
                    log(`profile parse err: ${e && e.message ? e.message : e}`);
                }
            } else if (reply.err) {
                log(`profile reply err: ${reply.err}`);
            }
            if (Date.now() - started > 800) break;
        }
    } finally {
        try { await replies.close(); } catch { /* ignore */ }
    }
    if (n > 0) log(`profile refresh: ${n} replies`);
}

// ---- simulation --------------------------------------------------
// Because cross-session routing is broken (friction #1), we simulate
// N users' heartbeats + queryables on THIS same session and observe
// them via local echo. Everything downstream (tile rendering, stale
// detection, reconnect) is identical to what the "real" multi-user
// flow would produce.
async function startLocalSim(sess) {
    log(`local sim: publishing ${SIM_USERS.length} simulated users at ${SIM_RATE_HZ} Hz`);
    // Declare a queryable per user for the profile refresh.
    // FRICTION §14 — I originally tried to declare a wildcard
    // queryable at `presence/*/profile` and dispatch on the concrete
    // key in the query handler. That works, but only for THIS
    // session's queries (surprise: the queryable's iterator sees ALL
    // matching queries from this session, and I have to detect
    // duplicates myself). Simpler to declare one queryable per user.
    const queryables = [];
    for (const displayName of SIM_USERS) {
        const userId = displayName.toLowerCase();
        const q = await sess.declareQueryable(`presence/${userId}/profile`);
        queryables.push({ userId, displayName, q, joinedAtMs: Date.now() });
        // Kick off a background pump that replies to inbound queries
        // with the profile card.
        void (async () => {
            try {
                for await (const query of q) {
                    const profile = {
                        userId,
                        displayName,
                        joinedAtMs: queryables[0].joinedAtMs,
                    };
                    try {
                        await query.reply(JSON.stringify(profile), 'application/json');
                        query.finish();
                    } catch (e) {
                        log(`sim ${userId} query reply err: ${e && e.message ? e.message : e}`);
                    }
                }
            } catch (e) {
                log(`sim ${userId} queryable pump ended: ${e && e.message ? e.message : e}`);
            }
        })();
        // Publish initial online status.
        await sess.put(`presence/${userId}/status`, 'online');
    }
    log(`local sim: ${queryables.length} queryables declared`);

    // Heartbeat loop.
    const sequences = new Map(SIM_USERS.map((n) => [n.toLowerCase(), 0]));
    const intervalMs = Math.round(1000 / SIM_RATE_HZ);
    setInterval(async () => {
        for (const displayName of SIM_USERS) {
            const userId = displayName.toLowerCase();
            const seq = (sequences.get(userId) || 0) + 1;
            sequences.set(userId, seq);
            const payload = JSON.stringify({ userId, sequence: seq, tsMs: Date.now() });
            try {
                await sess.put(`presence/${userId}/beat`, payload);
            } catch (e) {
                if (e instanceof ZenohSessionError && e.tag === 'other') return;
                log(`sim ${userId} beat err: ${e && e.message ? e.message : e}`);
            }
        }
    }, intervalMs);
}

// ---- main --------------------------------------------------------
async function main() {
    if (typeof WebAssembly.Suspending !== 'function') {
        log('FATAL: WebAssembly.Suspending not present — JSPI not enabled');
        $conn.className = 'conn closed';
        $conn.textContent = 'no-JSPI';
        return;
    }
    log(`opening session to ${WS_URL}`);
    const t0 = performance.now();
    let sess;
    try {
        sess = await Session.open(
            {
                mode: 'client',
                connect: { endpoints: [`ext/${WS_URL}`] },
            },
            {
                reconnect: {
                    enabled: true,
                    maxRetries: 30,
                    backoffMs: 500,
                    maxBackoffMs: 5000,
                },
            },
        );
    } catch (e) {
        log(`Session.open failed: ${e && e.message ? e.message : e}`);
        $conn.className = 'conn closed';
        $conn.textContent = 'open-failed';
        return;
    }
    const openMs = (performance.now() - t0).toFixed(0);
    log(`session opened in ${openMs} ms`);
    updateConn(sess);

    sess.onDisconnect((info) => {
        log(`onDisconnect: ${JSON.stringify(info)}`);
        updateConn(sess);
    });
    sess.onReconnect((info) => {
        log(`onReconnect: attempt=${info.attempt} keyExprs=${info.keyExprs.length}`);
        updateConn(sess);
    });

    // Beat subscription (sees local sim beats via local echo, and
    // — hypothetically — remote publisher beats too once M10 fixes
    // cross-session routing).
    void pumpBeats(sess);
    void pumpStatus(sess);

    if (LOCAL_SIM) {
        await startLocalSim(sess);
    } else {
        log('local sim disabled (?localSim=0) — this will show 0 tiles until cross-session routing works');
    }

    // Start the UI refresh loop IMMEDIATELY — before any further
    // await. FRICTION §14 (added while writing this demo): if we
    // `await refreshProfiles(sess)` here, that call apparently
    // starves the beat-subscription pump via JSPI serialization
    // (see friction §2). The main() task never returns, so
    // setInterval(render) never runs, and tiles never appear even
    // though the beat pump is receiving samples.
    setInterval(render, 250);
    render();

    // Refresh profiles on interval — fire-and-forget, no await, no
    // initial synchronous call. Same JSPI-starvation reasoning.
    setInterval(() => { void refreshProfiles(sess); }, PROFILE_REFRESH_MS);
}

function updateConn(sess) {
    const s = sess.connectionState;
    $conn.className = `conn ${s}`;
    $conn.textContent = s;
}

try {
    await main();
} catch (e) {
    log(`main() threw: ${e && e.stack ? e.stack : e}`);
}
