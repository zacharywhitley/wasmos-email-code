// @wasmos/angular — Angular adapter for WasmOS.
//
// Peer to @wasmos/react, @wasmos/vue, @wasmos/svelte, @wasmos/elena.
// Same substrate (@wasmos/sdk primitives, @wasmos/dom-patcher patch
// pump, subscribePatches stream) — only the framework idiom differs.
//
// Public surface:
//   WasmosSessionService — @Injectable service. `mount(config)`
//     returns a WasmosSessionRef with signals for session / ready /
//     error. Ref is dispose()-able; consumers typically bind it to a
//     component's DestroyRef.
//
//   projectionSignal(projection) — bridge @wasmos/sdk's Projection<T>
//     into an Angular Signal<T>. Reads are tracked by Angular's
//     change detector; each projection update triggers a re-render.
//
// Per docs/wasmos-ecosystem-strategy.md: WasmOS is the platform,
// React/Vue/Svelte/Angular/Elena are peer adapters over @wasmos/sdk.

// @ts-ignore — @angular/core provided by consumer as peer dependency
import {
    DestroyRef,
    inject,
    Injectable,
    signal,
    type Signal,
    type WritableSignal,
} from "@angular/core";
import type { MountRequest, ViewParameter } from "@wasmos/protocol";
import type { Projection, ViewConnection } from "@wasmos/sdk";
import { shared as sharedWasmOSBrowser } from "@wasmos/sdk";

export interface WasmosSessionConfig {
    component: string;
    projection: string;
    parameters?: Record<string, string>;
}

export interface WasmosSessionRef {
    /** Current session, or `null` until `mountViewIdempotent` resolves. */
    session: Signal<ViewConnection | null>;
    /** Non-null once `session` is non-null AND the underlying mount succeeded. */
    ready: Signal<boolean>;
    /** Non-null if the mount threw. */
    error: Signal<unknown | null>;
    /**
     * Release the session refcount. Idempotent. Called automatically
     * when the injecting scope's DestroyRef fires — consumers rarely
     * call this directly.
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
 * Injectable that mounts wasmos:ui views. Typical usage from a
 * standalone component:
 *
 *   const svc = inject(WasmosSessionService);
 *   protected ref = svc.mount({
 *       component: "counter",
 *       projection: "counter",
 *       parameters: { initial: "0" },
 *   });
 *
 * The returned ref's signals are safe to read from templates —
 * Angular tracks them like any other signal.
 *
 * `mount()` binds cleanup to the injecting scope's DestroyRef, so
 * a per-component call is torn down automatically on component
 * destroy. The @wasmos/sdk mountViewIdempotent cache decides
 * whether to actually detach (delayed teardown per D-005).
 *
 * Angular's providedIn:'root' hoists the service to the root
 * injector — one shared @wasmos/sdk handle per application.
 */
@Injectable({ providedIn: "root" })
export class WasmosSessionService {
    mount(config: WasmosSessionConfig): WasmosSessionRef {
        const session: WritableSignal<ViewConnection | null> = signal(null);
        const ready: WritableSignal<boolean> = signal(false);
        const error: WritableSignal<unknown | null> = signal(null);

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
                // D-005: idempotent mount coalesces HMR + re-mount
                // onto one wire-level session; the refcount handles
                // release timing via the retain-after-detach window.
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

        const dispose = () => {
            if (cancelled) return;
            cancelled = true;
            if (acquired) void acquired.detach();
        };

        // Auto-cleanup on scope destroy. `inject(DestroyRef)` throws
        // outside an injection context — if a consumer calls mount()
        // from outside DI, they get the exception and can react by
        // calling dispose() manually. That's fine; the common case
        // is inject() from a component, which is inside a scope.
        try {
            const destroyRef = inject(DestroyRef);
            destroyRef.onDestroy(dispose);
        } catch {
            // Consumer called from outside an injection context — they
            // own dispose(). This is the same policy Angular's own
            // `takeUntilDestroyed` uses.
        }

        return { session, error, ready, dispose };
    }
}

/**
 * Wrap an SDK-side Projection<T> as a read-only Angular signal.
 *
 * Angular's `signal()` is a push-based reactive primitive. We seed
 * it with the projection's current value and update it on every
 * projection notification. Reads inside a computed / effect /
 * template are tracked by Angular's change detector as expected.
 *
 * Cleanup is bound to the calling scope's DestroyRef. If you call
 * this outside an injection context, unsubscribe manually via the
 * returned tuple's second element.
 */
export function projectionSignal<T>(projection: Projection<T>): Signal<T> {
    const s: WritableSignal<T> = signal(projection.value);
    const unsub = projection.subscribe(() => s.set(projection.value));
    try {
        const destroyRef = inject(DestroyRef);
        destroyRef.onDestroy(unsub);
    } catch {
        // Outside an injection context — same policy as
        // WasmosSessionService.mount(). Consumers who want manual
        // cleanup should call `projectionSignalWithCleanup` (below).
    }
    return s;
}

/**
 * Variant of `projectionSignal` that returns both the signal and
 * an unsubscribe function, for consumers outside an injection
 * context.
 */
export function projectionSignalWithCleanup<T>(
    projection: Projection<T>,
): { signal: Signal<T>; unsubscribe: () => void } {
    const s: WritableSignal<T> = signal(projection.value);
    const unsub = projection.subscribe(() => s.set(projection.value));
    return { signal: s, unsubscribe: unsub };
}
