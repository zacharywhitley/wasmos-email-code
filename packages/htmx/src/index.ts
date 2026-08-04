// @wasmos/htmx — HTMX adapter for WasmOS.
//
// SCOPE / FIT
//
// HTMX's model is "server sends HTML fragments on user event"; wasmos:ui's
// model is "guest sends a patch stream over a subscription, driven by
// UiCommands". These aren't the same primitive — HTMX's transport is HTTP
// with response bodies swapped into the DOM; wasmos:ui's is an async
// iterable of typed patches applied by @wasmos/dom-patcher.
//
// A "proper" HTMX extension would translate `hx-get` etc. into a
// UiCommand + wait for the resulting patch, then swap the patched
// subtree into the requested target. That's plausible but forces a
// mode-shift: HTMX consumers expect to author server routes, not WIT
// components. So instead this adapter takes the pragmatic path — it
// exposes an HTMX extension (`hx-ext="wasmos"`) that hijacks command-
// bearing elements via HTMX's own attribute + event triggers, and lets
// wasmos:ui's patch pump keep the DOM authoritative. HTMX's declarative
// `hx-trigger` / attribute-driven ergonomics survive; the transport
// swaps HTTP for @wasmos/sdk.
//
// Public surface:
//   registerWasmosExtension(htmx?) — install the extension into the
//     htmx.org global (or a passed-in reference). Idempotent.
//
//   mountWasmosView(root, config) — imperative helper for consumers
//     that would rather skip HTMX's extension machinery and drive the
//     session directly. Returns a handle with a `dispose()` method.
//
// Per docs/wasmos-ecosystem-strategy.md: WasmOS is the platform,
// React/Vue/Svelte/Angular/HTMX are peer adapters over @wasmos/sdk.
// See D-004 (Projection<T>) + D-005 (mountViewIdempotent). D-007 records
// why some frameworks (e.g. Datastar) get no adapter.

import type { MountRequest, PayloadField, ViewParameter } from "@wasmos/protocol";
import type { ViewConnection } from "@wasmos/sdk";
import { shared as sharedWasmOSBrowser } from "@wasmos/sdk";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump, buildCommand } from "@wasmos/elena";

