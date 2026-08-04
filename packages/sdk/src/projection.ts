// Projection<T> — the SDK-owned reactive primitive from D-004.
//
// Maintains an in-memory value from a typed stream, exposes a
// synchronous `.value` accessor + a `subscribe(listener)` method
// whose contract is shaped exactly for React's useSyncExternalStore.
// Framework adapters wrap this into their idiom (React
// useSyncExternalStore, Vue customRef, Svelte Readable, Elena
// signal) — they never reimplement the stream-to-state transform.

/**
 * Read-only view over a value that changes as events arrive on an
 * underlying async iterable. See [D-004] in `docs/decisions.md`.
 *
 * Contract:
 * - `.value` is always safe to read synchronously. Its type is `T`;
 *   before the first update (or before `ready` resolves) it holds
 *   the caller's `initialValue`.
 * - `subscribe(listener)` returns an `unsubscribe` function. The
 *   listener is called (synchronously) after each successful update
 *   AND after a fault (so `.error` is safe to inspect from
 *   inside the callback). Multiple subscribers get the same events
 *   in the same order.
 * - `ready` resolves after the first update has been applied — or
 *   after the underlying stream ends without producing anything —
 *   or after a fault. Whichever happens first. Never rejects;
 *   check `.error` after `ready` to detect fault.
 * - `faulted` resolves ONCE, WITH the error value, if and only if
 *   the underlying stream throws. If the stream ends cleanly it
 *   stays pending forever — consumers who want to await either
 *   outcome should `Promise.race([faulted, ready])` and then
 *   inspect `.error` to disambiguate. Framework adapters that
 *   prefer a callback shape should pass `onError` to
 *   `createProjection` instead.
 * - `error` is `null` unless the stream faulted; once set, no
 *   further updates arrive.
 * - `dispose()` cancels the underlying iteration + releases
 *   subscribers. Idempotent.
 */
export interface Projection<T> {
    readonly value: T;
    readonly ready: Promise<void>;
    readonly faulted: Promise<unknown>;
    readonly error: unknown | null;
    subscribe(listener: () => void): () => void;
    dispose(): void;
}

/**
 * Build a `Projection<T>` from an async iterable of updates + a
 * reducer that folds each update into the current value.
 *
 * Generic over the update type `U` because a projection built from
 * `subscribePatches()` folds `PatchSet`s into the current DOM state
 * — the update type and the value type differ. For an
 * identity-reducer (`(_, next) => next`), pass `Projection<T, T>`
 * with `reduce = (_, next) => next`.
 */
export function createProjection<T, U>(opts: {
    initialValue: T;
    updates: AsyncIterable<U>;
    reduce: (current: T, update: U) => T;
    /**
     * Optional side effect fired after each successful reduce,
     * BEFORE subscribers are notified. Used by the DOM-patcher
     * specialisation to apply patches to a live subtree so
     * subscribers see the DOM already reflecting `.value`.
     */
    onUpdate?: (update: U, next: T) => void;
    /**
     * Optional side effect fired ONCE when the underlying stream
     * faults. Runs BEFORE subscribers are notified (so a
     * subscriber that reads `.error` sees it already set) and
     * BEFORE the `faulted` Promise resolves. Callback-shaped
     * counterpart to the `faulted` Promise; consumers pick
     * whichever fits their framework.
     *
     * The callback fires at most once per projection. Errors
     * thrown from the callback are caught and logged; they don't
     * propagate to subscribers.
     */
    onError?: (err: unknown) => void;
}): Projection<T> {
    let value = opts.initialValue;
    let err: unknown | null = null;
    let disposed = false;
    const listeners = new Set<() => void>();

    let readyResolve: () => void;
    const ready = new Promise<void>((r) => {
        readyResolve = r;
    });
    let hadFirstUpdate = false;

    let faultedResolve: (e: unknown) => void;
    const faulted = new Promise<unknown>((r) => {
        faultedResolve = r;
    });

    const notify = () => {
        for (const l of listeners) {
            try {
                l();
            } catch (e) {
                // eslint-disable-next-line no-console
                console.error("[Projection] subscriber threw:", e);
            }
        }
    };

    (async () => {
        try {
            for await (const update of opts.updates) {
                if (disposed) return;
                const next = opts.reduce(value, update);
                value = next;
                opts.onUpdate?.(update, next);
                if (!hadFirstUpdate) {
                    hadFirstUpdate = true;
                    readyResolve!();
                }
                notify();
            }
            // Stream ended without producing anything — still resolve
            // `ready` so callers awaiting it don't hang forever.
            if (!hadFirstUpdate) {
                hadFirstUpdate = true;
                readyResolve!();
            }
        } catch (e) {
            err = e;
            if (opts.onError) {
                try {
                    opts.onError(e);
                } catch (cbErr) {
                    // eslint-disable-next-line no-console
                    console.error("[Projection] onError callback threw:", cbErr);
                }
            }
            // Resolve `ready` on fault too — callers awaiting it
            // should check `.error` and proceed. (Consumers who
            // want the fault value directly should await `faulted`
            // or pass `onError` at construction time.)
            if (!hadFirstUpdate) {
                hadFirstUpdate = true;
                readyResolve!();
            }
            faultedResolve!(e);
            notify();
        }
    })();

    return {
        get value() {
            return value;
        },
        get error() {
            return err;
        },
        ready,
        faulted,
        subscribe(listener) {
            listeners.add(listener);
            return () => {
                listeners.delete(listener);
            };
        },
        dispose() {
            if (disposed) return;
            disposed = true;
            listeners.clear();
        },
    };
}
