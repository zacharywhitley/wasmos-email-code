// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 20 — `IndexedDBReplayStorage` demo (item 2).
//
// Uses `fake-indexeddb` (peer optional; installed on demand by the M20
// e2e script) to exercise the IndexedDB storage backend in Node.
// Real browser deployments use `globalThis.indexedDB` directly.
//
// See `examples/indexeddb-example.html` for the browser-native shape.
//
// Success line:
//   `indexeddb-storage-example OK: scenarios=<N>`

import { IndexedDBReplayStorage } from '../dist/replay-storage-indexeddb.js';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function mkSample(keyExpr, body) {
    return {
        keyExpr,
        payload: new TextEncoder().encode(body),
        encoding: 'text/plain',
    };
}

async function drain(iter) {
    const out = [];
    for await (const e of iter) out.push(e);
    return out;
}

async function ensureIdb() {
    if (typeof globalThis.indexedDB !== 'undefined') return true;
    try {
        await import('fake-indexeddb/auto');
        return true;
    } catch {
        return false;
    }
}

async function main() {
    const hasIdb = await ensureIdb();
    if (!hasIdb) {
        console.log('indexeddb-storage-example SKIP: no IndexedDB available (need browser or `npm install fake-indexeddb`)');
        return 0;
    }
    log(`indexedDB present; using ${typeof globalThis.window === 'undefined' ? 'fake-indexeddb' : 'browser'} shim`);

    // Scenario 1: round-trip.
    log('--- scenario 1: basic round-trip ---');
    const s1 = new IndexedDBReplayStorage(`m20-test-round-trip-${Date.now()}`);
    for (let i = 1; i <= 5; i++) {
        await s1.save(BigInt(i), mkSample(`demo/x/${i}`, `msg-${i}`));
    }
    const size1 = await s1.size();
    const latest1 = await s1.latestSeq();
    log(`  size=${size1} latest=${latest1} (expect 5/5)`);
    if (size1 !== 5 || latest1 !== 5n) throw new Error('scenario1: size/latest wrong');
    const entries1 = await drain(s1.loadSince(2n));
    log(`  entries after cursor=2: ${entries1.length} (expect 3)`);
    if (entries1.length !== 3) throw new Error('scenario1: loadSince count wrong');
    const decoded = new TextDecoder().decode(entries1[0].sample.payload);
    if (decoded !== 'msg-3') throw new Error(`scenario1: payload wrong (got ${decoded})`);
    await s1.destroy();
    log('  scenario 1 OK');

    // Scenario 2: maxSamples cap.
    log('--- scenario 2: maxSamples cap ---');
    const s2 = new IndexedDBReplayStorage({
        dbName: `m20-test-cap-${Date.now()}`,
        maxSamples: 3,
    });
    for (let i = 1; i <= 5; i++) {
        await s2.save(BigInt(i), mkSample(`demo/y/${i}`, `msg-${i}`));
    }
    const size2 = await s2.size();
    log(`  size=${size2} (expect 3)`);
    if (size2 !== 3) throw new Error('scenario2: cap not enforced');
    const entries2 = await drain(s2.loadSince(0n));
    if (entries2[0].seq !== 3n) throw new Error('scenario2: oldest not evicted');
    await s2.destroy();
    log('  scenario 2 OK');

    // Scenario 3: TTL.
    log('--- scenario 3: TTL eviction ---');
    let now = 1_000_000;
    const clock = () => now;
    const s3 = new IndexedDBReplayStorage({
        dbName: `m20-test-ttl-${Date.now()}`,
        ttlMs: 500,
        now: clock,
    });
    await s3.save(1n, mkSample('demo/z/1', 'a'));
    await s3.save(2n, mkSample('demo/z/2', 'b'));
    now += 300;
    let entries3 = await drain(s3.loadSince(0n));
    log(`  at t=+300: entries=${entries3.length} (expect 2)`);
    if (entries3.length !== 2) throw new Error('scenario3: pre-expire wrong');
    now += 400;
    // Force a write to trigger reclaim; then read.
    await s3.save(3n, mkSample('demo/z/3', 'c'));
    entries3 = await drain(s3.loadSince(0n));
    log(`  after write at t=+700: entries=${entries3.length} (expect 1)`);
    if (entries3.length !== 1 || entries3[0].seq !== 3n) {
        throw new Error(`scenario3: expected only seq=3, got ${JSON.stringify(entries3.map((e) => e.seq.toString()))}`);
    }
    await s3.destroy();
    log('  scenario 3 OK');

    console.log(`indexeddb-storage-example OK: scenarios=3`);
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error('indexeddb-storage-example FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
