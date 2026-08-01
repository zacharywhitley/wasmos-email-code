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
// * Strict FIFO within a priority level. Cross-priority: `system`
//   waiters can jump ahead of `normal` waiters (Milestone 18). Bounded
//   fairness — see FAIRNESS_QUOTA below.
// * `pending` counts every caller currently inside `runExclusive`
//   (the holder + all queued waiters). It is incremented BEFORE
//   `await prev`, so a caller can accurately tell whether it was
//   contested (`pending > 1` when it entered) even in the tight
//   "two microtasks in a row" race window.
// * `runExclusive` catches `fn`'s rejection just enough to release
//   the mutex, then rethrows; the mutex never leaks even if the
//   guarded call throws.
//
// # Milestone 18 — priority-aware acquire
//
// M17-bc's high-rate batch sub uncovered a starvation pattern: at
// 100Hz+ publish rates, the sub's fast `nextSampleBatch` polling
// contests the per-session mutex so relentlessly that the pump's
// `tryRunExclusive` skips every tick. Without pump ticks, the
// `Application`-scheduler read_loop doesn't get scheduler time and
// samples never reach the FIFO — bimodal outcome (either delivers at
// peak or delivers 0).
//
// The M18 fix: promote the pump to a `system` priority that jumps
// ahead of `normal` (consumer) waiters. Consumers see one extra pump
// tick's latency per acquire under sustained load; the pump gets a
// guaranteed slot each interval. Bounded fairness via FAIRNESS_QUOTA:
// after N system-priority holds in a row, one normal waiter runs
// unconditionally so a busy pump can never permanently freeze a
// legitimate `put`/`get`/`nextSample` caller.

/**
 * Milestone 18 — priority band for acquire ordering. `system` waiters
 * (currently: the pump loop) jump ahead of `normal` waiters (consumer
 * calls: put/subscribe/get/nextSample) at handoff time. Bounded — see
 * `FAIRNESS_QUOTA` on `AsyncMutex`.
 *
 * @internal
 */
export type MutexPriority = 'system' | 'normal';

/**
 * @internal — one entry in the FIFO waiter list. Kept as a small
 * object rather than a paired label/resolve array because the priority
 * band changes handoff order — a walker needs to inspect all pending
 * entries, not just the head.
 */
interface Waiter {
    label: string;
    priority: MutexPriority;
    /**
     * Resolved when it is this waiter's turn to run. The caller
     * `await`s this instead of a raw chain-tail promise so the mutex
     * can hand off in priority order rather than strict enqueue order.
     */
    ready: Promise<void>;
    resolveReady: () => void;
}

/**
 * Milestone 18 — maximum consecutive `system`-priority holds handed
 * off before one `normal` waiter runs unconditionally, even if a
 * fresh `system` waiter is queued. Prevents a busy pump from
 * permanently starving a legitimate `put`/`get`/`nextSample` caller.
 *
 * With `INTERVAL_MS=500` and one system hold per interval, a burst of
 * 8 back-to-back system holds represents ~4 s of sustained pump
 * pressure — well beyond a real steady-state operating point but
 * bounded enough that a normal caller sees at most that in latency
 * before its own slot opens.
 *
 * Chosen conservatively: high enough that no observed workload will
 * trip it in the common case; low enough that the invariant is
 * meaningful (worst-case starvation is measured in seconds, not
 * minutes).
 *
 * @internal
 */
const FAIRNESS_QUOTA = 8;

/**
 * Minimal FIFO async mutex. Not exported from `index.ts` — this is
 * an internal wrapper concern. Kept in its own file to make the
 * "only ~100 lines of primitive; correctness lives at call sites"
 * property visible at a glance.
 *
 * @internal
 */
