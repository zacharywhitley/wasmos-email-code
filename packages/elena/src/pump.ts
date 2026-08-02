// @ts-ignore — parallel work: @wasmos/protocol dist not built yet.
import type { PatchSet } from "@wasmos/protocol";

// @ts-ignore — parallel work: @wasmos/dom-patcher dist not built yet.
import type { DomPatcher, PatchResult } from "@wasmos/dom-patcher";

// @ts-ignore — parallel work: @wasmos/browser dist not built yet.
import type { ViewConnection } from "@wasmos/browser";

/**
 * Consume the session's patch stream and apply each PatchSet to the
 * patcher. Runs until either the stream ends or the AbortSignal fires.
 *
 * The pump is not started synchronously — call `startPump(...)` from a
 * microtask (e.g. inside `connectedCallback` after mount resolves) and
 * ignore the returned promise. `signal.abort()` will interrupt the
 * next `await` on the async iterator.
 */
export async function startPump(
    session: ViewConnection,
    patcher: DomPatcher,
    signal: AbortSignal,
    onGap: (result: Extract<PatchResult, { ok: false }>) => void,
    onFatal: (err: unknown) => void,
): Promise<void> {
    try {
        const iter = session.subscribePatches();
        for await (const patch of iter as AsyncIterable<PatchSet>) {
            if (signal.aborted) return;
            const result = patcher.applyPatch(patch);
            if (!result.ok) {
                onGap(result);
                // Version-gap / security / invalid-ref / malformed —
                // Phase 1 keeps pumping; the caller decides whether
                // to trigger a resync. Phase 3+ can escalate via
                // signal.abort() + a fresh mount.
            }
        }
    } catch (err) {
        if (signal.aborted) return;
        onFatal(err);
    }
}
