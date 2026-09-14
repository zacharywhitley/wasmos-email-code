// @wasmos/svelte — Svelte adapter for WasmOS.
//
// Svelte's store contract is `{ subscribe: (run) => unsubscribe }`
// — literally the shape @wasmos/sdk's Projection<T> already
// exposes, plus a value-getter argument. `projectionAsStore` is a
// 5-line wrapper; `useWasmOSSession` returns Svelte stores for the
// session + error + ready refs.
//
// Per docs/wasmos-ecosystem-strategy.md: WasmOS is the platform,
// React/Vue/Svelte/Elena are peer adapters over @wasmos/sdk.

import type { MountRequest, ViewParameter } from "@wasmos/protocol";
import type { Projection, ViewConnection } from "@wasmos/sdk";
import { shared as sharedWasmOSBrowser } from "@wasmos/sdk";

/** Minimal Svelte-store shape — no runtime dep on svelte itself. */
export interface Readable<T> {
    subscribe(run: (value: T) => void): () => void;
}

/** Writable store — same shape plus a set. Used for hand-managed
 * state (session, error, ready) inside useWasmOSSession. */
export interface Writable<T> extends Readable<T> {
    set(value: T): void;
}

function writable<T>(initial: T): Writable<T> {
    let value = initial;
    const subs = new Set<(v: T) => void>();
    return {
        subscribe(run) {
            subs.add(run);
            run(value);
            return () => {
                subs.delete(run);
            };
        },
        set(next) {
            value = next;
            for (const s of subs) s(value);
        },
    };
}

export interface UseWasmOSSessionConfig {
    component: string;
    projection: string;
    parameters?: Record<string, string>;
}

export interface UseWasmOSSessionResult {
    session: Readable<ViewConnection | null>;
    error: Readable<unknown | null>;
    ready: Readable<boolean>;
    /**
     * Release the session refcount. Consumers should call this in
     * their `onDestroy` hook; svelte doesn't give the composable an
     * automatic scope-dispose hook the way vue does.
     */
    dispose(): void;
}

function paramsToWire(
    params: Record<string, string> | undefined,
): ViewParameter[] {
    if (!params) return [];
    return Object.entries(params).map(([name, value]) => ({ name, value }));
}

/**
 * Mount a WasmOS view; return stores for `session` / `error` /
 * `ready`. Call the returned `dispose()` on component destroy —
 * @wasmos/sdk's mountViewIdempotent cache decides whether to
 * actually detach (delayed teardown per D-005).
 */
export function useWasmOSSession(
    config: UseWasmOSSessionConfig,
): UseWasmOSSessionResult {
    const session = writable<ViewConnection | null>(null);
    const error = writable<unknown | null>(null);
    const ready = writable(false);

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
            session.set(s);
            ready.set(true);
        } catch (err) {
            if (cancelled) return;
            error.set(err);
        }
    })();

    return {
        session,
        error,
        ready,
        dispose() {
            cancelled = true;
            if (acquired) void acquired.detach();
        },
    };
}

/**
 * Wrap a Projection<T> as a Svelte Readable store. Svelte's
 * $store syntax auto-tracks the returned store.
 */
export function projectionAsStore<T>(projection: Projection<T>): Readable<T> {
    return {
        subscribe(run) {
            run(projection.value);
            const unsub = projection.subscribe(() => run(projection.value));
            return unsub;
        },
    };
}
