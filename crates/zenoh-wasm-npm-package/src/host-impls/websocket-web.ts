// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Web WebSocket binding — uses `globalThis.WebSocket`.
//
// Works out-of-the-box on:
//   * browsers (Chrome, Firefox, Safari, Edge)
//   * Deno (all versions)
//   * Node.js ≥ 22.4 (undici-backed global WebSocket, stable, unflagged)
//   * Node.js 22.0..22.3 (needs --experimental-websocket)
//
// Fails at import time on older Node — use `./websocket-ws` instead
// (backed by the `ws` npm package).

/**
 * WebSocket binding shape. Every binding provides a class-like
 * constructor that the Session wrapper uses to open a socket, then
 * hands to the vendored host-impl.
 */
export interface WebSocketBinding {
    /**
     * Human-readable name — reported in error messages if the binding
     * fails to satisfy the WHATWG shape.
     */
    readonly name: string;
    /**
     * Ensure the binding is ready. May install globals (e.g. the `ws`
     * binding sets `globalThis.WebSocket` if absent), lazy-import the
     * `ws` package, or otherwise prepare.
     */
    prepare(): Promise<void>;
    /**
     * Construct a WebSocket. Signature matches WHATWG
     * `new WebSocket(url, [protocols])`.
     */
    connect(url: string, protocols?: string | string[]): WebSocketLike;
}

/**
 * The subset of WHATWG WebSocket the vendored host-impl and Session
 * wrapper actually use. Deliberately narrower than `WebSocket` — every
 * binding must satisfy this, but nothing more.
 */
export interface WebSocketLike {
    binaryType: string;
    readyState: number;
    addEventListener(type: string, listener: (evt: unknown) => void, opts?: { once?: boolean }): void;
    removeEventListener(type: string, listener: (evt: unknown) => void): void;
    send(data: Uint8Array | ArrayBuffer): void;
    close(code?: number, reason?: string): void;
}

/** Backing binding: `globalThis.WebSocket`. */
export const webSocketBinding: WebSocketBinding = {
    name: 'web',
    async prepare(): Promise<void> {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const g = globalThis as any;
        if (typeof g.WebSocket !== 'function') {
            throw new Error(
                '[@tegmentum/zenoh-wasm] globalThis.WebSocket is not available. ' +
                    'Options: (a) use Node.js ≥ 22.4 (built-in undici WebSocket); ' +
                    "(b) pass { wsBinding: 'ws' } to opt into the `ws` npm package; " +
                    '(c) polyfill globalThis.WebSocket yourself before calling Session.open.',
            );
        }
    },
    connect(url: string, protocols?: string | string[]): WebSocketLike {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const Ctor = (globalThis as any).WebSocket as new (
            url: string,
            protocols?: string | string[],
        ) => WebSocketLike;
        return new Ctor(url, protocols);
    },
};
