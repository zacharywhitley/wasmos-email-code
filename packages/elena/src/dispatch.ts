// @ts-ignore — parallel work: @wasmos/protocol dist not built yet.
import type { PayloadField, UiCommand, Version } from "@wasmos/protocol";

// @ts-ignore — parallel work: @wasmos/browser dist not built yet.
import type { ViewConnection } from "@wasmos/browser";

const NODE_ATTR = "data-wasmos-node";
const COMMAND_ATTR = "data-wasmos-command";

const RESERVED_DATA_KEYS = new Set(["wasmosCommand", "wasmosNode"]);

function idempotencyKey(): string {
    const c = (globalThis as { crypto?: { randomUUID?: () => string } }).crypto;
    if (c?.randomUUID) {
        return c.randomUUID();
    }
    // Fallback for test environments without WebCrypto. Uniqueness is
    // per-page — collision probability across a single session's
    // command volume is negligible for a Phase 1 demo.
    const rand = () => Math.floor(Math.random() * 0xffffffff).toString(16).padStart(8, "0");
    return `${Date.now().toString(16)}-${rand()}-${rand()}`;
}

/**
 * Extract every `data-*` attribute (other than the reserved
 * `data-wasmos-command` and `data-wasmos-node`) as a typed payload
 * field. Phase 1 encodes every value as `leaf-value::text`; future
 * work can add type hints (numeric-prefix, JSON attribute values,
 * etc.).
 */
function extractPayload(el: HTMLElement): PayloadField[] {
    const fields: PayloadField[] = [];
    for (const key of Object.keys(el.dataset)) {
        if (RESERVED_DATA_KEYS.has(key)) continue;
        const value = el.dataset[key];
        if (value === undefined) continue;
        // dataset keys are already camelCase-normalized; the projection
        // sees them verbatim. If a kebab-case key matters, the guest
        // can normalize.
        fields.push({ name: key, value: { tag: "text", val: value } });
    }
    return fields;
}

/**
 * Build a command request from a DOM event captured on the host.
 * Returns `null` when the event does not originate from a
 * command-bearing element inside `host`.
 */
export function buildCommand(
    host: HTMLElement,
    event: Event,
    viewId: string,
): UiCommand | null {
    const target = event.target;
    if (!(target instanceof Element)) return null;
    const commandEl = target.closest(`[${COMMAND_ATTR}]`);
    if (!(commandEl instanceof HTMLElement)) return null;
    // Guard: the command element must live inside the host. Prevents
    // an unrelated ancestor bubbling into us if the host is nested
    // inside another wasmos view.
    if (!host.contains(commandEl)) return null;

    const name = commandEl.getAttribute(COMMAND_ATTR);
    if (!name) return null;

    const nodeAttr = commandEl.getAttribute(NODE_ATTR);
    return {
        view: viewId,
        name,
        target: nodeAttr ?? undefined,
        payload: extractPayload(commandEl),
        expectedVersion: undefined as Version | undefined,
        idempotencyKey: idempotencyKey(),
    };
}

/**
 * Install one delegated event handler per `commandEvents` type on the
 * host. Returns a teardown function.
 */
export function installEventDelegation(
    host: HTMLElement,
    session: ViewConnection,
    commandEvents: string[],
    onError: (err: unknown) => void,
): () => void {
    const handler = (event: Event) => {
        const cmd = buildCommand(host, event, session.viewId);
        if (!cmd) return;
        // Fire and forget; the authoritative effect arrives via the
        // patch pump. Errors surface via onError so the mixin can log
        // + set wasmos-error without swallowing.
        session.command(cmd).catch(onError);
    };

    for (const type of commandEvents) {
        host.addEventListener(type, handler);
    }
    return () => {
        for (const type of commandEvents) {
            host.removeEventListener(type, handler);
        }
    };
}
