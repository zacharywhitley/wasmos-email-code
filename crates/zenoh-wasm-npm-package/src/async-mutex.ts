// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// AsyncMutex — a tiny FIFO async mutex used by `Session` to serialize
// JSPI-suspending WIT export calls into the shared wasm instance.
//
// # Why this exists
//
// jco's `--async-mode jspi` transpile wraps async WIT exports in
// `WebAssembly.Suspending`. Two concurrently-outstanding suspending
// calls on the same wasm instance starve each other — neither can
// resume. The symptoms are silent: no exception, no timeout, just a
// hung Promise (see docs/milestone-9-demo-app.md §"friction 3" and
// docs/milestone-8-wrapper-catch-up.md §"retro/3").
//
// The M10-interim guard forces every raw wasm crossing through this
// mutex, giving a single-writer serial order for JSPI calls on a given
// Session. Uncontested acquire cost is one microtask hop (a
// Promise.resolve() await); contested acquire adds latency equal to
// the previous holder's call duration.
//
// # Design notes
//
// * Strict FIFO: the tail-chain guarantees callers acquire in the
//   order they called `runExclusive`. Zenoh consumers that mix
//   `session.get()` with a background `for await sub` see calls run
//   in call-issue order rather than in some racy runtime-scheduled
//   order.
// * `pending` counts every caller currently inside `runExclusive`
//   (the holder + all queued waiters). It is incremented BEFORE
//   `await prev`, so a caller can accurately tell whether it was
//   contested (`pending > 1` when it entered) even in the tight
//   "two microtasks in a row" race window.
// * `runExclusive` catches `fn`'s rejection just enough to release
//   the mutex, then rethrows; the mutex never leaks even if the
//   guarded call throws.

/**
 * Minimal FIFO async mutex. Not exported from `index.ts` — this is
 * an internal wrapper concern. Kept in its own file to make the
 * "only ~50 lines of primitive; correctness lives at call sites"
 * property visible at a glance.
 *
 * @internal
 */
export class AsyncMutex {
    /**
     * Chain-of-promises tail. Every `runExclusive` awaits the current
     * `tail` before entering, then replaces `tail` with a fresh
     * promise that resolves when it releases. Serial semantics fall
     * out of the chain automatically.
     */
    private tail: Promise<void> = Promise.resolve();
    /**
     * FIFO of labels for callers currently inside `runExclusive` —
     * the holder (at position 0) plus every queued waiter (positions
     * 1..N). Push at entry; shift when the caller becomes the holder;
     * kept until the caller releases so `currentLabel` returns the
     * true holder even under microtask races.
     *
     * Kept as a private label queue rather than a single
     * `_currentLabel` field because the diagnostic hook needs to
     * report "what am I waiting behind" at enqueue time — which is
     * the label of the previous entry in this queue, NOT what happens
     * to be running when microtasks land.
     */
    private labels: string[] = [];

    /** Number of pending waiters (holder not counted). */
    get waiterCount(): number {
        return Math.max(0, this.labels.length - 1);
    }

    /** Label of the current holder, or null when idle. */
    get currentLabel(): string | null {
        return this.labels[0] ?? null;
    }

    /**
     * True when at least one caller holds or is queued for the mutex.
     */
    get busy(): boolean {
        return this.labels.length > 0;
    }

    /**
     * Run `fn` with exclusive access. Waits for any prior holder to
     * release, then runs `fn` and releases when it settles.
     *
     * @param fn The async operation to serialize.
     * @param onQueued Optional hook invoked only if `fn` has to wait
     * for a prior holder. Called with the current holder's label
     * (or null) BEFORE `fn` starts. Used by the Session's
     * `debugConcurrency` diagnostic path.
     * @param label Human-readable label describing this caller, for
     * the diagnostic hook. E.g. `'session.get(demo/**)'`.
     */
    async runExclusive<T>(
        fn: () => Promise<T>,
        onQueued?: (currentLabel: string | null) => void,
        label?: string,
    ): Promise<T> {
        const prev = this.tail;
        let release!: () => void;
        this.tail = new Promise<void>((r) => { release = r; });

        // Take note of who's ahead of us BEFORE we push our own label,
        // so the diagnostic reports the label of the entry we're
        // actually queued behind (the current head of the labels
        // queue).
        const ahead = this.labels[this.labels.length - 1] ?? null;
        const myLabel = label ?? '(anonymous)';
        this.labels.push(myLabel);

        const wasContested = this.labels.length > 1;
        if (wasContested && onQueued) {
            try { onQueued(ahead); } catch { /* swallow */ }
        }

        // `prev` is a promise from a prior release() call, or the
        // initial `Promise.resolve()`. Either way it never rejects,
        // so a try/catch is not needed here.
        await prev;

        // At this point our label is at the head of `labels`. It
        // stays there until we release, so `currentLabel` reports us
        // as the holder.
        try {
            return await fn();
        } finally {
            // Remove ourselves from the head; assert we were the head
            // (defensive — release order matches enqueue order per the
            // chain).
            this.labels.shift();
            release();
        }
    }

    /**
     * Milestone 14 — skip-if-held variant. If the mutex is currently
     * held OR has queued waiters, return `undefined` immediately
     * without running `fn`. Only runs `fn` when the mutex is idle.
     *
     * Used by the JS-driven pump (`setInterval(() => session.pump())`)
     * so a pump tick that lands while a real WIT call is in flight
     * simply skips — the pump is periodic and the next tick will
     * find the mutex idle. Prevents pump ticks from stacking up
     * behind a slow user call.
     *
     * The pump's `fn` is a wrapper around `raw.pump(200)` which is
     * a `Runtime::block_on(&Application, sleep(200ms))` — the pump
     * is best-effort by design (missing a tick just delays the next
     * KeepAlive by ~500ms; the 2500ms KeepAlive window has 5x
     * headroom over one pump interval).
     */
    async tryRunExclusive<T>(
        fn: () => Promise<T>,
        label?: string,
    ): Promise<T | undefined> {
        if (this.busy) {
            return undefined;
        }
        return this.runExclusive(fn, undefined, label);
    }
}
