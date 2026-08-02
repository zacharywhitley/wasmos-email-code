// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 50 — LivelinessToken wrapper. Token lifetime signals the
// session's aliveness on the key expression; dropping it (or calling
// undeclare) publishes a Delete sample to liveliness subscribers.

import type { RawLivelinessToken } from './raw.js';
import { wrapAsync, wrapSessionError } from './errors.js';

/**
 * A live Zenoh liveliness token. `undeclare()` is idempotent;
 * dropping without calling `undeclare()` also undeclares (via
 * upstream's `LivelinessToken::Drop`), but explicit undeclare is
 * preferred so the caller sees completion.
 */
export class LivelinessToken {
    private raw: RawLivelinessToken;
    private undeclared = false;

    /** @internal — call `Session.livelinessDeclareToken(...)` instead. */
    constructor(raw: RawLivelinessToken) {
        this.raw = raw;
    }

    async undeclare(): Promise<void> {
        if (this.undeclared) return;
        this.undeclared = true;
        return wrapAsync(async () => await this.raw.undeclare());
    }
}
