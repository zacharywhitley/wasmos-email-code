// @ts-ignore — peer dep, resolved by consumers at runtime; not
// installed in this workspace during Phase 1 build.
import { nothing } from "@elenajs/core";

// @ts-ignore — parallel work: @wasmos/sdk dist not built yet.
import { shared as sharedWasmOSBrowser } from "@wasmos/sdk";
// @ts-ignore — parallel work: @wasmos/sdk dist not built yet.
import type { ViewConnection } from "@wasmos/sdk";

// @ts-ignore — parallel work: @wasmos/dom-patcher dist not built yet.
import { DomPatcher } from "@wasmos/dom-patcher";

// @ts-ignore — parallel work: @wasmos/protocol dist not built yet.
import type { MountRequest, ViewParameter } from "@wasmos/protocol";

import { installEventDelegation } from "./dispatch.js";
import { startPump } from "./pump.js";

/**
 * Static configuration declared on a class using the WasmOSView mixin.
 * Read once at `connectedCallback` time.
 */
export interface WasmOSViewConfig {
    /** Component identifier passed to mount-request.component. */
    component: string;
    /** Projection selector passed to mount-request.projection. */
    projection: string;
    /**
     * Event types delegated at the host. A single listener is
     * installed per type; `data-wasmos-command` on any descendant
     * decides whether to dispatch. Default: `["click"]`.
     */
    commandEvents?: string[];
    /** Optional mount parameters, sent as ViewParameter[]. */
    parameters?: Record<string, string>;
}

const DEFAULT_COMMAND_EVENTS = ["click"];
const MAX_ERROR_ATTR_LEN = 200;

interface WasmOSHost extends HTMLElement {
    // These are Elena-provided; declared here so TS accepts
    // super.connectedCallback() / super.disconnectedCallback() calls
    // through the mixin chain without pulling in @elenajs/core types.
    connectedCallback?(): void;
    disconnectedCallback?(): void;
    render?(): unknown;
}

/**
 * WasmOSView — Elena-compatible mixin that binds a custom element to
 * a wasmos:ui reactive view session.
 *
 * Usage:
 *   class TaskList extends WasmOSView(Elena(HTMLElement)) {
 *     static tagName = "task-list";
 *     static wasmos = { component: "sha256:...", projection: "tasks" };
 *   }
 *   TaskList.define();
 *
 * The mixin:
 * - Returns `nothing` from `render()` so Elena's `_applyRender`
 *   short-circuits and never mutates the DOM — wasmos owns the light-
 *   DOM subtree uncontested.
 * - Delegates configured event types on the host, translating
 *   `[data-wasmos-command]` clicks into typed commands.
 * - Applies patches from the session stream via `DomPatcher`.
 * - Does NOT detach the session on disconnect (O5 policy is `detach`
 *   — the runtime keeps the session addressable, sweeper handles GC).
 * - Does NOT call `.define()` — the consumer class does that.
 */
