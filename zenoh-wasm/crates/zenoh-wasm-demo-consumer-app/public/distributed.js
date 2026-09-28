// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 16-a — distributed presence board (browser side).
//
// Post-M15, cross-session pub/sub through the router actually works.
// This page is the M9 demo's opposite number: everything visible on
// the board is emitted by a SEPARATE Node process; the browser session
// only subscribes. It also renders a rolling samples/sec chart, tracks
// reconnects, and (via debugConcurrency: true) surfaces every queued
// call as a warning tail so the JSPI-concurrency noise is visible.
//
// Query params:
//   ws=ws://host:port/     — router endpoint. Default 127.0.0.1:7455.
//   staleMs                — tile stale threshold. Default 3000.
//   offlineMs              — tile offline threshold. Default 8000.
//   chartWindowMs          — chart rolling window. Default 60000.
//   bucketMs               — chart bucket width. Default 500.
//   avgWindowMs            — samples/sec avg window. Default 5000.
//   noDebug=1              — disable debugConcurrency (default: on).
//   readyAfter=N           — flip ready marker to "ready-N" once N
//                            samples have been received. Default 25.

import { Session, payloadAsJSON, ZenohSessionError } from '@tegmentum/zenoh-wasm';

const params = new URLSearchParams(location.search);
const WS_URL = params.get('ws') || 'ws://127.0.0.1:7455/';
const STALE_MS = Number(params.get('staleMs') || '3000');
const OFFLINE_MS = Number(params.get('offlineMs') || '8000');
const CHART_WINDOW_MS = Number(params.get('chartWindowMs') || '60000');
const BUCKET_MS = Number(params.get('bucketMs') || '500');
const AVG_WINDOW_MS = Number(params.get('avgWindowMs') || '5000');
const DEBUG_CONCURRENCY = params.get('noDebug') !== '1';
const READY_AFTER = Number(params.get('readyAfter') || '25');

const $tiles = document.getElementById('tiles');
const $log = document.getElementById('log');
const $warn = document.getElementById('warn');
const $conn = document.getElementById('conn');
const $router = document.getElementById('router');
const $tileCount = document.getElementById('tile-count');
const $sampleCount = document.getElementById('sample-count');
const $rateAvg = document.getElementById('rate-avg');
const $ready = document.getElementById('ready');
const $chart = document.getElementById('chart');
const $chartMaxLbl = document.getElementById('chart-max-lbl');
const $reconnectCount = document.getElementById('reconnect-count');
const chartCtx = $chart.getContext('2d');

$router.textContent = WS_URL;

// ---- log ------------------------------------------------------------
const logLines = [];
function log(msg) {
    const line = `[${new Date().toISOString().slice(11, 23)}] ${msg}`;
    logLines.push(line);
    if (logLines.length > 500) logLines.shift();
    $log.textContent = logLines.join('\n');
    $log.scrollTop = $log.scrollHeight;
    console.log(line);
}

// Capture console.warn from debugConcurrency separately.
const warnLines = [];
const origWarn = console.warn.bind(console);
console.warn = (...args) => {
    origWarn(...args);
    const s = args.map((a) => (typeof a === 'string' ? a : JSON.stringify(a))).join(' ');
    if (!s.includes('[zenoh-wasm]')) return;
    warnLines.push(`[${new Date().toISOString().slice(11, 23)}] ${s}`);
    if (warnLines.length > 200) warnLines.shift();
    $warn.textContent = warnLines.join('\n');
    $warn.scrollTop = $warn.scrollHeight;
};

// ---- state ---------------------------------------------------------
// Per-user tile state derived from remote heartbeats.
const users = new Map();
let totalSamples = 0;
let reconnectCount = 0;

function upsertUser(userId, patch) {
    const cur = users.get(userId) || {
        userId,
        displayName: userId,
        lastBeatMs: 0,
        lastBeatSeq: -1,
        recvCount: 0,
        firstSeenMs: Date.now(),
    };
    users.set(userId, { ...cur, ...patch });
}

// ---- rolling rate --------------------------------------------------
const BUCKETS = Math.ceil(CHART_WINDOW_MS / BUCKET_MS);
const buckets = new Int32Array(BUCKETS);
let bucketBaseMs = Math.floor(Date.now() / BUCKET_MS) * BUCKET_MS;
const AVG_BUCKETS = Math.ceil(AVG_WINDOW_MS / BUCKET_MS);

function recordSample() {
    const now = Date.now();
    const idx = Math.floor((now - bucketBaseMs) / BUCKET_MS);
    if (idx >= BUCKETS) {
        const slide = idx - BUCKETS + 1;
        if (slide >= BUCKETS) {
            buckets.fill(0);
        } else {
            for (let i = 0; i < slide; i++) buckets[i] = 0;
        }
        bucketBaseMs += slide * BUCKET_MS;
    }
    const bi = Math.floor((now - bucketBaseMs) / BUCKET_MS);
    buckets[bi] += 1;
    totalSamples += 1;
}
function currentAvgPerSec() {
    const now = Date.now();
    const curBucketOff = Math.floor((now - bucketBaseMs) / BUCKET_MS);
    let sum = 0;
    for (let i = 0; i < AVG_BUCKETS; i++) {
        const off = curBucketOff - i;
        if (off < 0 || off >= BUCKETS) continue;
        sum += buckets[off];
    }
    return sum / (AVG_WINDOW_MS / 1000);
}

