// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Session — the top-level entry point. Wraps the raw jco session
// namespace with an ergonomic surface:
//
//   * Config: takes a JS object (SessionConfig), serializes to JSON5
//     via `JSON.stringify` (JSON is a subset of JSON5).
//   * WebSocket wiring: opens a WebSocket per `ext/<url>` endpoint,
//     awaits `open`, calls the vendored host-impl's
//     `registerPreconnected(url, ws)` — consumer never sees this.
//   * Payloads: `put` accepts `string | Uint8Array` (strings are UTF-8
//     encoded via TextEncoder).
//   * Errors: wrapped as `ZenohSessionError` (Error subclass with
//     `.tag`) instead of raw jco `{ tag: '...', val: '...' }` objects.
//   * Async iteration: `subscribe` returns a `Subscription` that
//     implements `AsyncIterable<Sample>`.
//
// The consumer surface deliberately does not expose:
//   * jco transpile flags — the package ships a pre-transpiled artifact.
//   * The raw WIT resource types (Session, Subscription, Link) — those
//     have `private constructor` which is inconvenient in library code.
//   * The `option<sample>` polling loop — the async iterator hides it.
//   * The JSON5 serialization step — the wrapper does it.
//   * The `link-network::connect` semantics — the wrapper preconnects
//     WebSockets and hands them to the guest via registerPreconnected.

import { isRawConfig, serializeConfig, type QueryConsolidation, type SessionConfig, type RawConfig } from './config.js';
import { loadRaw, type RawSession } from './raw.js';
import { Subscription, type SubscriptionOptions } from './subscription.js';
import { Queryable, type QueryableOptions } from './queryable.js';
import { ReplyStream, type ReplyStreamOptions } from './reply-stream.js';
import { wrapAsync, wrapSessionError, ZenohSessionError } from './errors.js';
import { webSocketBinding, type WebSocketBinding, type WebSocketLike } from './host-impls/websocket-web.js';
import { wsPackageBinding } from './host-impls/websocket-ws.js';

/**
 * WebSocket binding selection. `'web'` uses `globalThis.WebSocket`;
 * `'ws'` uses the `ws` npm package (peer optional); `'auto'` picks
 * `web` if `globalThis.WebSocket` is present, else falls back to
 * `ws`. Pass a `WebSocketBinding` object for full custom control
 * (e.g. Deno's socket implementation, a mock for tests).
 */
export type WebSocketBindingChoice = 'auto' | 'web' | 'ws' | WebSocketBinding;

/** Options for `Session.open`. */
export interface OpenOptions {
    /**
     * How to construct the WebSocket for `ext/<url>` endpoints.
     * Default `'auto'`.
     */
    wsBinding?: WebSocketBindingChoice;
    /**
     * Timeout in milliseconds for each preconnect open. Default
     * 10000 (10 seconds). Applied per endpoint independently; total
     * connect budget is `preconnectTimeoutMs * endpoints.length`.
     */
    preconnectTimeoutMs?: number;
}

const DEFAULT_PRECONNECT_TIMEOUT_MS = 10000;

/**
 * A live Zenoh session. Create via `Session.open(config)`; publish
 * with `put`; subscribe with `subscribe`; tear down with `close`.
 * All methods are async — the underlying wasm is JSPI-suspending.
 *
 * @example
 * ```ts
 * import { Session } from '@tegmentum/zenoh-wasm';
 *
 * const sess = await Session.open({
 *     mode: 'client',
 *     connect: { endpoints: ['ext/ws://127.0.0.1:7447'] },
 * });
 *
 * const sub = await sess.subscribe('demo/**');
 * await sess.put('demo/hello', 'world');
 *
 * for await (const sample of sub) {
 *     console.log(sample.keyExpr, new TextDecoder().decode(sample.payload));
 *     break;
 * }
 *
 * await sub.close();
 * await sess.close();
 * ```
 */
export class Session {
    /** @internal — kept for advanced consumers that need to reach the raw shape. */
    readonly raw: RawSession;
    private closed = false;

    /** @internal — construct via `Session.open`. */
    private constructor(raw: RawSession) {
        this.raw = raw;
    }

    /**
     * Open a new Zenoh session.
     *
     * The `config` argument is either a `SessionConfig` object
     * (typical) or `{ configJson5: '...' }` (escape hatch for
     * hand-crafted JSON5 with comments etc.).
     *
     * For each `ext/<url>` endpoint in `connect.endpoints`, this
     * function opens a WebSocket to `<url>`, awaits its `open`
     * event, and registers it with the vendored host-impl so the
     * guest's `link-network::connect(url)` call returns it. If any
     * endpoint fails to open within the timeout, the whole `open`
     * fails.
     *
     * @throws ZenohSessionError with `.tag === 'connect-failed'` on
     * transport failures, `.tag === 'config-parse'` on config
     * errors, `.tag === 'other'` on anything else.
     */
    static async open(
        config: SessionConfig | RawConfig,
        options: OpenOptions = {},
    ): Promise<Session> {
        const configJson5 = isRawConfig(config) ? config.configJson5 : serializeConfig(config);
        const binding = await resolveBinding(options.wsBinding ?? 'auto');
        await binding.prepare();

        // Preconnect each ext/ endpoint. Non-ext endpoints (ws/, tcp/,
        // etc.) pass through — the composed .wasm's link factory would
        // handle them if supported, else the session open call fails.
        const endpoints = getExtEndpoints(config);
        const preconnectTimeoutMs = options.preconnectTimeoutMs ?? DEFAULT_PRECONNECT_TIMEOUT_MS;

        // Lazy-import the raw jco module — this warms JSPI and loads
        // the ~7 MiB wasm.
        const raw = await loadRaw();

        // Preconnect each ext/ endpoint. If any fails, we close the
        // ones that succeeded (best-effort) and propagate the error.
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

        let rawSession: RawSession;
        try {
            rawSession = await raw.open(configJson5);
        } catch (e) {
            // Tear down any preconnected sockets since the session
            // never took ownership.
            for (const { ws } of opened) {
                try { ws.close(1000); } catch { /* ignore */ }
            }
            throw wrapSessionError(e);
        }

        return new Session(rawSession);
    }

