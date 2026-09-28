// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. Query methods on `Session`: get +
// getWithOptions. Extracted from the historical `session.ts` so
// the class shell stays under 1000 lines.

import { wrapAsync } from './errors.js';
import { ReplyStream, type ReplyStreamOptions } from './reply-stream.js';
import type { Session } from './session.js';
import type { CongestionControl } from './session-types.js';
import type { QueryConsolidation } from './config.js';
import { getState } from './session-internal.js';
import { congestionToRaw, guardOpenState } from './session-helpers.js';

/** @internal — see `Session.get`. */
export async function getImpl(
    sess: Session,
    selector: string,
    payload?: Uint8Array | string,
    options?: {
        consolidation?: QueryConsolidation;
    } & ReplyStreamOptions,
): Promise<ReplyStream> {
    guardOpenState(getState(sess).state);
    const payloadBytes = payload === undefined
        ? undefined
        : typeof payload === 'string'
            ? new TextEncoder().encode(payload)
            : payload;
    const mode = options?.consolidation ?? 'auto';
    const rawStream = await sess.runGuarded(
        `session.get(${selector})`,
        async () => wrapAsync(async () => await sess.raw.get(selector, payloadBytes, { mode })),
    );
    const streamOpts: ReplyStreamOptions = {};
    if (options?.pollIntervalMs !== undefined) {
        streamOpts.pollIntervalMs = options.pollIntervalMs;
    }
    return new ReplyStream(rawStream, streamOpts, sess);
}

/** @internal — see `Session.getWithOptions`. */
export async function getWithOptionsImpl(
    sess: Session,
    selector: string,
    payload?: Uint8Array | string,
    options?: {
        consolidation?: QueryConsolidation;
        target?: import('./raw.js').RawQueryTarget;
        timeoutMs?: bigint;
        attachment?: Uint8Array;
        priority?: import('./raw.js').RawPriority;
        congestionControl?: CongestionControl;
        express?: boolean;
        encoding?: string;
        allowedDestination?: import('./raw.js').RawLocality;
    } & ReplyStreamOptions,
): Promise<ReplyStream> {
    guardOpenState(getState(sess).state);
    const payloadBytes = payload === undefined
        ? undefined
        : typeof payload === 'string'
            ? new TextEncoder().encode(payload)
            : payload;
    const mode = options?.consolidation ?? 'auto';
    if (typeof sess.raw.getWithOptions !== 'function') {
        throw new Error(
            'session.getWithOptions unavailable — the loaded wasm baseline predates M49. ' +
            'Rebuild the runtime via crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh.',
        );
    }
    const rawCc = options?.congestionControl !== undefined
        ? congestionToRaw(options.congestionControl)
        : undefined;
    const rawFn = sess.raw.getWithOptions.bind(sess.raw);
    const rawStream = await sess.runGuarded(
        `session.getWithOptions(${selector})`,
        async () => wrapAsync(async () => await rawFn(
            selector,
            payloadBytes,
            { mode },
            options?.target,
            options?.timeoutMs,
            options?.attachment,
            options?.priority,
            rawCc,
            options?.express,
            options?.encoding,
            options?.allowedDestination,
        )),
    );
    return new ReplyStream(rawStream, options, sess);
}
