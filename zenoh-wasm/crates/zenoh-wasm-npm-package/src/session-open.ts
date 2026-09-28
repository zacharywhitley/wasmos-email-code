// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 74 — session-split. Session-open flow: pre-connect
// WebSockets, register with the host-impl, then hand off to the
// raw session's `open`. Extracted from the historical `session.ts`
// so the class shell stays under 1000 lines.

import { isRawConfig, serializeConfig, type SessionConfig, type RawConfig } from './config.js';
import { loadRaw, type RawSession } from './raw.js';
import { ZenohSessionError, wrapSessionError } from './errors.js';
import { webSocketBinding, type WebSocketBinding, type WebSocketLike } from './host-impls/websocket-web.js';
import { wsPackageBinding } from './host-impls/websocket-ws.js';
import type { OpenOptions, WebSocketBindingChoice } from './session-types.js';

/** @internal — preconnect-open timeout when the caller doesn't override. */
export const DEFAULT_PRECONNECT_TIMEOUT_MS = 10000;

/**
 * @internal — the raw session-open flow, factored out so both
 * `Session.open` and the reconnect state machine can share it.
 *
 * Returns both the RawSession and the list of underlying WebSockets
 * (one per ext/ endpoint). The Session wrapper needs the WebSocket
 * references to hook `close` listeners for the reconnect state
 * machine — the host-impl consumes them (removes them from its
 * preconnected map) after `Socket.connect(url)` runs, so we need to
 * capture the references BEFORE the guest reaches for them.
 */
export async function openRawSession(
    config: SessionConfig | RawConfig,
    options: OpenOptions,
): Promise<{ raw: RawSession; sockets: Array<{ url: string; ws: WebSocketLike }> }> {
    const configJson5 = isRawConfig(config) ? config.configJson5 : serializeConfig(config);
    const binding = await resolveBinding(options.wsBinding ?? 'auto');
    await binding.prepare();

    // Apply consumer-supplied wake-interval override before any
    // Socket construction — the host-impl reads the module-level
    // WAKE_FIXED_MS at Socket ctor time.
    await applyWakeInterval(options);

    const endpoints = getExtEndpoints(config);
    const preconnectTimeoutMs = options.preconnectTimeoutMs ?? DEFAULT_PRECONNECT_TIMEOUT_MS;
    const raw = await loadRaw();

    const opened: Array<{ url: string; ws: WebSocketLike }> = [];
    try {
        for (const url of endpoints) {
            const ws = binding.connect(url);
            (ws as WebSocketLike).binaryType = 'arraybuffer';
            await waitForOpen(ws, url, preconnectTimeoutMs);
            await registerWithHostImpl(url, ws);
            opened.push({ url, ws });
        }
    } catch (e) {
        for (const { ws } of opened) {
            try { ws.close(1000); } catch { /* ignore */ }
        }
        throw new ZenohSessionError(
            'connect-failed',
            `preconnect failed: ${(e as Error).message ?? String(e)}`,
            e,
        );
    }

    try {
        const rawSession = await raw.open(configJson5);
        return { raw: rawSession, sockets: opened };
    } catch (e) {
        for (const { ws } of opened) {
            try { ws.close(1000); } catch { /* ignore */ }
        }
        throw wrapSessionError(e);
    }
}

async function resolveBinding(choice: WebSocketBindingChoice): Promise<WebSocketBinding> {
    if (typeof choice === 'object') return choice;
    if (choice === 'web') return webSocketBinding;
    if (choice === 'ws') return wsPackageBinding;
    // auto: pick web if globalThis.WebSocket, else ws
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    if (typeof (globalThis as any).WebSocket === 'function') return webSocketBinding;
    return wsPackageBinding;
}

function getExtEndpoints(config: SessionConfig | RawConfig): string[] {
    if (isRawConfig(config)) {
        // Best-effort JSON parse to find ext/ endpoints. Non-fatal
        // if the JSON5 has features (comments etc.) that JSON.parse
        // rejects — we just skip preconnect in that case, and the
        // consumer must call `registerPreconnected` themselves.
        try {
            const parsed = JSON.parse(config.configJson5) as SessionConfig;
            return getExtEndpoints(parsed);
        } catch {
            return [];
        }
    }
    const raw = config.connect?.endpoints ?? [];
    return raw
        .filter((e): e is string => typeof e === 'string')
        .filter((e) => e.startsWith('ext/'))
        .map((e) => e.slice('ext/'.length));
}

function waitForOpen(ws: WebSocketLike, url: string, timeoutMs: number): Promise<void> {
    return new Promise((resolve, reject) => {
        // eslint-disable-next-line prefer-const
        let onOpen: (evt: unknown) => void;
        // eslint-disable-next-line prefer-const
        let onError: (evt: unknown) => void;
        const timer = setTimeout(() => {
            ws.removeEventListener('open', onOpen);
            ws.removeEventListener('error', onError);
            try { ws.close(); } catch { /* ignore */ }
            reject(new Error(`WebSocket open to ${url} timed out after ${timeoutMs} ms`));
        }, timeoutMs);
        onOpen = () => {
            clearTimeout(timer);
            ws.removeEventListener('error', onError);
            resolve();
        };
        onError = (e: unknown) => {
            clearTimeout(timer);
            ws.removeEventListener('open', onOpen);
            const detail = (e && typeof e === 'object' && 'message' in e)
                ? (e as { message?: string }).message
                : (e && typeof e === 'object' && 'type' in e)
                    ? (e as { type?: string }).type
                    : 'unknown';
            reject(new Error(`WebSocket open to ${url} failed: ${detail}`));
        };
        ws.addEventListener('open', onOpen, { once: true });
        ws.addEventListener('error', onError, { once: true });
    });
}

/**
 * @internal — apply a consumer-supplied `wakeInterval` to the
 * host-impl before we open any sockets. The host-impl is a
 * module-level singleton (one per process), so this pins the
 * interval for every subsequently-constructed Socket regardless of
 * which Session created it. Idempotent when called with the same
 * value; ignored when `wakeInterval` is undefined.
 */
async function applyWakeInterval(options: OpenOptions): Promise<void> {
    if (options.wakeInterval === undefined) return;
    if (
        !Number.isFinite(options.wakeInterval)
        || options.wakeInterval <= 0
    ) {
        throw new ZenohSessionError(
            'other',
            `bad wakeInterval ${options.wakeInterval} (must be a positive number)`,
            null,
        );
    }
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const mod = (await import('../runtime/host-impl/websocket.js' as any)) as {
        setFixedWakeIntervalMs(ms: number): void;
    };
    mod.setFixedWakeIntervalMs(options.wakeInterval);
}

async function registerWithHostImpl(url: string, ws: WebSocketLike): Promise<void> {
    // Lazy-import — same package-layout invariant as loadRaw().
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const mod = (await import('../runtime/host-impl/websocket.js' as any)) as {
        registerPreconnected(url: string, ws: WebSocketLike): void;
    };
    mod.registerPreconnected(url, ws);
}
