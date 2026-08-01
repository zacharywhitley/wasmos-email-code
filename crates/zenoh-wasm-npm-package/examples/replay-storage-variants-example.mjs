// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 20 — TTL + per-key retention demo (items 3 + 4).
//
// Exercises both new in-memory ReplayStorage variants:
//   * `InMemoryReplayStorage({ maxSamples, ttlMs })` — global ring
//     with age-based eviction.
//   * `PerKeyInMemoryReplayStorage({ maxSamplesPerKey, ttlMs })` —
//     per-key retention so a hot key does not evict cold keys.
//
// Single-process; no zenohd required. The samples are fabricated
// directly into the storage — the goal is to verify the storage
// semantics (eviction, ordering) not the wire path.
//
// Success line:
//   `replay-storage-variants-example OK: ttl=<A> perKey=<B> perKeyTtl=<C>`

import {
    InMemoryReplayStorage,
    PerKeyInMemoryReplayStorage,
} from '../dist/index.js';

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

async function scenarioTtl() {
    log('--- scenario: InMemoryReplayStorage + ttlMs ---');
    // Fake clock so we can advance time deterministically.
    let now = 1_000_000;
    const clock = () => now;
    const storage = new InMemoryReplayStorage({
        maxSamples: 100,
        ttlMs: 500,
        now: clock,
    });

    storage.save(1n, mkSample('demo/x', 'first'));
    storage.save(2n, mkSample('demo/x', 'second'));

    // Advance 300 ms — both entries still live.
    now += 300;
    let entries = await drain(storage.loadSince(0n));
    log(`  after +300ms: ${entries.length} entries live (expected 2)`);
    if (entries.length !== 2) throw new Error('TTL: pre-cutoff count wrong');

    // Advance to 600 ms — both entries expired (TTL=500).
    now += 300;
    entries = await drain(storage.loadSince(0n));
    log(`  after +600ms: ${entries.length} entries live (expected 0)`);
    if (entries.length !== 0) throw new Error('TTL: expected all expired');

    // Save a fresh entry — reclaim happens on write path.
    storage.save(3n, mkSample('demo/x', 'third'));
    log(`  after save at t=+600ms + fresh entry: size=${storage.size()} (expected 1)`);
    if (storage.size() !== 1) throw new Error('TTL: post-write reclaim wrong');

    return { pass: true };
}

async function scenarioPerKey() {
    log('--- scenario: PerKeyInMemoryReplayStorage (retention) ---');
    const storage = new PerKeyInMemoryReplayStorage({ maxSamplesPerKey: 3 });

    // Interleave writes across two keys — a hot key writes 6 samples,
    // a cold key writes 2. Under global-ring retention (maxSamples=6)
    // the cold key would be preserved; under per-key retention the
    // hot key is capped at maxSamplesPerKey=3.
    let seq = 1n;
    for (let i = 0; i < 6; i++) {
        storage.save(seq++, mkSample('demo/hot', `hot-${i}`));
        if (i < 2) {
            storage.save(seq++, mkSample('demo/cold', `cold-${i}`));
        }
    }
    // Expected: 3 hot entries + 2 cold entries = 5 total (per-key cap
    // is 3, so hot samples 0-2 got evicted; hot 3,4,5 survive).
    const totalSize = storage.size();
    log(`  totalSize=${totalSize} keyCount=${storage.keyCount} (expect 5, 2)`);
    if (totalSize !== 5) throw new Error('PerKey: totalSize wrong');
    if (storage.keyCount !== 2) throw new Error('PerKey: keyCount wrong');

    const entries = await drain(storage.loadSince(0n));
    // The merged view should be monotonic by seq — every entry has
    // seq > previous.
    let prev = 0n;
    for (const e of entries) {
        if (e.seq <= prev) throw new Error(`PerKey: entries not seq-monotonic (${e.seq} <= ${prev})`);
        prev = e.seq;
    }
    log(`  merged entries seq-monotonic across keys (${entries.length} entries)`);
    return { pass: true };
}

async function scenarioPerKeyTtl() {
    log('--- scenario: PerKeyInMemoryReplayStorage + TTL ---');
    let now = 1_000_000;
    const clock = () => now;
    const storage = new PerKeyInMemoryReplayStorage({
        maxSamplesPerKey: 100,
        ttlMs: 200,
        now: clock,
    });
    storage.save(1n, mkSample('demo/a', 'a1'));
    storage.save(2n, mkSample('demo/b', 'b1'));
    now += 100;
    storage.save(3n, mkSample('demo/a', 'a2'));

    // Advance 150 more ms → a1/b1 are 250 ms old (>200 ttl); a2 is 150 ms.
    now += 150;
    const entries = await drain(storage.loadSince(0n));
    log(`  after age filter: ${entries.length} entries (expect 1 — only a2 fresh)`);
    if (entries.length !== 1) throw new Error(`PerKey+TTL: expected 1 got ${entries.length}`);
    if (entries[0].seq !== 3n) throw new Error(`PerKey+TTL: wrong entry surfaced`);
    return { pass: true };
}

async function main() {
    const ttl = await scenarioTtl();
    const perKey = await scenarioPerKey();
    const perKeyTtl = await scenarioPerKeyTtl();
    console.log(
        `replay-storage-variants-example OK: ttl=${ttl.pass} perKey=${perKey.pass} perKeyTtl=${perKeyTtl.pass}`,
    );
    return 0;
}

try {
    const rc = await main();
    process.exit(rc);
} catch (err) {
    console.error('replay-storage-variants-example FAIL:', err && err.stack ? err.stack : err);
    process.exit(1);
}
