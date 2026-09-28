// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. Liveliness methods on `Session`:
// livelinessDeclareToken + livelinessDeclareSubscriber +
// livelinessGet. Extracted from the historical `session.ts` so the
// class shell stays under 1000 lines.

import { wrapAsync } from './errors.js';
import { LivelinessToken } from './liveliness.js';
import { Subscription } from './subscription.js';
import { ReplyStream } from './reply-stream.js';
import type { Session } from './session.js';
import { getState } from './session-internal.js';
import { guardOpenState } from './session-helpers.js';

/** @internal — see `Session.livelinessDeclareToken`. */
export async function livelinessDeclareTokenImpl(sess: Session, keyExpr: string): Promise<LivelinessToken> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.livelinessDeclareToken !== 'function') {
        throw new Error(
            'liveliness unavailable — the loaded wasm baseline predates M50. ' +
            'Rebuild the runtime via crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh.',
        );
    }
    const rawT = await sess.runGuarded(
        `session.livelinessDeclareToken(${keyExpr})`,
        async () => wrapAsync(async () => await sess.raw.livelinessDeclareToken!(keyExpr)),
    );
    return new LivelinessToken(rawT);
}

/** @internal — see `Session.livelinessDeclareSubscriber`. */
export async function livelinessDeclareSubscriberImpl(sess: Session, keyExpr: string): Promise<Subscription> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.livelinessDeclareSubscriber !== 'function') {
        throw new Error(
            'liveliness unavailable — the loaded wasm baseline predates M50. ' +
            'Rebuild the runtime via crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh.',
        );
    }
    const rawSub = await sess.runGuarded(
        `session.livelinessDeclareSubscriber(${keyExpr})`,
        async () => wrapAsync(async () => await sess.raw.livelinessDeclareSubscriber!(keyExpr)),
    );
    return new Subscription(rawSub, undefined, sess);
}

/** @internal — see `Session.livelinessGet`. */
export async function livelinessGetImpl(sess: Session, keyExpr: string, timeoutMs?: bigint): Promise<ReplyStream> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.livelinessGet !== 'function') {
        throw new Error(
            'liveliness unavailable — the loaded wasm baseline predates M50. ' +
            'Rebuild the runtime via crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh.',
        );
    }
    const rawStream = await sess.runGuarded(
        `session.livelinessGet(${keyExpr})`,
        async () => wrapAsync(async () => await sess.raw.livelinessGet!(keyExpr, timeoutMs)),
    );
    return new ReplyStream(rawStream, undefined, sess);
}