export class AsyncMutex {
    /**
     * Ordered FIFO of pending waiters, oldest first. The holder is
     * the head (position 0) once dequeued; positions 1..N are queued.
     * `runExclusive`/`runExclusiveWithPriority` push at the tail;
     * `handoff` selects the next waiter in priority-then-FIFO order.
     *
     * Kept as a single queue (rather than one per priority) so that
     * within a priority level FIFO holds; across priorities the
     * `handoff` walker picks the highest-priority front-most waiter.
     */
    private waiters: Waiter[] = [];
    /**
     * Whether the mutex is currently held. Distinct from
     * `waiters.length > 0` because the holder is removed from
     * `waiters` at hand-off (before its `fn` runs) — a strict
     * `busy` check needs both "holder present" AND "waiters queued"
     * counted together.
     */
    private held = false;
    /**
     * Label of the current holder, or null when idle. Kept in a
     * dedicated field (not derived from `waiters`) because the head
     * of `waiters` at any moment is the NEXT-to-run entry, not the
     * currently-running one — after `handoff` removes the winner
     * from the queue it starts its `fn` and this field is what
     * reports the correct holder to `currentLabel` / diagnostics.
     */
    private holderLabel: string | null = null;
    /**
     * Priority of the current holder, or null when idle. Milestone 19:
     * needed so `Session.runGuarded` can implement `'consumer'`-mode
     * strict-concurrency (which throws only on consumer-vs-consumer
     * collisions, not on consumer-vs-pump collisions).
     */
    private holderPriority: MutexPriority | null = null;
    /**
     * @internal — count of `system`-priority holds since the last
     * `normal`-priority hold. Reset to 0 whenever a `normal` waiter
     * runs. When this reaches `FAIRNESS_QUOTA` at hand-off time, the
     * next `normal` waiter (if any) is chosen over any queued
     * `system` waiter, then this counter resets. Bounded-fairness
     * invariant — see `FAIRNESS_QUOTA`.
     */
    private consecutiveSystemHolds = 0;

    /** Number of pending waiters (holder not counted). */
    get waiterCount(): number {
        return this.waiters.length;
    }

    /** Label of the current holder, or null when idle. */
    get currentLabel(): string | null {
        return this.holderLabel;
    }

    /**
     * Milestone 19 — priority band of the current holder, or `null`
     * when the mutex is idle. Used by `Session.runGuarded`'s strict-
     * concurrency check in `'consumer'` mode to distinguish
     * consumer-vs-consumer contention (throw) from consumer-vs-pump
     * contention (queue silently).
     */
    get currentPriority(): MutexPriority | null {
        return this.holderPriority;
    }

    /**
     * True when at least one caller holds or is queued for the mutex.
     */
    get busy(): boolean {
        return this.held || this.waiters.length > 0;
    }

    /**
     * Run `fn` with exclusive access. Waits for any prior holder to
     * release, then runs `fn` and releases when it settles.
     *
     * Alias for `runExclusiveWithPriority(fn, 'normal', ...)`.
     *
     * @param fn The async operation to serialize.
     * @param onQueued Optional hook invoked only if `fn` has to wait
     * for a prior holder. Called with the current holder's label
     * (or null) BEFORE `fn` starts. Used by the Session's
     * `debugConcurrency` diagnostic path.
     * @param label Human-readable label describing this caller, for
     * the diagnostic hook. E.g. `'session.get(demo/**)'`.
     */
    runExclusive<T>(
        fn: () => Promise<T>,
        onQueued?: (currentLabel: string | null) => void,
        label?: string,
    ): Promise<T> {
        return this.runExclusiveWithPriority(fn, 'normal', onQueued, label);
    }

