// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. Declaration methods on `Session`:
// subscribe + declareQueryable + declarePublisher + declareQuerier
// + declareKeyexpr. Extracted from the historical `session.ts` so
// the class shell stays under 1000 lines.

import { wrapAsync } from './errors.js';
import { Subscription, type SubscriptionOptions } from './subscription.js';
import { Publisher } from './publisher.js';
import { Querier } from './querier.js';
import { Queryable, type QueryableOptions } from './queryable.js';
import type { Session } from './session.js';
import type { CongestionControl, SubscriptionInternal } from './session-types.js';
import type { QueryConsolidation } from './config.js';
import { getState } from './session-internal.js';
import { congestionToRaw, guardOpenState } from './session-helpers.js';

/** @internal — see `Session.subscribe`. */
export async function subscribeImpl(
    sess: Session,
    keyExpr: string,
    opts?: SubscriptionOptions & {
        allowedOrigin?: import('./raw.js').RawLocality;
    },
): Promise<Subscription> {
    const st = getState(sess);
    guardOpenState(st.state);
    const rawSub = await (opts?.allowedOrigin !== undefined
        ? (() => {
            if (typeof sess.raw.subscribeWithOptions !== 'function') {
                throw new Error(
                    'session.subscribe(options) unavailable — wasm baseline predates M56.',
                );
            }
            return sess.runGuarded(
                `session.subscribe(${keyExpr}) [with-options]`,
                async () => wrapAsync(async () => await sess.raw.subscribeWithOptions!(
                    keyExpr, opts.allowedOrigin,
                )),
            );
        })()
        : sess.runGuarded(
            `session.subscribe(${keyExpr})`,
            async () => wrapAsync(async () => await sess.raw.subscribe(keyExpr)),
        )
    );
    const sub = new Subscription(rawSub, opts, sess);
    // Remember key-expr + options for post-reconnect re-declare.
    (sub as unknown as SubscriptionInternal).__keyExpr = keyExpr;
    (sub as unknown as SubscriptionInternal).__opts = opts;
    st.subscriptions.add(sub);
    return sub;
}

/** @internal — see `Session.declareQueryable`. */
export async function declareQueryableImpl(
    sess: Session,
    keyExpr: string,
    opts?: QueryableOptions & {
        complete?: boolean;
        allowedOrigin?: import('./raw.js').RawLocality;
    },
): Promise<Queryable> {
    guardOpenState(getState(sess).state);
    const rawQ = await (opts?.complete !== undefined || opts?.allowedOrigin !== undefined
        ? (() => {
            if (typeof sess.raw.declareQueryableWithOptions !== 'function') {
                throw new Error(
                    'session.declareQueryable(options) unavailable — wasm baseline predates M56.',
                );
            }
            return sess.runGuarded(
                `session.declareQueryable(${keyExpr}) [with-options]`,
                async () => wrapAsync(async () => await sess.raw.declareQueryableWithOptions!(
                    keyExpr, opts.complete, opts.allowedOrigin,
                )),
            );
        })()
        : sess.runGuarded(
            `session.declareQueryable(${keyExpr})`,
            async () => wrapAsync(async () => await sess.raw.declareQueryable(keyExpr)),
        )
    );
    return new Queryable(rawQ, opts, sess);
}

/** @internal — see `Session.declareQuerier`. */
export async function declareQuerierImpl(
    sess: Session,
    keyExpr: string,
    options?: {
        target?: import('./raw.js').RawQueryTarget;
        consolidation?: QueryConsolidation;
        timeoutMs?: bigint;
        congestionControl?: CongestionControl;
        priority?: import('./raw.js').RawPriority;
        express?: boolean;
        allowedDestination?: import('./raw.js').RawLocality;
    },
): Promise<Querier> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.declareQuerier !== 'function') {
        throw new Error('session.declareQuerier unavailable — wasm baseline predates M60.');
    }
    const rawCons = options?.consolidation !== undefined
        ? { mode: options.consolidation }
        : undefined;
    const rawCc = options?.congestionControl !== undefined
        ? congestionToRaw(options.congestionControl)
        : undefined;
    const rawQ = await sess.runGuarded(
        `session.declareQuerier(${keyExpr})`,
        async () => wrapAsync(async () => await sess.raw.declareQuerier!(
            keyExpr, options?.target, rawCons, options?.timeoutMs,
            rawCc, options?.priority, options?.express, options?.allowedDestination,
        )),
    );
    return new Querier(rawQ, sess);
}

/** @internal — see `Session.declarePublisher`. */
export async function declarePublisherImpl(
    sess: Session,
    keyExpr: string,
    options?: {
        congestionControl?: CongestionControl;
        priority?: import('./raw.js').RawPriority;
        reliability?: import('./raw.js').RawReliability;
        express?: boolean;
        encoding?: string;
        allowedDestination?: import('./raw.js').RawLocality;
    },
): Promise<Publisher> {
    guardOpenState(getState(sess).state);
    // Route through the M51 with-options variant when any option
    // is set, otherwise fall back to plain M44 declare-publisher.
    if (options && (options.congestionControl !== undefined
        || options.priority !== undefined
        || options.reliability !== undefined
        || options.express !== undefined
        || options.encoding !== undefined
        || options.allowedDestination !== undefined)) {
        if (typeof sess.raw.declarePublisherWithOptions !== 'function') {
            throw new Error(
                'declarePublisher(options) unavailable — wasm baseline predates M51.',
            );
        }
        const rawCc = options.congestionControl !== undefined
            ? congestionToRaw(options.congestionControl)
            : undefined;
        const rawP = await sess.runGuarded(
            `session.declarePublisher(${keyExpr}) [with-options]`,
            async () => wrapAsync(async () => await sess.raw.declarePublisherWithOptions!(
                keyExpr, rawCc, options.priority, options.reliability,
                options.express, options.encoding, options.allowedDestination,
            )),
        );
        return new Publisher(rawP, sess);
    }
    if (typeof sess.raw.declarePublisher !== 'function') {
        throw new Error(
            'declarePublisher unavailable — the loaded wasm baseline predates M44. ' +
            'Rebuild the runtime via crates/zenoh-wasm-npm-package/scripts/regen-runtime.sh.',
        );
    }
    const rawP = await sess.runGuarded(
        `session.declarePublisher(${keyExpr})`,
        async () => wrapAsync(async () => await sess.raw.declarePublisher!(keyExpr)),
    );
    return new Publisher(rawP, sess);
}

/** @internal — see `Session.declareKeyexpr`. */
export async function declareKeyexprImpl(sess: Session, keyExpr: string): Promise<string> {
    guardOpenState(getState(sess).state);
    if (typeof sess.raw.declareKeyexpr !== 'function') {
        throw new Error('session.declareKeyexpr unavailable — wasm baseline predates M59.');
    }
    return sess.runGuarded(`session.declareKeyexpr(${keyExpr})`, async () =>
        wrapAsync(async () => await sess.raw.declareKeyexpr!(keyExpr)),
    );
}
