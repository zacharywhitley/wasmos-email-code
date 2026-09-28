// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. Info / identity / clock methods on
// `Session`: info + zid + newTimestamp + getConfig. Extracted from
// the historical `session.ts` so the class shell stays under 1000
// lines. `updateConfig` lives with the put family in
// `session-put.ts` because it shares the warn-once fallback
// pattern with the other config-adjacent methods.

import { wrapAsync } from './errors.js';
import type { Session } from './session.js';
import type { SessionInfo, Timestamp } from './session-types.js';
import { getState } from './session-internal.js';
import { guardOpenState } from './session-helpers.js';

/** @internal — see `Session.info`. */
export async function infoImpl(sess: Session): Promise<SessionInfo> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.info !== 'function') {
        throw new Error(
            'session.info unavailable — the loaded wasm baseline predates M48. ' +
            'Rebuild the runtime via crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh.',
        );
    }
    return sess.runGuarded('session.info', async () =>
        wrapAsync(async () => await sess.raw.info!()),
    );
}

/** @internal — see `Session.zid`. */
export async function zidImpl(sess: Session): Promise<string> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.zid !== 'function') {
        throw new Error('session.zid unavailable — wasm baseline predates M59.');
    }
    return sess.runGuarded('session.zid', async () =>
        wrapAsync(async () => await sess.raw.zid!()),
    );
}

/** @internal — see `Session.getConfig`. */
export async function getConfigImpl(sess: Session, key = ''): Promise<string> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.getConfig !== 'function') {
        throw new Error('session.getConfig unavailable — wasm baseline predates M61.');
    }
    return sess.runGuarded(`session.getConfig(${key || '<root>'})`, async () =>
        wrapAsync(async () => await sess.raw.getConfig!(key)),
    );
}

/** @internal — see `Session.newTimestamp`. */
export async function newTimestampImpl(sess: Session): Promise<Timestamp> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.newTimestamp !== 'function') {
        throw new Error(
            'session.newTimestamp unavailable — wasm baseline predates M53.',
        );
    }
    return sess.runGuarded('session.newTimestamp', async () =>
        wrapAsync(async () => await sess.raw.newTimestamp!()),
    );
}
