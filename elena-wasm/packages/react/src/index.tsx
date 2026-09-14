// @wasmos/react — React adapter for WasmOS.
//
// Same substrate as @wasmos/elena (D-003's typed-client generator
// isn't shipped yet, so both packages consume @wasmos/sdk's raw
// primitives directly). Exposes two idioms:
//
//   useWasmOSSession(config) — hook that mounts on effect,
//     detaches on unmount, exposes `{ session, error, ready }`.
//
//   <WasmOSView session={...} /> — component that owns a <div>,
//     mounts DomPatcher on it, subscribes to patches. The React
//     analogue of @wasmos/elena's WasmOSView mixin.
//
// Per docs/wasmos-ecosystem-strategy.md: WasmOS is the platform,
// React/Vue/Svelte/Elena are peer adapters over @wasmos/sdk.

// @ts-ignore — react provided by consumer as peer dependency
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import type { MountRequest, PatchSet, ViewParameter, ViewSnapshot } from "@wasmos/protocol";
import type { Projection, ViewConnection } from "@wasmos/sdk";
import { shared as sharedWasmOSBrowser } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";

/**
 * D-004: bind a Projection<T> from @wasmos/sdk into React state via
 * `useSyncExternalStore`. The Projection's `subscribe(listener)`
 * signature is deliberately shaped for this contract — no adapter
 * glue needed. Returns the current `.value`; re-renders on each
 * projection update.
 */
export function useProjection<T>(projection: Projection<T>): T {
    return useSyncExternalStore(
        (l) => projection.subscribe(l),
        () => projection.value,
        () => projection.value,
    );
}

export interface UseWasmOSSessionConfig {
    component: string;
    projection: string;
    parameters?: Record<string, string>;
}

export type UseWasmOSSessionResult =
    | { ready: false; session: null; error: null }
    | { ready: false; session: null; error: unknown }
    | { ready: true; session: ViewConnection; error: null };

function paramsToWire(
    params: Record<string, string> | undefined,
): ViewParameter[] {
    if (!params) return [];
    return Object.entries(params).map(([name, value]) => ({ name, value }));
}

/**
 * Mount a WasmOS view on effect; tear down on unmount. Returns
 * `{ ready: false }` during the async mount, `{ ready: true, session }`
 * once the guest's `mount` resolves, or `{ error }` on failure.
 *
 * Session is NOT detached on unmount (matches @wasmos/elena's mixin's
 * O5 policy — the runtime keeps the session addressable, its sweeper
 * reaps after `retain_after_detach`).
 */
export function useWasmOSSession(
    config: UseWasmOSSessionConfig,
): UseWasmOSSessionResult {
    const [state, setState] = useState<UseWasmOSSessionResult>({
        ready: false,
        session: null,
        error: null,
    });

    // Config identity guard — a parent that inlines the config
    // object on every render would otherwise re-mount on every
    // render. Compare by stringify (small objects, safe).
    const configKey = JSON.stringify(config);

    useEffect(() => {
        let cancelled = false;
        let acquiredSession: ViewConnection | null = null;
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
                // D-005: idempotent mount coalesces StrictMode's
                // double-invoke + HMR + route re-mount onto one
                // wire-level session; the refcount handles release
                // timing via the retain-after-detach window.
                const session = await handle.mountViewIdempotent(configKey, req);
                if (cancelled) {
                    // We acquired a refcount slot then were cancelled
                    // — release it so the sweep can fire.
                    void session.detach();
                    return;
                }
                acquiredSession = session;
                setState({ ready: true, session, error: null });
            } catch (err) {
                if (cancelled) return;
                setState({ ready: false, session: null, error: err });
            }
        })();
        return () => {
            cancelled = true;
            // D-005: release the refcount. The SDK-side sweep decides
            // whether to actually detach (delayed teardown) or
            // reuse the session if a re-mount hits within the window.
            if (acquiredSession) {
                void acquiredSession.detach();
            }
        };
        // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [configKey]);

    return state;
}

export interface WasmOSViewProps {
    /** Session obtained from useWasmOSSession. */
    session: ViewConnection;
    /**
     * Optional callback fired on every non-ok PatchResult from the
     * pump. Defaults to console.warn.
     */
    onGap?: (result: { ok: false; kind: string }) => void;
    /**
     * Optional callback fired if the pump throws (session dropped
     * mid-stream, decode error). Defaults to console.error.
     */
    onFatal?: (err: unknown) => void;
    /** Optional callback fired after each successful patch apply. */
    onPatch?: (patch: PatchSet) => void;
    /** Standard React className passthrough. */
    className?: string;
    /** Data-testid passthrough for Playwright. */
    "data-testid"?: string;
}

/**
 * Own a `<div>` for the given session — mount DomPatcher on it,
 * subscribe to patches, apply as they arrive. Cleans up on
 * unmount.
 *
 * The React analogue of @wasmos/elena's WasmOSView mixin: same
 * pump, same "wasmos owns the subtree" contract, but as a
 * component rather than a class-extension.
 */
export function WasmOSView(props: WasmOSViewProps): React.ReactElement {
    const {
        session,
        onGap,
        onFatal,
        onPatch,
        className,
        "data-testid": dataTestId,
    } = props;
    const hostRef = useRef<HTMLDivElement | null>(null);
    // Store callbacks in refs so effect re-runs only on session
    // identity change, not on every render's inline handlers.
    const onGapRef = useRef(onGap);
    const onFatalRef = useRef(onFatal);
    const onPatchRef = useRef(onPatch);
    onGapRef.current = onGap;
    onFatalRef.current = onFatal;
    onPatchRef.current = onPatch;

    useEffect(() => {
        const host = hostRef.current;
        if (!host) return;
        let cancelled = false;
        const abort = new AbortController();
        let patcher: DomPatcher | null = null;
        (async () => {
            try {
                const snapshot: ViewSnapshot = await session.snapshot();
                if (cancelled) return;
                patcher = DomPatcher.mount(host, snapshot);
                const originalApply = patcher.applyPatch.bind(patcher);
                patcher.applyPatch = (patch) => {
                    const result = originalApply(patch);
                    if (result.ok) onPatchRef.current?.(patch);
                    return result;
                };
                void startPump(
                    session,
                    patcher,
                    abort.signal,
                    (result) => {
                        (onGapRef.current ??
                            ((r) =>
                                // eslint-disable-next-line no-console
                                console.warn(`[wasmos-react] patch gap: ${r.kind}`))
                        )(result);
                    },
                    (err) => {
                        (onFatalRef.current ??
                            ((e) =>
                                // eslint-disable-next-line no-console
                                console.error(`[wasmos-react] pump fatal:`, e))
                        )(err);
                    },
                );
            } catch (err) {
                if (cancelled) return;
                (onFatalRef.current ??
                    ((e) =>
                        // eslint-disable-next-line no-console
                        console.error(`[wasmos-react] mount fatal:`, e))
                )(err);
            }
        })();
        return () => {
            cancelled = true;
            abort.abort();
            patcher?.teardown();
        };
    }, [session]);

    return <div ref={hostRef} className={className} data-testid={dataTestId} />;
}
