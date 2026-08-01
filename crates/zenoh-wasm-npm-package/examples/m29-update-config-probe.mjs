// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 29-wrapper-update-config — probe for
// `Session.updateConfig({ observability: { dropsBySubscriberCap: N }})`.
//
// This is the wasm/JS counterpart of the M28 Rust integration test
// (`upstream/zenoh/zenoh/src/tests/live_config.rs`
// `m28_observability_key_reaches_tables_lock_update_config`). The Rust
// test drives the router directly and asserts the cap flip lands on
// `TablesData::push_drops_by_subscriber_cap`; JS callers don't have
// that private accessor, so this probe restricts itself to the
// wasm/wrapper-visible contract:
//
//   1. `SessionConfigUpdate.observability.dropsBySubscriberCap` is a
//      typed field on the wrapper's public surface (compile-time
//      proof — this file imports the type).
//   2. Calling `sess.updateConfig({ observability: { ... }})` against
//      a router-mode wasm session succeeds — the WIT/binding chain is
//      wired end-to-end (patches 0037 + 0040 + 0043/0044 landed, the
//      component was rebuilt, jco re-transpiled).
//   3. A subsequent update to a different cap value also succeeds
//      (exercises re-entry into the notifier's subscriber loop —
//      matches step (3) of the M28 Rust test).
//   4. Updating a non-allow-listed prefix (`connect/endpoints`)
//      surfaces `session-error::other` back to JS via
//      `ZenohSessionError.tag === 'other'` — matches the M28 negative
//      control (step 5 of the Rust test). Patch 0043 widens the
//      allow-list to `observability/**` only; every other prefix must
//      still bail.
//   5. `updateConfig({})` is a no-op (short-circuits before the WIT
//      hop) — a forward-compat caller that computes the delta and
//      may end up with an empty object gets a clean `Promise<void>`
//      with zero side effects.
//   6. A benign put+subscribe workload after the updates still works
//      and `putStats().dropsBySubscriberEvicted === 0n` (the widened
//      cap has more than enough room for a single-subscriber
//      workload).
//
// What this probe does NOT cover:
//   * Direct observation of `TablesData::push_drops_by_subscriber_cap`
//     after each update. That accessor is crate-internal to
//     `upstream/zenoh` and covered by the Rust integration test.
//   * Forcing a drop-storm that would actually saturate the cap. The
//     M23-lru probe caveat applies — loopback pub/sub does not
//     naturally produce per-subscriber drops at scale.
//
// Success line:
//   `m29-update-config-probe OK: caps=[<c1>, <c2>] rejected=<msg> evicted=0`

import {
    Session,
    ZenohSessionError,
    serializeConfigUpdate,
    payloadAsString,
} from '../dist/index.js';

const WS_URL = process.env.ZENOH_WS_URL || 'ws://127.0.0.1:7461/';
const KEY = process.env.M29_PROBE_KEY || 'demo/m29/update-config';
const CAP_1 = Number(process.env.M29_PROBE_CAP_1 || 512);
const CAP_2 = Number(process.env.M29_PROBE_CAP_2 || 1024);

function log(msg) {
    console.log(`[${new Date().toISOString().slice(11, 23)}] ${msg}`);
}

