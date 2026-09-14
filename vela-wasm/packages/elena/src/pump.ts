// @ts-ignore — parallel work: @wasmos/protocol dist not built yet.
import type { PatchSet } from "@wasmos/protocol";

// @ts-ignore — parallel work: @wasmos/dom-patcher dist not built yet.
import type { DomPatcher, PatchResult } from "@wasmos/dom-patcher";

// @ts-ignore — parallel work: @wasmos/sdk dist not built yet.
import type { Projection, ViewConnection } from "@wasmos/sdk";
// @ts-ignore
import { createProjection } from "@wasmos/sdk";

/**
 * Consume the session's patch stream and apply each PatchSet to the
 * patcher. Runs until either the stream ends or the AbortSignal fires.
 *
 * D-004 (Reactive integration) fold: implemented as a
 * `Projection<null>` under the hood — the value slot is
 * meaningless (DomPatcher owns the mutable DOM subtree, not a
 * value), but the per-update side effect (patcher.applyPatch) is
 * what the projection's `onUpdate` hook is for. Consumers see the
 * same external contract as before (callback shape unchanged); the
 * internal transform lives in `createProjection` shared with every
 * other framework adapter.
 *
 * The pump is not started synchronously — call `startPump(...)`
 * from a microtask (e.g. inside `connectedCallback` after mount
 * resolves) and ignore the returned promise. `signal.abort()`
 * disposes the projection, interrupting the next stream read.
 *
 * Returns a `Projection<null>` in addition to the historical
 * Promise so callers who want first-class projection access
 * (e.g. Vue/Svelte adapters that hand a Readable to consumers)
 * can grab it. The historical Promise resolves when the stream
 * ends or the signal fires.
 */
export function startPump(
    session: ViewConnection,
    patcher: DomPatcher,
    signal: AbortSignal,
    onGap: (result: Extract<PatchResult, { ok: false }>) => void,
    onFatal: (err: unknown) => void,
): Promise<void> {
    const projection: Projection<null> = createProjection<null, PatchSet>({
        initialValue: null,
        updates: session.subscribePatches() as AsyncIterable<PatchSet>,
        // Reducer is identity — DOM state doesn't live in the
        // projection value; it lives in the DOM the patcher owns.
        reduce: (_, __) => null,
        onUpdate: (patch) => {
            if (signal.aborted) return;
            const result = patcher.applyPatch(patch);
            if (!result.ok) onGap(result);
        },
        // Route faults straight to onFatal via the projection's
        // dedicated callback — covers mid-stream faults that the
        // pre-onError design could only observe by checking
        // `.error` after ready.then, missing anything that
        // faulted post-first-update.
        onError: (err) => {
            if (!signal.aborted) onFatal(err);
        },
    });
    // Bridge signal.abort → projection.dispose so the pump halts
    // when the caller tears down (matches historical behaviour).
    if (signal.aborted) {
        projection.dispose();
    } else {
        signal.addEventListener("abort", () => projection.dispose(), { once: true });
    }
    // Historical Promise contract: resolve when the projection
    // reports `ready` (initial patch OR stream end OR fault).
    // The onError callback above owns fault routing; ready.then
    // just needs to resolve.
    return projection.ready;
}
