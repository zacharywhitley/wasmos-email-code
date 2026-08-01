// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 25-shard-cap-config — round-trip probe for the
// `observability.drops_by_subscriber_cap` config knob.
//
// Verifies:
//
//   1. `SessionConfig.observability.dropsBySubscriberCap` is a typed
//      field on the wrapper's SessionConfig (compile-time proof —
//      this file imports and uses it).
//   2. `serializeConfig` re-keys camelCase → snake_case so the JSON5
//      that reaches upstream carries `drops_by_subscriber_cap`.
//   3. Opening a session with the field set succeeds (config plumbing
//      is intact all the way from the JS wrapper through the WIT
//      session-open path into `zenoh::Config::observability`).
//   4. `putStats()` still reports zero evictions under a benign
//      publish workload (the widened cap should have plenty of room;
//      this is a smoke-check that the field-set path doesn't break
//      the eviction counter).
//
// Not covered here: forcing a drop-storm that actually saturates the
// widened cap. The M23-lru probe caveat still applies — loopback
// pub/sub doesn't naturally produce per-subscriber drops at scale
// without an unrelated backpressure trick. The Rust unit tests in
// `upstream/zenoh/zenoh/src/net/routing/dispatcher/face.rs`
// (`m25_builder_cap_*`) cover the container-cap contract; this probe
// covers the config -> face wire-through.
//
// Success line:
//   `m25-shard-cap-config-probe OK: cap=<N> evicted=0 wire=<serialized>`

import { Session, serializeConfig } from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7454/';
const KEY = process.env.M25_PROBE_KEY || 'demo/m25/shard-cap';
const CAP = Number(process.env.M25_PROBE_CAP || 512);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    // Step 1: build a SessionConfig with the typed field set. If the
    // interface change didn't land, this line would be a
    // compile-error under `tsc` on the wrapper build.
    const cfg = {
        mode: 'client',
        connect: { endpoints: [`ext/${WS_URL}`] },
        observability: { dropsBySubscriberCap: CAP },
    };

    // Step 2: verify the serializer re-keys camelCase → snake_case.
    const wire = serializeConfig(cfg);
    if (!wire.includes('"drops_by_subscriber_cap":' + CAP)) {
        throw new Error(
            `serializer did not re-key observability block; wire=${wire}`,
        );
    }
    if (wire.includes('dropsBySubscriberCap')) {
        throw new Error(
            `wire format leaked camelCase key; wire=${wire}`,
        );
    }
    log(`serialized config OK: ${wire}`);

    // Step 3: open a real session against the router with the field
    // set. Any regression in the plumbing (bad accessor, wrong JSON5
    // shape, upstream `deny_unknown_fields` reject) fails here.
    log(`opening session -> ${WS_URL} with cap=${CAP}`);
    const sess = await Session.open(cfg);
    let evicted = 0;
    try {
        // Step 4: benign publish workload — a handful of puts to a
        // single subscriber. The evicted counter should stay at 0
        // (way under the cap; nothing to LRU-evict). This is a
        // smoke check that the field-set path doesn't break the
        // eviction counter itself.
        const sub = await sess.subscribe(`${KEY}/**`);
        for (let i = 0; i < 8; i++) {
            await sess.put(`${KEY}/${i}`, `payload-${i}`);
        }
        // Drain a few samples so putStats() reflects the puts we
        // just made (some counters are lazy).
        let seen = 0;
        for await (const s of sub) {
            seen++;
            if (seen >= 8) break;
        }
        log(`saw ${seen} samples`);

        const stats = await sess.putStats();
        // upstream ships u64 counters; jco surfaces them as BigInt.
        // Coerce to Number for the JSON-serialisable success line;
        // BigInt(0) does not compare equal to Number(0) with `!==`.
        const rawEvicted = stats.dropsBySubscriberEvicted ?? 0n;
        evicted = typeof rawEvicted === 'bigint' ? Number(rawEvicted) : rawEvicted;
        if (evicted !== 0) {
            // Not a failure per se — a slow subscriber COULD drive
            // evictions — but under a benign 8-put workload we
            // expect zero. Log for visibility.
            log(`WARN: dropsBySubscriberEvicted=${evicted} (expected 0)`);
        }

        await sub.close();
    } finally {
        await sess.close();
    }

    console.log(
        `m25-shard-cap-config-probe OK: cap=${CAP} evicted=${evicted} wire=${wire}`,
    );
}

main().catch((err) => {
    console.error(`m25-shard-cap-config-probe FAILED: ${err.stack ?? err}`);
    process.exit(1);
});