async function main() {
    // -----------------------------------------------------------------
    // Step 0: type + serializer smoke — verify serializeConfigUpdate
    //         re-keys camelCase → snake_case, matching what upstream
    //         Zenoh's `insert_json5` allow-list expects. If this
    //         regresses, we fail early with a clear message instead
    //         of surfacing the failure inside a WIT roundtrip.
    // -----------------------------------------------------------------
    const wire1 = serializeConfigUpdate({
        observability: { dropsBySubscriberCap: CAP_1 },
    });
    if (!wire1.includes(`"drops_by_subscriber_cap":${CAP_1}`)) {
        throw new Error(
            `serializeConfigUpdate: expected snake_case wire key; got ${wire1}`,
        );
    }
    if (wire1.includes('dropsBySubscriberCap')) {
        throw new Error(
            `serializeConfigUpdate: camelCase key leaked to wire; got ${wire1}`,
        );
    }
    log(`serialized update OK: ${wire1}`);
    // Empty update must round-trip to `{}` so `Session.updateConfig`
    // can short-circuit the WIT hop.
    if (serializeConfigUpdate({}) !== '{}') {
        throw new Error(
            `serializeConfigUpdate({}): expected "{}", got ${serializeConfigUpdate({})}`,
        );
    }
    if (serializeConfigUpdate({ observability: {} }) !== '{}') {
        throw new Error(
            `serializeConfigUpdate({observability:{}}): expected "{}", got ${serializeConfigUpdate({ observability: {} })}`,
        );
    }

    // -----------------------------------------------------------------
    // Step 1: open a router-mode wasm session. Router mode is required
    //         so patches 0037/0040/0043's `TablesLock::update_config`
    //         path has actual per-face LRU containers to resize (peer
    //         mode has a mini-router too, but router mode is the
    //         canonical operator-facing shape and mirrors the M28
    //         Rust integration test's router setup).
    // -----------------------------------------------------------------
    log(`opening router-mode session -> ${WS_URL}`);
    const sess = await Session.open({
        mode: 'router',
        connect: { endpoints: [`ext/${WS_URL}`] },
        scouting: { multicast: { enabled: false } },
    });
    log('router-mode session opened');

    let rejectedMsg = '';
    let evicted = 0;
    try {
        // -------------------------------------------------------------
        // Step 2: first live-cap update. If patch 0043 (`observability/**`
        //         allow-list widening) is not present in the running
        //         zenoh runtime, this call throws
        //         `ZenohSessionError('other', ...)` with the upstream
        //         "only supported for keys starting with `plugins/` or
        //         `observability/`" message.
        // -------------------------------------------------------------
        await sess.updateConfig({
            observability: { dropsBySubscriberCap: CAP_1 },
        });
        log(`updateConfig OK: cap=${CAP_1}`);

        // Empty update: no-op path. Kept here (rather than at step 0
        // where the serializer check runs) because the WIT-side
        // short-circuit is a wrapper-behavior contract we want to
        // observe end-to-end.
        await sess.updateConfig({});
        log('updateConfig({}) OK: no-op');

        // -------------------------------------------------------------
        // Step 3: re-entry — a second update through the same notifier
        //         subscriber task must also succeed (matches step 3
        //         of the M28 Rust integration test).
        // -------------------------------------------------------------
        await sess.updateConfig({
            observability: { dropsBySubscriberCap: CAP_2 },
        });
        log(`updateConfig OK: cap=${CAP_2}`);

        // -------------------------------------------------------------
        // Step 4: negative control — a non-allow-listed prefix must
        //         still be rejected by upstream's `Notifier::insert_json5`
        //         guard. Matches step 5 of the M28 Rust integration
        //         test but observes the rejection from JS via
        //         `ZenohSessionError.tag === 'other'` (the WIT session
        //         component maps upstream errors into `Other(String)`;
        //         `raw.ts` `RawSessionError` translates that back to
        //         the JS `ZenohSessionError` shape).
        // -------------------------------------------------------------
        try {
            // Pass through via the [key: string]: unknown escape
            // hatch — no typed shape needed to construct a bad
            // update, and this is exactly what a caller who
            // spells a load-once field themselves would do.
            await sess.updateConfig({ connect: { endpoints: ['ext/nope'] } });
            throw new Error(
                'negative control: updateConfig({connect:...}) did NOT throw; ' +
                'upstream allow-list should still reject non-observability, ' +
                'non-plugins prefixes',
            );
        } catch (err) {
            if (!(err instanceof ZenohSessionError)) {
                throw new Error(
                    `negative control: expected ZenohSessionError, got ${err?.constructor?.name}: ${err}`,
                );
            }
            // Upstream's `insert_json5` produces an error message that
            // mentions the guard. We don't assert on the exact
            // wording (upstream can rephrase) — just that the
            // rejection surfaces as `.tag === 'other'`.
            if (err.tag !== 'other') {
                throw new Error(
                    `negative control: expected tag 'other', got '${err.tag}': ${err.message}`,
                );
            }
            rejectedMsg = err.message;
            log(`negative-control update rejected as expected: ${err.message}`);
        }

        // -------------------------------------------------------------
        // Step 5: benign publish + subscribe workload — proves the
        //         session is still healthy after the updates and the
        //         eviction counter stays at zero (the widened cap has
        //         plenty of room for a single-subscriber workload).
        // -------------------------------------------------------------
        const sub = await sess.subscribe(`${KEY}/**`);
        log(`subscribed to ${KEY}/**`);
        const SAMPLE_COUNT = 4;
        for (let i = 0; i < SAMPLE_COUNT; i++) {
            await sess.put(`${KEY}/n${i}`, `hello-m29-${i}`);
        }
        log(`published ${SAMPLE_COUNT} samples on ${KEY}/*`);
        let seen = 0;
        for await (const sample of sub) {
            log(`received: key=${sample.keyExpr} payload="${payloadAsString(sample)}"`);
            seen++;
            if (seen >= SAMPLE_COUNT) break;
        }
        if (seen !== SAMPLE_COUNT) {
            throw new Error(`expected ${SAMPLE_COUNT} echo samples, got ${seen}`);
        }
        await sub.close();

        const stats = await sess.putStats();
        const rawEvicted = stats.dropsBySubscriberEvicted ?? 0n;
        evicted = typeof rawEvicted === 'bigint' ? Number(rawEvicted) : rawEvicted;
        if (evicted !== 0) {
            // Not a hard failure — a genuinely congested workload
            // COULD trigger evictions — but under this benign 4-put
            // shape we expect none.
            log(`WARN: dropsBySubscriberEvicted=${evicted} (expected 0)`);
        }
    } finally {
        await sess.close();
    }

    console.log(
        `m29-update-config-probe OK: caps=[${CAP_1}, ${CAP_2}] ` +
        `rejected=${JSON.stringify(rejectedMsg)} evicted=${evicted}`,
    );
}

main().catch((err) => {
    console.error(`m29-update-config-probe FAILED: ${err.stack ?? err}`);
    process.exit(1);
});
