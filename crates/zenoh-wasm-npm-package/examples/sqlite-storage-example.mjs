// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 20 — `SqliteReplayStorage` demo (item 1).
//
// Verifies the SQLite backend end-to-end WITHOUT needing zenohd:
//   * write N samples
//   * read them back via `loadSince(cursor)`
//   * verify `latestSeq` + `size` round-trip
//   * exercise TTL eviction
//   * exercise `maxSamples` cap
//
// Prefers Node 22.5+ built-in `node:sqlite`; falls back to
// `better-sqlite3` if installed. If neither is present, exits with
// a clear skip message.
//
// Success line:
//   `sqlite-storage-example OK: backend=<node|better-sqlite3> ...`

import { SqliteReplayStorage } from '../dist/replay-storage-sqlite.js';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

function mkSample(keyExpr, body, timestampNs) {
    return {
        keyExpr,
        payload: new TextEncoder().encode(body),
        encoding: 'text/plain',
        timestampNs,
    };
}

async function drain(iter) {
    const out = [];
    for await (const e of iter) out.push(e);
    return out;
}

async function detectBackend() {
    try {
        await import('node:sqlite');
        return 'node';
    } catch { /* fall through */ }
    try {
        await import('better-sqlite3');
        return 'better-sqlite3';
    } catch { /* neither */ }
    return null;
}

async function main() {
    const backend = await detectBackend();
    if (!backend) {
        console.log('sqlite-storage-example SKIP: no sqlite backend available (need node:sqlite or better-sqlite3)');
        return 0;
    }
    log(`detected backend: ${backend}`);

    const dbPath = path.join(os.tmpdir(), `m20-sqlite-${process.pid}.db`);
    try { fs.unlinkSync(dbPath); } catch { /* not there */ }
    log(`db path: ${dbPath}`);

    // Scenario 1: basic round-trip with size cap.
    log('--- scenario 1: basic round-trip + maxSamples cap ---');
    const s1 = new SqliteReplayStorage({ path: dbPath, maxSamples: 5 });

    for (let i = 1; i <= 7; i++) {
        await s1.save(BigInt(i), mkSample(`demo/x/${i}`, `msg-${i}`, BigInt(i) * 1000n));
    }
    const size1 = await s1.size();
    const latest1 = await s1.latestSeq();
    log(`  size=${size1} latestSeq=${latest1} (expect size=5 latest=7)`);
    if (size1 !== 5) throw new Error(`sqlite: size cap not enforced (got ${size1})`);
    if (latest1 !== 7n) throw new Error(`sqlite: latestSeq wrong (got ${latest1})`);

    const entries1 = await drain(s1.loadSince(2n));
    // With maxSamples=5, the surviving seqs are 3..7 — cursor > 2n so
    // all 5 pass the filter.
    log(`  entries after cursor=2: ${entries1.length} (expect 5)`);
    if (entries1.length !== 5) throw new Error(`sqlite: loadSince count wrong`);
    for (let i = 0; i < entries1.length; i++) {
        const expected = BigInt(3 + i);
        if (entries1[i].seq !== expected) {
            throw new Error(`sqlite: seq order wrong at [${i}]: ${entries1[i].seq} != ${expected}`);
        }
    }
    // Payload + encoding survived the round-trip.
    const decoded = new TextDecoder().decode(entries1[0].sample.payload);
    if (decoded !== 'msg-3') throw new Error(`sqlite: payload wrong (got ${decoded})`);
    await s1.close();
    log('  scenario 1 OK');

    // Scenario 2: persistence across close/reopen.
    log('--- scenario 2: reopen sees prior data ---');
    const s2 = new SqliteReplayStorage({ path: dbPath, maxSamples: 5 });
    const latest2 = await s2.latestSeq();
    log(`  reopened latestSeq=${latest2} (expect 7)`);
    if (latest2 !== 7n) throw new Error(`sqlite: latestSeq lost after reopen`);
    await s2.close();
    log('  scenario 2 OK');

    // Scenario 3: TTL eviction with a controllable clock. Use a fresh
    // db so scenario 1's rows don't muddy the count.
    log('--- scenario 3: TTL eviction with fake clock ---');
    const ttlDb = path.join(os.tmpdir(), `m20-sqlite-ttl-${process.pid}.db`);
    try { fs.unlinkSync(ttlDb); } catch { /* not there */ }
    let now = 1_000_000;
    const s3 = new SqliteReplayStorage({
        path: ttlDb,
        ttlMs: 500,
        now: () => now,
    });
    await s3.save(1n, mkSample('demo/y/1', 'a'));
    await s3.save(2n, mkSample('demo/y/2', 'b'));
    now += 300;
    let entries3 = await drain(s3.loadSince(0n));
    log(`  at t=+300: entries=${entries3.length} (expect 2)`);
    if (entries3.length !== 2) throw new Error(`ttl: expected 2 fresh`);

    // Advance past TTL; NEXT save should reclaim the stale rows.
    now += 400;
    await s3.save(3n, mkSample('demo/y/3', 'c'));
    entries3 = await drain(s3.loadSince(0n));
    log(`  after save at t=+700: entries=${entries3.length} (expect 1 — the fresh one)`);
    if (entries3.length !== 1 || entries3[0].seq !== 3n) {
        throw new Error(`ttl: expected only seq=3, got ${JSON.stringify(entries3.map((e) => e.seq.toString()))}`);
    }
    await s3.close();
    try { fs.unlinkSync(ttlDb); } catch { /* ignore */ }
    log('  scenario 3 OK');

    // Cleanup.
    try { fs.unlinkSync(dbPath); } catch { /* ignore */ }

    console.log(`sqlite-storage-example OK: backend=${backend} scenarios=3`);
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error('sqlite-storage-example FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
