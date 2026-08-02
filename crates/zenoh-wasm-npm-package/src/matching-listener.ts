// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 67 — MatchingListener wrapper. Poll-based over the raw
// jco resource; async-iterable convenience matches Subscription
// shape. Each yielded value is `true` (has matching subscribers /
// queryables) or `false` (transitioned to unmatched).

import type { RawMatchingListener } from './raw.js';
import { wrapAsync, wrapSessionError } from './errors.js';

const DEFAULT_POLL_INTERVAL_MS = 5;

export class MatchingListener implements AsyncIterable<boolean> {
    private raw: RawMatchingListener;
    private undeclared = false;
    private pollIntervalMs: number;

    constructor(raw: RawMatchingListener, opts?: { pollIntervalMs?: number }) {
        this.raw = raw;
        this.pollIntervalMs = opts?.pollIntervalMs ?? DEFAULT_POLL_INTERVAL_MS;
    }

    async nextStatus(): Promise<boolean | undefined> {
        if (this.undeclared) return undefined;
        return this.raw.nextStatus();
    }

    async undeclare(): Promise<void> {
        if (this.undeclared) return;
        this.undeclared = true;
        return wrapAsync(async () => await this.raw.undeclare());
    }

    async *[Symbol.asyncIterator](): AsyncIterator<boolean> {
        while (!this.undeclared) {
            const status = this.raw.nextStatus();
            if (status !== undefined) {
                yield status;
            } else {
                await new Promise((resolve) => setTimeout(resolve, this.pollIntervalMs));
            }
        }
    }
}