export interface WasmosViewConfig {
    component: string;
    projection: string;
    parameters?: Record<string, string>;
    /**
     * Event types to delegate on the root element (default: `["click"]`).
     * Elements matching `[data-wasmos-command]` or `[hx-wasmos-command]`
     * inside the root get dispatched on these events.
     */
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

const COMMAND_ATTRS = [
    "data-wasmos-command",
    "hx-wasmos-command",
] as const;

/**
 * Delegated event handler: reuses @wasmos/elena's `buildCommand`
 * (which resolves `data-wasmos-command`), then falls back to the
 * HTMX-flavoured `hx-wasmos-command` attribute so consumers can pick
 * whichever naming feels native to their template.
 */
function makeCommandHandler(
    host: HTMLElement,
    sessionRef: { current: ViewConnection | null },
    onError: (err: unknown) => void,
): (event: Event) => void {
    return (event) => {
        const sess = sessionRef.current;
        if (!sess) return;
        const target = event.target;
        if (!(target instanceof Element)) return;

        // Try `data-wasmos-command` first (matches @wasmos/elena +
        // @wasmos/dom-patcher's node ID convention).
        const cmd = buildCommand(host, event, sess.viewId);
        if (cmd) {
            sess.command(cmd).catch(onError);
            return;
        }

        // Fall back to `hx-wasmos-command`.
        for (const attr of COMMAND_ATTRS) {
            const el = target.closest(`[${attr}]`);
            if (!(el instanceof HTMLElement)) continue;
            if (!host.contains(el)) continue;
            const name = el.getAttribute(attr);
            if (!name) continue;
            const payload = extractHtmxPayload(el);
            void sess
                .command({
                    view: sess.viewId,
                    name,
                    target: el.getAttribute("data-wasmos-node") ?? undefined,
                    payload,
                    expectedVersion: undefined,
                    idempotencyKey: idempotencyKey(),
                })
                .catch(onError);
            return;
        }
    };
}

function extractHtmxPayload(el: HTMLElement): PayloadField[] {
    const fields: PayloadField[] = [];
    for (const attr of Array.from(el.attributes)) {
        const name = attr.name;
        // hx-wasmos-arg:<name>=... — declarative payload fields with
        // integer-prefix hint. Consumers who want text-only can use
        // data-* which @wasmos/elena already handles.
        const argPrefix = "hx-wasmos-arg:";
        if (!name.startsWith(argPrefix)) continue;
        const fieldName = name.slice(argPrefix.length);
        const raw = attr.value;
        const asInt = /^-?\d+$/.test(raw);
        if (asInt) {
            fields.push({
                name: fieldName,
                value: { tag: "integer", val: BigInt(raw) },
            });
        } else {
            fields.push({
                name: fieldName,
                value: { tag: "text", val: raw },
            });
        }
    }
    return fields;
}

function idempotencyKey(): string {
    const c = (globalThis as { crypto?: { randomUUID?: () => string } }).crypto;
    if (c?.randomUUID) return c.randomUUID();
    return `${Date.now().toString(16)}-${Math.random().toString(16).slice(2)}`;
}

/**
 * Mount a wasmos view on `root`. Owns the subtree under `root` (the
 * DomPatcher replaces its innerHTML with the guest's snapshot).
 * Command dispatch works through `data-wasmos-command` OR
 * `hx-wasmos-command` on descendants; both delegate on `click`
 * (override with `commandEvents`).
 */
export function mountWasmosView(
    root: HTMLElement,
    config: WasmosViewConfig,
): WasmosViewHandle {
    const events = config.commandEvents ?? ["click"];
    const sessionRef: { current: ViewConnection | null } = { current: null };
    const onError = config.onError ??
        // eslint-disable-next-line no-console
        ((err) => console.error("[wasmos-htmx]", err));

    let cancelled = false;
    let patcher: DomPatcher | null = null;
    const abort = new AbortController();
    const handler = makeCommandHandler(root, sessionRef, onError);
    for (const t of events) root.addEventListener(t, handler);

    const key = JSON.stringify({ c: config.component, p: config.projection, params: config.parameters });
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

// Minimal HTMX-extension shape. Kept structural (no type dependency
// on htmx.org) so the package doesn't force a peer type install.
interface HtmxLike {
    defineExtension(name: string, ext: HtmxExtension): void;
}

interface HtmxExtension {
    init?(): void;
    onEvent?(name: string, evt: Event): boolean | void;
}

interface HtmxNodeEvent extends Event {
    target: EventTarget | null;
    detail?: { elt?: HTMLElement };
}

const MOUNTED_ATTR = "data-wasmos-mounted";
const HTMX_EXT_ATTR = "hx-ext";
const COMPONENT_ATTR = "hx-wasmos-component";
const PROJECTION_ATTR = "hx-wasmos-projection";

function readWasmosConfigFromEl(el: HTMLElement): WasmosViewConfig | null {
    const component = el.getAttribute(COMPONENT_ATTR);
    const projection = el.getAttribute(PROJECTION_ATTR);
    if (!component || !projection) return null;
    const parameters: Record<string, string> = {};
    for (const attr of Array.from(el.attributes)) {
        const prefix = "hx-wasmos-param:";
        if (attr.name.startsWith(prefix)) {
            parameters[attr.name.slice(prefix.length)] = attr.value;
        }
    }
    return { component, projection, parameters };
}

const handles = new WeakMap<HTMLElement, WasmosViewHandle>();

/**
 * Install a `wasmos` HTMX extension. Elements carrying `hx-ext="wasmos"`
 * plus `hx-wasmos-component` + `hx-wasmos-projection` get a wasmos
 * session mounted on `htmx:load`. Command dispatch flows through the
 * shared `makeCommandHandler` — `data-wasmos-command` and
 * `hx-wasmos-command` are both accepted.
 *
 * Pass a htmx-like reference; falls back to `window.htmx` if omitted.
 * Idempotent — the extension is defined once and reused on subsequent
 * calls.
 */
export function registerWasmosExtension(htmx?: HtmxLike): void {
    const target = htmx ?? (globalThis as { htmx?: HtmxLike }).htmx;
    if (!target) {
        throw new Error(
            "[wasmos-htmx] no htmx global found — pass htmx explicitly or ensure htmx.org is loaded first",
        );
    }
    if ((target as unknown as { __wasmosInstalled?: boolean }).__wasmosInstalled) {
        return;
    }
    (target as unknown as { __wasmosInstalled?: boolean }).__wasmosInstalled = true;

    target.defineExtension("wasmos", {
        onEvent(name: string, evt: Event): boolean | void {
            if (name !== "htmx:load") return;
            const detail = (evt as HtmxNodeEvent).detail;
            const el = detail?.elt;
            if (!(el instanceof HTMLElement)) return;
            tryMount(el);
            // Also scan descendants — htmx:load fires for the swapped
            // subtree root, not each element.
            const scoped = el.querySelectorAll<HTMLElement>(
                `[${HTMX_EXT_ATTR}~="wasmos"]`,
            );
            scoped.forEach(tryMount);
        },
    });
}

function tryMount(el: HTMLElement): void {
    if (!el.matches(`[${HTMX_EXT_ATTR}~="wasmos"]`)) return;
    if (el.hasAttribute(MOUNTED_ATTR)) return;
    const cfg = readWasmosConfigFromEl(el);
    if (!cfg) return;
    el.setAttribute(MOUNTED_ATTR, "");
    const handle = mountWasmosView(el, cfg);
    handles.set(el, handle);
}