export function WasmOSView<T extends CustomElementConstructor>(Base: T): T {
    class WasmOSViewImpl extends (Base as CustomElementConstructor) {
        #session: ViewConnection | null = null;
        #patcher: DomPatcher | null = null;
        #pumpAbort: AbortController | null = null;
        #tearDownDelegation: (() => void) | null = null;
        #connected = false;

        // Elena short-circuits DOM mutation when render() returns
        // `nothing`. Wasmos owns the subtree; Elena stays out.
        render(): unknown {
            return nothing;
        }

        async connectedCallback(): Promise<void> {
            const superFn = (Base.prototype as WasmOSHost).connectedCallback;
            if (typeof superFn === "function") {
                superFn.call(this as unknown as WasmOSHost);
            }
            this.#connected = true;

            const cfg = readConfig(this.constructor);
            const events = cfg.commandEvents ?? DEFAULT_COMMAND_EVENTS;

            const host = this as unknown as HTMLElement;
            host.setAttribute("wasmos-pending", "");

            try {
                const handle = await sharedWasmOSBrowser();
                if (!this.#connected) {
                    // Element was disconnected mid-mount. Bail cleanly;
                    // the sweeper will reap the session.
                    return;
                }

                const req: MountRequest = {
                    component: cfg.component,
                    projection: cfg.projection,
                    parameters: paramsToWire(cfg.parameters),
                    continuation: undefined,
                    instanceName: undefined,
                };
                const session = (await handle.mountView(req)) as ViewConnection;
                this.#session = session;

                if (!this.#connected) {
                    // Same race — session established but we're gone.
                    // TODO(phase1-followup): drop the session
                    // explicitly if the sweeper's default retention is
                    // too long for hot navigation churn.
                    return;
                }

                const snapshot = await session.snapshot();
                this.#patcher = DomPatcher.mount(host, snapshot);

                this.#pumpAbort = new AbortController();
                void startPump(
                    session,
                    this.#patcher,
                    this.#pumpAbort.signal,
                    (result) => {
                        // Version gap or other non-fatal patch result.
                        // TODO(phase1-followup): trigger session
                        // .resynchronize() and re-mount the patcher.
                        setError(host, `patch: ${result.kind}`);
                    },
                    (err) => setError(host, describeError(err)),
                );

                this.#tearDownDelegation = installEventDelegation(
                    host,
                    session,
                    events,
                    (err) => setError(host, describeError(err)),
                );

                host.removeAttribute("wasmos-pending");
                host.setAttribute("wasmos-connected", "");
            } catch (err) {
                host.removeAttribute("wasmos-pending");
                setError(host, describeError(err));
            }
        }

        disconnectedCallback(): void {
            this.#connected = false;

            this.#pumpAbort?.abort();
            this.#pumpAbort = null;

            this.#tearDownDelegation?.();
            this.#tearDownDelegation = null;

            this.#patcher?.teardown();
            this.#patcher = null;

            // O5 policy = `detach`: leave the session addressable on
            // the runtime side. Do NOT call session.detach() here —
            // the runtime's sweeper reaps after retain_after_detach.
            // A cached #session reference is kept for a future resume
            // hook (Phase 4+); the current code path never re-attaches
            // within a single element instance's lifetime.

            const host = this as unknown as HTMLElement;
            host.removeAttribute("wasmos-connected");
            host.setAttribute("wasmos-disconnected", "");

            const superFn = (Base.prototype as WasmOSHost).disconnectedCallback;
            if (typeof superFn === "function") {
                superFn.call(this as unknown as WasmOSHost);
            }
        }
    }
    return WasmOSViewImpl as unknown as T;
}

function readConfig(ctor: unknown): WasmOSViewConfig {
    const cfg = (ctor as { wasmos?: WasmOSViewConfig }).wasmos;
    if (!cfg || typeof cfg !== "object") {
        throw new Error(
            "WasmOSView: constructor is missing `static wasmos = { component, projection }`",
        );
    }
    if (typeof cfg.component !== "string" || !cfg.component) {
        throw new Error("WasmOSView: static wasmos.component must be a non-empty string");
    }
    if (typeof cfg.projection !== "string" || !cfg.projection) {
        throw new Error("WasmOSView: static wasmos.projection must be a non-empty string");
    }
    return cfg;
}

function paramsToWire(params: Record<string, string> | undefined): ViewParameter[] {
    if (!params) return [];
    return Object.entries(params).map(([name, value]) => ({ name, value }));
}

function describeError(err: unknown): string {
    if (err instanceof Error) return err.message;
    if (typeof err === "string") return err;
    try {
        return JSON.stringify(err);
    } catch {
        return String(err);
    }
}

function setError(host: HTMLElement, message: string): void {
    const truncated =
        message.length > MAX_ERROR_ATTR_LEN
            ? `${message.slice(0, MAX_ERROR_ATTR_LEN - 1)}…`
            : message;
    host.setAttribute("wasmos-error", truncated);
    host.removeAttribute("wasmos-connected");
}