    /**
     * Milestone 18 — priority-aware acquire. `system`-priority waiters
     * jump ahead of `normal` waiters at hand-off time; within a
     * priority level FIFO order is preserved. Bounded fairness (see
     * `FAIRNESS_QUOTA`) prevents a busy `system` acquirer from
     * permanently starving `normal` waiters.
     *
     * Used by `Session.pump` (system) to reliably slot into the
     * scheduler between fast batch polls (normal). Regular consumer
     * calls (put / subscribe / get / nextSample / etc.) use `normal`
     * — indistinguishable from the pre-M18 `runExclusive` behavior
     * when no `system` waiters are queued.
     *
     * @param fn The async operation to serialize.
     * @param priority Which priority band this acquire joins.
     * @param onQueued Diagnostic hook (see `runExclusive`).
     * @param label Diagnostic label (see `runExclusive`).
     */
    async runExclusiveWithPriority<T>(
        fn: () => Promise<T>,
        priority: MutexPriority,
        onQueued?: (currentLabel: string | null) => void,
        label?: string,
    ): Promise<T> {
        const myLabel = label ?? '(anonymous)';
        let resolveReady!: () => void;
        const ready = new Promise<void>((r) => { resolveReady = r; });
        const me: Waiter = { label: myLabel, priority, ready, resolveReady };

        const wasContested = this.held || this.waiters.length > 0;
        this.waiters.push(me);

        if (wasContested && onQueued) {
            try { onQueued(this.holderLabel); } catch { /* swallow */ }
        }

        if (!this.held) {
            // Mutex is idle — hand off immediately. Note the mutex
            // being idle at push-time DOES NOT mean we're the head
            // of `waiters` — but `handoff` will select whichever
            // waiter has the top priority + oldest position, which
            // in the idle-at-push case is the only entry (us).
            this.handoff();
        }

        await ready;

        // At this point `held` is true, `holderLabel === myLabel`.
        try {
            return await fn();
        } finally {
            this.release();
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
     *
     * Milestone 18 note: as of M18 the pump uses
     * `runExclusiveWithPriority('system')` instead of
     * `tryRunExclusive` — the priority band ensures the pump reliably
     * gets slots at high consumer contention rates. `tryRunExclusive`
     * remains available for callers that specifically want the
     * skip-if-held semantics (opportunistic diagnostics, best-effort
     * probes).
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

    // ---- private ----

    /**
     * @internal — pick the next waiter to run and hand off the mutex.
     * Called from `runExclusiveWithPriority` (idle push) and from
     * `release` (holder finished). Marks the mutex as held BEFORE
     * resolving the winner's `ready` promise so a re-entrant push
     * inside the resolved microtask sees `busy`.
     *
     * Selection algorithm:
     *   1. If a `normal` waiter exists AND consecutive system holds
     *      have hit `FAIRNESS_QUOTA`, choose the oldest `normal` —
     *      forces a "bleed" slot for a starving normal waiter.
     *   2. Otherwise choose the oldest `system` waiter if any.
     *   3. Otherwise choose the oldest `normal` waiter.
     *
     * Priority-then-FIFO order maintains strict FIFO within each
     * priority band; across bands, `system` wins subject to the
     * fairness quota.
     */
    private handoff(): void {
        if (this.held || this.waiters.length === 0) return;

        let idx = -1;

        // Fairness bleed: if we've handed the mutex to `system` too
        // many times in a row, promote the oldest `normal` waiter to
        // the front THIS cycle.
        if (this.consecutiveSystemHolds >= FAIRNESS_QUOTA) {
            for (let i = 0; i < this.waiters.length; i++) {
                if (this.waiters[i].priority === 'normal') { idx = i; break; }
            }
        }
        if (idx < 0) {
            for (let i = 0; i < this.waiters.length; i++) {
                if (this.waiters[i].priority === 'system') { idx = i; break; }
            }
        }
        if (idx < 0) {
            for (let i = 0; i < this.waiters.length; i++) {
                if (this.waiters[i].priority === 'normal') { idx = i; break; }
            }
        }
        // Every entry has priority in {system, normal}, so `idx >= 0`
        // after the loop above whenever waiters is non-empty.

        const winner = this.waiters.splice(idx, 1)[0];
        this.held = true;
        this.holderLabel = winner.label;
        this.holderPriority = winner.priority;
        if (winner.priority === 'system') {
            this.consecutiveSystemHolds++;
        } else {
            this.consecutiveSystemHolds = 0;
        }
        winner.resolveReady();
    }

    /**
     * @internal — called from the `finally` block after `fn` settles.
     * Clears holder state and hands off to the next waiter (if any).
     */
    private release(): void {
        this.held = false;
        this.holderLabel = null;
        this.holderPriority = null;
        this.handoff();
    }
}
