// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Error taxonomy. The raw jco surface throws JS objects whose shape is
// `{ tag: '...', val?: '...' }` (WIT-variant transport). We wrap those
// into idiomatic `Error` subclasses so consumers can `catch (e) { if
// (e instanceof ZenohSessionError) ... }` and read `.tag` + `.message`
// like any other JS error — no need to `try { ... } catch (raw) {
// switch (raw.tag) { ... } }`.
//
// Mirrors the `session-error` variant in wit/session.wit §H.

export type SessionErrorTag =
    | 'config-parse'
    | 'connect-failed'
    | 'already-closed'
    | 'invalid-key-expr'
    | 'close-ack-timeout'
    | 'put-ack-timeout'
    | 'put-ack-timeout-final'
    | 'other';

/** Errors reported by any session-level operation. */
export class ZenohSessionError extends Error {
    /** The WIT variant tag. Use for programmatic branching. */
    readonly tag: SessionErrorTag;
    /** The raw jco-side error object, if you need to inspect fields. */
    readonly raw: unknown;

    constructor(tag: SessionErrorTag, message: string, raw: unknown) {
        super(message);
        this.name = 'ZenohSessionError';
        this.tag = tag;
        this.raw = raw;
    }
}

/**
 * Wrap a raw jco-thrown value in a `ZenohSessionError`. Handles both
 * shape variants: `{ tag: '...', val?: '...' }` (WIT variant) and
 * plain `Error` instances (which occasionally surface from the
 * host-impl side).
 */
export function wrapSessionError(raw: unknown): ZenohSessionError {
    if (raw instanceof ZenohSessionError) {
        return raw;
    }
    if (raw && typeof raw === 'object' && 'tag' in raw) {
        const tag = (raw as { tag: string }).tag;
        const val = (raw as { val?: string }).val;
        const message = val ? `${tag}: ${val}` : tag;
        // Validate the tag against the known set. Unknown tags fall
        // through to 'other' so a future WIT extension doesn't crash
        // callers.
        const known: SessionErrorTag[] = [
            'config-parse',
            'connect-failed',
            'already-closed',
            'invalid-key-expr',
            'close-ack-timeout',
            'put-ack-timeout',
            'put-ack-timeout-final',
            'other',
        ];
        const knownTag = (known as string[]).includes(tag)
            ? (tag as SessionErrorTag)
            : 'other';
        return new ZenohSessionError(knownTag, message, raw);
    }
    if (raw instanceof Error) {
        return new ZenohSessionError('other', raw.message, raw);
    }
    return new ZenohSessionError('other', String(raw), raw);
}

/**
 * Convenience: run an async op and wrap thrown errors as
 * `ZenohSessionError`. Preserves the original as `.raw`.
 */
export async function wrapAsync<T>(op: () => Promise<T> | T): Promise<T> {
    try {
        return await op();
    } catch (e) {
        throw wrapSessionError(e);
    }
}
