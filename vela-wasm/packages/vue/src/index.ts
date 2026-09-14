// @wasmos/vue — Vue adapter for WasmOS.
//
// Peer to @wasmos/react and @wasmos/elena. Wraps @wasmos/sdk's
// Projection<T> as a Vue customRef; useWasmOSSession as a Vue
// composable. Uses the same substrate (@wasmos/sdk primitives,
// @wasmos/dom-patcher patch pump, subscribePatches stream) — only
// the framework idiom differs.
//
// See docs/wasmos-ecosystem-strategy.md: WasmOS is the platform,
// React/Vue/Svelte/Elena are peer adapters over @wasmos/sdk.

// @ts-ignore — vue provided by consumer as peer dependency
import { customRef, onScopeDispose, ref, shallowRef } from "vue";
// @ts-ignore — vue provided by consumer as peer dependency
import type { Ref } from "vue";
import type { MountRequest, ViewParameter } from "@wasmos/protocol";
import type { Projection, ViewConnection } from "@wasmos/sdk";
import { shared as sharedWasmOSBrowser } from "@wasmos/sdk";

export interface UseWasmOSSessionConfig {
    component: string;
    projection: string;
    parameters?: Record<string, string>;
}

export interface UseWasmOSSessionResult {
    // shallowRef to avoid Vue trying to deep-reactive-wrap the session
    // object (which has methods that mutate wasm-side state).
    session: Ref<ViewConnection | null>;
    error: Ref<unknown | null>;
    ready: Ref<boolean>;
}

function paramsToWire(
    params: Record<string, string> | undefined,
): ViewParameter[] {
    if (!params) return [];
    return Object.entries(params).map(([name, value]) => ({ name, value }));
}

/**
 * Composable that mounts a WasmOS view on setup, tears down on
 * scope dispose. Returns three Vue refs: `session`, `error`,
 * `ready`.
 *
 * Session is released via `session.detach()` on scope dispose —
 * the @wasmos/sdk mountViewIdempotent cache decides whether to
 * actually detach (delayed teardown per D-005).
 */
export function useWasmOSSession(
    config: UseWasmOSSessionConfig,
): UseWasmOSSessionResult {
    const session = shallowRef<ViewConnection | null>(null);
    const error = shallowRef<unknown | null>(null);
    const ready = ref(false);

    let cancelled = false;
    let acquired: ViewConnection | null = null;
    const key = JSON.stringify(config);
    (async () => {
        try {
            const handle = await sharedWasmOSBrowser();
            if (cancelled) return;
            const req: MountRequest = {
                component: config.component,
                projection: config.projection,
                parameters: paramsToWire(config.parameters),
                continuation: undefined,
                instanceName: undefined,
            };
            const s = await handle.mountViewIdempotent(key, req);
            if (cancelled) {
                void s.detach();
                return;
            }
            acquired = s;
            session.value = s;
            ready.value = true;
        } catch (err) {
            if (cancelled) return;
            error.value = err;
        }
    })();

    onScopeDispose(() => {
        cancelled = true;
        if (acquired) void acquired.detach();
    });

    return { session, error, ready };
}

/**
 * Wrap an SDK-side Projection<T> as a Vue customRef. Reads
 * trigger tracking; the projection's subscribe callback triggers
 * a re-render on every update.
 *
 * Consumers write `useProjection(projection).value` inside a
 * template or computed; the Vue reactivity system tracks the read
 * and re-runs the surrounding computation on projection changes.
 */
export function useProjection<T>(projection: Projection<T>): Ref<T> {
    // customRef gives us both track (on read) and trigger (on
    // write / external event). Subscribe once and call trigger()
    // when the projection updates. The returned ref is read-only
    // in practice — setting from a template is a no-op.
    return customRef<T>((track, trigger) => {
        const unsubscribe = projection.subscribe(() => trigger());
        onScopeDispose(unsubscribe);
        return {
            get() {
                track();
                return projection.value;
            },
            // Setter intentionally a no-op — a Projection is
            // read-only. Consumers who want to write must go
            // through the session's WIT methods.
            set() {},
        };
    });
}