    /**
     * Publish `payload` on `keyExpr`. Strings are UTF-8 encoded via
     * TextEncoder. Returns once the message enters the local send
     * queue; does NOT wait for peer acknowledgement (matches upstream
     * Zenoh's `session.put(...).await` semantics).
     */
    async put(keyExpr: string, payload: Uint8Array | string): Promise<void> {
        if (this.closed) {
            throw new ZenohSessionError('already-closed', 'session already closed', null);
        }
        const bytes = typeof payload === 'string'
            ? new TextEncoder().encode(payload)
            : payload;
        await wrapAsync(async () => await this.raw.put(keyExpr, bytes));
    }

    /**
     * Declare a subscription on `keyExpr` (a possibly-wildcarded
     * selector, e.g. `demo/**`). Returns a `Subscription` — see
     * `Subscription` for the async-iterable API.
     */
    async subscribe(keyExpr: string, opts?: SubscriptionOptions): Promise<Subscription> {
        if (this.closed) {
            throw new ZenohSessionError('already-closed', 'session already closed', null);
        }
        const rawSub = await wrapAsync(async () => await this.raw.subscribe(keyExpr));
        return new Subscription(rawSub, opts);
    }

    /**
     * Declare a queryable on `keyExpr` (a possibly-wildcarded
     * selector, e.g. `demo/query/*`). Returns a `Queryable` — see
     * `Queryable` for the async-iterable API.
     *
     * The queryable will receive inbound queries matching `keyExpr`;
     * respond to each via `query.reply(...)` on the yielded `Query`.
     */
    async declareQueryable(keyExpr: string, opts?: QueryableOptions): Promise<Queryable> {
        if (this.closed) {
            throw new ZenohSessionError('already-closed', 'session already closed', null);
        }
        const rawQ = await wrapAsync(async () => await this.raw.declareQueryable(keyExpr));
        return new Queryable(rawQ, opts);
    }

    /**
     * Issue a query against `selector` (a key expression, optionally
     * with a `?params` suffix). Returns a `ReplyStream` yielding each
     * matching queryable's reply (or reply-error).
     *
     * `payload` is optional — most queries are payloadless GETs. When
     * provided, strings are UTF-8 encoded.
     *
     * `options.consolidation` picks the deduplication strategy:
     *   * `'auto'` (default) — upstream's own default (behaves like
     *     `'latest'` for parameterless queries).
     *   * `'none'` — no deduplication; each reply is dispatched as it
     *     arrives. Required for single-session round-trips (see
     *     `docs/milestone-7-get-queryable.md` §6).
     *   * `'monotonic'` — deduplicate by monotonic timestamps.
     *   * `'latest'` — keep only the latest reply per key.
     *
     * @example
     * ```ts
     * const replies = await sess.get('demo/query/*', undefined, {
     *     consolidation: 'none',
     * });
     * for await (const reply of replies) {
     *     if (reply.ok) console.log(payloadAsString(reply.ok));
     *     else if (reply.err) console.warn('err:', reply.err);
     * }
     * await replies.close();
     * ```
     */
    async get(
        selector: string,
        payload?: Uint8Array | string,
        options?: {
            consolidation?: QueryConsolidation;
        } & ReplyStreamOptions,
    ): Promise<ReplyStream> {
        if (this.closed) {
            throw new ZenohSessionError('already-closed', 'session already closed', null);
        }
        const payloadBytes = payload === undefined
            ? undefined
            : typeof payload === 'string'
                ? new TextEncoder().encode(payload)
                : payload;
        const mode = options?.consolidation ?? 'auto';
        const rawStream = await wrapAsync(async () =>
            await this.raw.get(selector, payloadBytes, { mode }),
        );
        const streamOpts: ReplyStreamOptions = {};
        if (options?.pollIntervalMs !== undefined) {
            streamOpts.pollIntervalMs = options.pollIntervalMs;
        }
        return new ReplyStream(rawStream, streamOpts);
    }

    /**
     * Close the session. Idempotent. Cascades to every open
     * subscription. The close is fire-and-forget on wasm (see
     * milestone-5-p4-session-component.md §6): this method returns
     * after the guest has scheduled the close; peer-side close-ack
     * may arrive later.
     */
    async close(): Promise<void> {
        if (this.closed) return;
        this.closed = true;
        await wrapAsync(async () => await this.raw.close());
    }

    /** True after `close()` has been called. */
    get isClosed(): boolean {
        return this.closed;
    }
}

// ---- helpers ----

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

async function registerWithHostImpl(url: string, ws: WebSocketLike): Promise<void> {
    // Lazy-import — same package-layout invariant as loadRaw().
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    const mod = (await import('../runtime/host-impl/websocket.js' as any)) as {
        registerPreconnected(url: string, ws: WebSocketLike): void;
    };
    mod.registerPreconnected(url, ws);
}
