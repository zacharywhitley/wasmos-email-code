// @wasmos/datastar — Datastar adapter for WasmOS.
//
// SCOPE / FIT
//
// Datastar's core model is "signals + data-* attribute bindings, driven
// by SSE updates". WasmOS's core model is "Projection<T> reactive
// primitive + patch stream applied by @wasmos/dom-patcher". The
// primitives are actually close cousins — both are push-based reactive
// state — but Datastar's DOM binding layer expects to own the template
// (via data-text / data-bind / data-on-*), while @wasmos/dom-patcher
// owns whatever subtree it mounts on.
//
// A "fully idiomatic" Datastar integration would translate wasmos:ui
// snapshots into signal graphs so Datastar's own binders render the
// UI. That's a heavy translation layer for uncertain value. This
// adapter instead ships two smaller primitives that let a Datastar
// consumer choose:
//
//   projectionToSignal(projection, opts?) — bridge @wasmos/sdk's
//     Projection<T> into a Datastar-shaped signal `{ value, subscribe }`.
//     If a real Datastar Signal reference is passed as `opts.signal`,
//     writes are forwarded to it (`.value = ...`); otherwise a
//     minimal shim is returned. Consumers who want deeper Datastar
//     integration can pass an existing signal.
//
//   mountWasmosView(root, config) — same imperative helper shape as
//     @wasmos/htmx's mountWasmosView: attaches a DomPatcher to `root`,
//     runs the patch pump, delegates `click` on `data-wasmos-command`
//     descendants. This is what the Datastar counter example uses —
//     the visible DOM is patcher-owned; Datastar signals track
//     side-channel state (version, status, etc.) via its usual
//     data-text / data-on-click bindings on sibling elements.
//
// Per docs/wasmos-ecosystem-strategy.md: WasmOS is the platform,
// React/Vue/Svelte/Angular/HTMX/Datastar/Elena are peer adapters
// over @wasmos/sdk. See D-004 + D-005.

import type { MountRequest, ViewParameter } from "@wasmos/protocol";
import type { Projection, ViewConnection } from "@wasmos/sdk";
import { shared as sharedWasmOSBrowser } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump, buildCommand } from "@wasmos/elena";

/** Datastar-flavoured minimal signal shape. Reflects Datastar 1.x
 *  runtime signal — `.value` is read/write; `.subscribe` fires on
 *  change and returns an unsubscribe. */
export interface DatastarSignal<T> {
    value: T;
    subscribe(run: (v: T) => void): () => void;
}

export interface ProjectionToSignalOpts<T> {
    /** Existing signal to forward writes to (e.g. one Datastar owns). */
    signal?: DatastarSignal<T>;
}

/**
 * Bridge a Projection<T> into a Datastar-shaped signal.
 *
 * If `opts.signal` is passed, updates from the projection are
 * mirrored onto that signal via its setter — this is the
 * integration point when a Datastar app has declared its own
 * `data-signals-...` and wants the wasmos projection to drive it.
 *
 * Otherwise a fresh in-memory shim is returned (same read/write
 * shape). The returned signal's setter is a no-op for external
 * writes; the projection is authoritative.
 */
export function projectionToSignal<T>(
    projection: Projection<T>,
    opts?: ProjectionToSignalOpts<T>,
): DatastarSignal<T> {
    if (opts?.signal) {
        const sig = opts.signal;
        sig.value = projection.value;
        projection.subscribe(() => {
            sig.value = projection.value;
        });
        return sig;
    }

    let current = projection.value;
    const subs = new Set<(v: T) => void>();
    projection.subscribe(() => {
        current = projection.value;
        for (const s of subs) s(current);
    });
    return {
        get value(): T {
            return current;
        },
        set value(_next: T) {
            // No-op — projection is the source of truth. Consumers
            // who want to write should call the guest's `command()`.
        },
        subscribe(run) {
            subs.add(run);
            return () => {
                subs.delete(run);
            };
        },
    };
}

export interface WasmosViewConfig {
    component: string;
    projection: string;
    parameters?: Record<string, string>;
    commandEvents?: string[];
    onError?: (err: unknown) => void;
    onReady?: (session: ViewConnection) => void;
    onPatch?: (patch: { toVersion: bigint }) => void;
}

export interface WasmosViewHandle {
    readonly session: ViewConnection | null;
    dispose(): void;
}

function paramsToWire(
    params: Record<string, string> | undefined,
): ViewParameter[] {
    if (!params) return [];
    return Object.entries(params).map(([name, value]) => ({ name, value }));
}

/**
 * Mount a wasmos view on `root`; runs the patch pump; delegates
 * `click` (or whatever `commandEvents` specifies) to dispatch
 * `data-wasmos-command` on descendants (via @wasmos/elena's
 * buildCommand). Datastar's data-on-click can co-exist — this
 * adapter's handler only fires when a `data-wasmos-command` is
 * present on the click path.
 */
export function mountWasmosView(
    root: HTMLElement,
    config: WasmosViewConfig,
): WasmosViewHandle {
    const events = config.commandEvents ?? ["click"];
    const sessionRef: { current: ViewConnection | null } = { current: null };
    const onError = config.onError ??
        // eslint-disable-next-line no-console
        ((err) => console.error("[wasmos-datastar]", err));

    let cancelled = false;
    let patcher: DomPatcher | null = null;
    const abort = new AbortController();

    const handler = (event: Event) => {
        const sess = sessionRef.current;
        if (!sess) return;
        const cmd = buildCommand(root, event, sess.viewId);
        if (!cmd) return;
        sess.command(cmd).catch(onError);
    };
    for (const t of events) root.addEventListener(t, handler);

    const key = JSON.stringify({
        c: config.component,
        p: config.projection,
        params: config.parameters,
    });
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
            const session = await handle.mountViewIdempotent(key, req);
            if (cancelled) {
                void session.detach();
                return;
            }
            sessionRef.current = session;
            const snapshot = await session.snapshot();
            patcher = DomPatcher.mount(root, snapshot);
            const original = patcher.applyPatch.bind(patcher);
            patcher.applyPatch = (patch) => {
                const result = original(patch);
                if (result.ok) config.onPatch?.(patch);
                return result;
            };
            void startPump(
                session,
                patcher,
                abort.signal,
                (r) => onError(new Error(`patch gap: ${r.kind}`)),
                onError,
            );
            config.onReady?.(session);
        } catch (err) {
            if (cancelled) return;
            onError(err);
        }
    })();

    return {
        get session() {
            return sessionRef.current;
        },
        dispose() {
            if (cancelled) return;
            cancelled = true;
            abort.abort();
            for (const t of events) root.removeEventListener(t, handler);
            patcher?.teardown();
            const s = sessionRef.current;
            if (s) void s.detach();
        },
    };
}
