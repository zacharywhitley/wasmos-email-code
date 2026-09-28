// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 60 — Querier: Publisher's read-side analog. A querier
// caches the resolved key + query defaults (target, consolidation,
// timeout) so repeat gets on the same key skip per-call resolve.

import type { RawQuerier } from './raw.js';
import type { SessionGate } from './session.js';
import { MatchingListener } from './matching-listener.js';
import { ReplyStream } from './reply-stream.js';
import { wrapAsync, wrapSessionError } from './errors.js';

const NOOP_GATE: SessionGate = {
    async runGuarded<T>(_label: string, fn: () => Promise<T>): Promise<T> {
        return fn();
    },
};

/**
 * A live Zenoh querier. `get(payload?)` issues a query with the
 * configured defaults. Undeclare via `undeclare()` or drop.
 */
export class Querier {
    private raw: RawQuerier;
    private gate: SessionGate;
    private undeclared = false;

    constructor(raw: RawQuerier, gate: SessionGate = NOOP_GATE) {
        this.raw = raw;
        this.gate = gate;
    }

    /** Milestone 62 — this querier's key expression. */
    keyExpr(): string {
        if (this.undeclared || typeof this.raw.keyExpr !== 'function') return '';
        return this.raw.keyExpr();
    }

    /** Milestone 62 — this querier's EntityGlobalId as "zid/eid". */
    id(): string {
        if (this.undeclared || typeof this.raw.id !== 'function') return '';
        return this.raw.id();
    }

    async get(payload?: Uint8Array | string): Promise<ReplyStream> {
        if (this.undeclared) {
            throw wrapSessionError(new Error('Querier already undeclared'));
        }
        const bytes = payload === undefined
            ? undefined
            : typeof payload === 'string'
                ? new TextEncoder().encode(payload)
                : payload;
        const rawStream = await this.gate.runGuarded('querier.get', async () =>
            wrapAsync(async () => await this.raw.get(bytes)),
        );
        return new ReplyStream(rawStream);
    }

    async matchingStatus(): Promise<boolean> {
        if (this.undeclared) {
            throw wrapSessionError(new Error('Querier already undeclared'));
        }
        return this.gate.runGuarded('querier.matchingStatus', async () =>
            wrapAsync(async () => await this.raw.matchingStatus()),
        );
    }

    /**
     * Milestone 67 — declare a matching-listener on this querier.
     */
    async declareMatchingListener(): Promise<MatchingListener> {
        if (this.undeclared) {
            throw wrapSessionError(new Error('Querier already undeclared'));
        }
        if (typeof this.raw.declareMatchingListener !== 'function') {
            throw new Error(
                'querier.declareMatchingListener unavailable — wasm baseline predates M67.',
            );
        }
        const raw = await this.gate.runGuarded('querier.declareMatchingListener', async () =>
            wrapAsync(async () => await this.raw.declareMatchingListener!()),
        );
        return new MatchingListener(raw);
    }

    async undeclare(): Promise<void> {
        if (this.undeclared) return;
        this.undeclared = true;
        return wrapAsync(async () => await this.raw.undeclare());
    }
}