// ---- chart render --------------------------------------------------
function renderChart() {
    const w = $chart.width;
    const h = $chart.height;
    chartCtx.clearRect(0, 0, w, h);
    chartCtx.strokeStyle = getComputedStyle(document.documentElement)
        .getPropertyValue('--chart-grid').trim();
    chartCtx.lineWidth = 1;
    chartCtx.beginPath();
    chartCtx.moveTo(0, h - 0.5);
    chartCtx.lineTo(w, h - 0.5);
    chartCtx.stroke();
    let maxBucket = 0;
    for (let i = 0; i < BUCKETS; i++) if (buckets[i] > maxBucket) maxBucket = buckets[i];
    $chartMaxLbl.textContent = `peak ${maxBucket}`;
    if (maxBucket === 0) return;
    const barW = w / BUCKETS;
    chartCtx.fillStyle = getComputedStyle(document.documentElement)
        .getPropertyValue('--chart-bar').trim();
    for (let i = 0; i < BUCKETS; i++) {
        const v = buckets[i];
        if (v === 0) continue;
        const bh = Math.max(1, (v / maxBucket) * (h - 4));
        chartCtx.fillRect(i * barW, h - bh, Math.max(1, barW - 0.5), bh);
    }
}

// ---- tiles render --------------------------------------------------
function escape(s) {
    return String(s).replace(/[&<>"']/g, (c) => (
        { '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
}

function tileClassFor(u, nowMs) {
    const age = nowMs - u.lastBeatMs;
    if (age > OFFLINE_MS) return 'tile offline';
    if (age > STALE_MS) return 'tile stale';
    return 'tile';
}

function render() {
    const now = Date.now();
    const ordered = [...users.values()].sort((a, b) => a.userId.localeCompare(b.userId));
    if (ordered.length === 0) {
        $tiles.innerHTML = '<div class="empty">Waiting for the first heartbeat from a remote publisher…</div>';
    } else {
        $tiles.innerHTML = '';
        for (const u of ordered) {
            const div = document.createElement('div');
            div.className = tileClassFor(u, now);
            div.dataset.userId = u.userId;
            const ageMs = now - u.lastBeatMs;
            const ageStr = ageMs < 1000 ? `${ageMs} ms` : `${(ageMs / 1000).toFixed(1)} s`;
            const life = Math.max(1, now - u.firstSeenMs);
            const rate = (u.recvCount / (life / 1000)).toFixed(1);
            div.innerHTML = `
                <div class="name">${escape(u.displayName)}</div>
                <div class="id">id: ${escape(u.userId)}</div>
                <div class="row">last beat: ${ageStr} ago (#${u.lastBeatSeq})</div>
                <div class="row">received: ${u.recvCount}</div>
                <div class="row">rate: ${rate} /s (since first)</div>
            `;
            $tiles.appendChild(div);
        }
    }
    $tileCount.textContent = String(ordered.length);
    $sampleCount.textContent = String(totalSamples);
    $rateAvg.textContent = currentAvgPerSec().toFixed(1);
    $reconnectCount.textContent = String(reconnectCount);
    if (totalSamples >= READY_AFTER) {
        $ready.textContent = `ready-${totalSamples}`;
        $ready.dataset.sampleCount = String(totalSamples);
    } else {
        $ready.textContent = `warming-${totalSamples}`;
    }
    renderChart();
}

// ---- subscription pump ---------------------------------------------
async function pumpBeats(sess) {
    const sub = await sess.subscribe('presence/*/beat');
    log('subscribed to presence/*/beat');
    try {
        for await (const sample of sub) {
            recordSample();
            let beat;
            try { beat = payloadAsJSON(sample); } catch (e) {
                log(`beat parse err: ${e && e.message ? e.message : e}`);
                continue;
            }
            const userId = beat.userId || 'unknown';
            const cur = users.get(userId);
            const patch = {
                userId,
                displayName: beat.displayName || (cur && cur.displayName) || userId,
                lastBeatMs: Date.now(),
                lastBeatSeq: beat.sequence ?? 0,
                recvCount: (cur ? cur.recvCount : 0) + 1,
            };
            upsertUser(userId, patch);
            if (totalSamples === 1 || totalSamples % 50 === 0) {
                log(`samples received: ${totalSamples} (last=${sample.keyExpr} seq=${beat.sequence})`);
            }
        }
    } catch (e) {
        log(`beat pump ended: ${e && e.message ? e.message : e}`);
    }
    log('beat pump exit');
}

// ---- main ----------------------------------------------------------
async function main() {
    if (typeof WebAssembly.Suspending !== 'function') {
        log('FATAL: WebAssembly.Suspending not present — JSPI not enabled');
        $conn.className = 'conn closed';
        $conn.textContent = 'no-JSPI';
        return;
    }
    log(`opening session to ${WS_URL}`);
    log(`debugConcurrency=${DEBUG_CONCURRENCY} chartWindow=${CHART_WINDOW_MS}ms bucket=${BUCKET_MS}ms readyAfter=${READY_AFTER}`);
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
                    maxRetries: 60,
                    backoffMs: 500,
                    maxBackoffMs: 5000,
                },
                // M15 requires pump for cross-session pub/sub.
                pump: true,
                // M10-interim diagnostic: surface every queued call.
                debugConcurrency: DEBUG_CONCURRENCY,
            },
        );
    } catch (e) {
        log(`Session.open FAIL: ${e && e.message ? e.message : e}`);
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
        reconnectCount++;
        log(`onReconnect: attempt=${info.attempt} keyExprs=${info.keyExprs.length}`);
        updateConn(sess);
    });

    void pumpBeats(sess);
    setInterval(render, 250);
    render();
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
