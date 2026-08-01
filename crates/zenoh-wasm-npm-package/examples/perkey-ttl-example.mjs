// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 21 — PerKeyInMemoryReplayStorage + TTL eviction demo.
//
// Exercises the two M21 storage additions in isolation (no zenohd
// required; the samples are fabricated directly into the storage
// so this asserts storage semantics, not wire behaviour):
//
//   * `InMemoryReplayStorage({ maxSamples, ttlMs })` — global ring
//     with wall-clock age-based eviction.
//   * `PerKeyInMemoryReplayStorage({ maxSamplesPerKey, ttlMs })` —
//     per-key retention so a high-rate key does not evict lower-rate
//     keys, plus the same TTL semantics.
//
// The example uses a fake clock so the assertion is deterministic
// regardless of the wall-clock at run time.
//
// Success line (checked by scripts/m21-wrapper-polish-e2e.sh):
//   `perkey-ttl-example OK: ttl=<n> perKey=<m> perKeyTtl=<k>`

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
    // Global ring with a 500ms TTL. Advance the fake clock past the
    // TTL and observe that reads no longer surface the stale samples,
    // and that a subsequent write reclaims the ring.
    log('--- scenario A: InMemoryReplayStorage + ttlMs ---');
    let now = 1_000_000;
    const clock = () => now;
    const storage = new InMemoryReplayStorage({
        maxSamples: 100,
        ttlMs: 500,
        now: clock,
    });

    // Save 3 samples at t=0.
    storage.save(1n, mkSample('a/1', 'first'));
    storage.save(2n, mkSample('a/2', 'second'));
    storage.save(3n, mkSample('a/3', 'third'));
    const beforeExpiry = await drain(storage.loadSince(0n));
    if (beforeExpiry.length !== 3) {
        throw new Error(`ttl-A: expected 3 pre-expiry samples, got ${beforeExpiry.length}`);
    }

    // Fast-forward 600ms — all three are past the TTL.
    now += 600;
    const afterExpiry = await drain(storage.loadSince(0n));
    if (afterExpiry.length !== 0) {
        throw new Error(`ttl-A: expected 0 post-expiry samples, got ${afterExpiry.length}`);
    }

    // Write a fresh sample; the ring is trimmed to only new entries.
    storage.save(4n, mkSample('a/4', 'fresh'));
    if (storage.size() !== 1) {
        throw new Error(`ttl-A: expected size==1 after fresh save, got ${storage.size()}`);
    }
    const finalReads = await drain(storage.loadSince(0n));
    if (finalReads.length !== 1 || finalReads[0].seq !== 4n) {
        throw new Error(`ttl-A: expected [{seq:4n}], got ${JSON.stringify(finalReads.map((r) => r.seq.toString()))}`);
    }

    return finalReads.length;
}

async function scenarioPerKey() {
    // Per-key retention: two keys, one hot (many samples), one cold
    // (a couple of samples). The hot key must NOT evict the cold key.
    log('--- scenario B: PerKeyInMemoryReplayStorage retention ---');
    const storage = new PerKeyInMemoryReplayStorage({
        maxSamplesPerKey: 3,
    });

    // 5 hot writes + 2 cold writes. Cap is 3 per key.
    let seq = 1n;
    for (let i = 0; i < 5; i++) {
        storage.save(seq++, mkSample('hot', `h${i}`));
    }
    for (let i = 0; i < 2; i++) {
        storage.save(seq++, mkSample('cold', `c${i}`));
    }

    // Cold key should still hold both entries; hot key should hold
    // only the last 3.
    if (storage.size() !== 3 + 2) {
        throw new Error(`perKey-B: expected size==5, got ${storage.size()}`);
    }
    if (storage.keyCount !== 2) {
        throw new Error(`perKey-B: expected keyCount==2, got ${storage.keyCount}`);
    }
    const all = await drain(storage.loadSince(0n));
    const colds = all.filter((e) => e.sample.keyExpr === 'cold');
    const hots = all.filter((e) => e.sample.keyExpr === 'hot');
    if (colds.length !== 2) throw new Error(`perKey-B: expected 2 cold, got ${colds.length}`);
    if (hots.length !== 3) throw new Error(`perKey-B: expected 3 hot, got ${hots.length}`);

    // loadSince must yield in ascending seq order across keys.
    const seqs = all.map((e) => Number(e.seq));
    for (let i = 1; i < seqs.length; i++) {
        if (seqs[i] <= seqs[i - 1]) {
            throw new Error(`perKey-B: seq order violated at index ${i}: ${seqs.join(',')}`);
        }
    }
    return all.length;
}

async function scenarioPerKeyTtl() {
    // Per-key retention with TTL.
    log('--- scenario C: PerKeyInMemoryReplayStorage + ttlMs ---');
    let now = 5_000_000;
    const clock = () => now;
    const storage = new PerKeyInMemoryReplayStorage({
        maxSamplesPerKey: 5,
        ttlMs: 200,
        now: clock,
    });

    storage.save(1n, mkSample('feed/x', 'x1'));
    storage.save(2n, mkSample('feed/y', 'y1'));
    now += 300; // both entries stale
    storage.save(3n, mkSample('feed/x', 'x2'));

    // Only feed/x survives with seq=3; feed/y ring emptied on next
    // read (lazy TTL filter).
    const readAll = await drain(storage.loadSince(0n));
    if (readAll.length !== 1) {
        throw new Error(`perKeyTtl-C: expected 1 sample post-ttl, got ${readAll.length}`);
    }
    if (readAll[0].seq !== 3n || readAll[0].sample.keyExpr !== 'feed/x') {
        throw new Error(
            `perKeyTtl-C: expected feed/x seq=3, got ${readAll[0].sample.keyExpr} seq=${readAll[0].seq}`,
        );
    }
    return readAll.length;
}

async function main() {
    const ttl = await scenarioTtl();
    const perKey = await scenarioPerKey();
    const perKeyTtl = await scenarioPerKeyTtl();
    log(`perkey-ttl-example OK: ttl=${ttl} perKey=${perKey} perKeyTtl=${perKeyTtl}`);
}

main().catch((err) => {
    console.error(err);
    process.exit(1);
});
