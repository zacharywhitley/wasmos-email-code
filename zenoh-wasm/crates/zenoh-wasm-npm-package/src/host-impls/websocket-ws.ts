// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// `ws` npm package binding — for older Node (< 22.4) where global
// WebSocket is unavailable or requires an experimental flag.
//
// The `ws` package's `WebSocket` class implements the WHATWG
// EventTarget interface (addEventListener/removeEventListener) in
// addition to Node's EventEmitter shape. With `binaryType =
// 'arraybuffer'` set, `MessageEvent.data` is a Node `Buffer` in older
// releases — the vendored host-impl handles that via
// `ArrayBuffer.isView(data)` (a Buffer IS an ArrayBufferView), so no
// extra normalization is needed here.
//
// Peer-dep policy: `ws` is a peer OPTIONAL dep — consumers install it
// themselves only if they need the older-Node path. This keeps the
// package's install-time surface at zero required native deps.

import type { WebSocketBinding, WebSocketLike } from './websocket-web.js';

// Cached ws-package ctor from prepare(). Kept in closure so connect()
// always uses it, even on Node 22+ where globalThis.WebSocket exists.
// The pre-M70 version of this module read globalThis.WebSocket at
// connect() time — that falls back to Node's undici built-in WebSocket
// (which has a `#onSocketClose` TypeError race against zenoh's
// ws-transport handshake on Node ≥ 22.4). Explicit `wsBinding: 'ws'`
// must therefore reach the `ws` package unconditionally.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
let cachedWsCtor: (new (url: string, protocols?: string | string[]) => WebSocketLike) | undefined;

/** Backing binding: `ws` npm package. */
export const wsPackageBinding: WebSocketBinding = {
    name: 'ws',
    async prepare(): Promise<void> {
        if (cachedWsCtor) return;
        let mod: { WebSocket?: unknown; default?: unknown };
        try {
            // Dynamic-import with a computed specifier so TS does not
            // treat this as a static module dependency (`ws` is a peer
            // optional — most consumers never install it). The
            // specifier is opaque to TS's resolver at build time.
            const wsSpec = 'ws';
            mod = (await import(/* @vite-ignore */ /* webpackIgnore: true */ wsSpec)) as {
                WebSocket?: unknown;
                default?: unknown;
            };
        } catch (e) {
            throw new Error(
                '[@tegmentum/zenoh-wasm] the `ws` npm package is not installed. ' +
                    "Install it with `npm install ws` (peer optional), or use { wsBinding: 'web' } " +
                    'on Node ≥ 22.4 / browsers / Deno.',
            );
        }
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const WsCtor = (mod as any).WebSocket ?? (mod as any).default;
        if (typeof WsCtor !== 'function') {
            throw new Error(
                '[@tegmentum/zenoh-wasm] the `ws` package did not expose a WebSocket constructor. ' +
                    'Package version mismatch? Expected `ws@^8` or later.',
            );
        }
        cachedWsCtor = WsCtor;
        // Polyfill globalThis.WebSocket ONLY when nothing else has set
        // it — this keeps the vendored host-impl's `WebSocket.OPEN`
        // reference working when consumers use the built-in browser
        // WebSocket. When globalThis.WebSocket already exists (Node
        // 22+), we deliberately don't override it — but we still use
        // OUR cached WsCtor in connect() below, so `wsBinding: 'ws'`
        // reaches the `ws` package regardless.
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const g = globalThis as any;
        if (typeof g.WebSocket !== 'function') {
            g.WebSocket = WsCtor;
        }
    },
    connect(url: string, protocols?: string | string[]): WebSocketLike {
        if (!cachedWsCtor) {
            throw new Error(
                '[@tegmentum/zenoh-wasm] wsPackageBinding.connect() called before prepare(). ' +
                    'This is a wrapper bug — file an issue.',
            );
        }
        return new cachedWsCtor(url, protocols);
    },
};
