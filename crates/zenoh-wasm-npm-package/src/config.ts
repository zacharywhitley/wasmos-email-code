// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Config type + serialization.
//
// The raw jco surface takes `configJson5: string`. Consumers should
// never have to hand-write JSON5. The wrapper accepts an idiomatic JS
// object and serializes it via `JSON.stringify` — JSON is a strict
// subset of JSON5, so any JSON.stringify output is a valid JSON5
// document that upstream Zenoh's `Config::insert_json5` will happily
// parse.
//
// This type covers the shape the session component actually uses
// today (`mode`, `connect.endpoints`, `listen.endpoints`, `scouting`,
// `timestamping`, `id`). Fields the guest doesn't touch pass through
// unchanged — the `[key: string]: unknown` index signature lets
// consumers set any upstream Zenoh knob without waiting for a TS type
// update. That's a deliberate design choice: upstream Zenoh's config
// schema is large and moves; we type the fields Phase 4/5/6 exercised
// and let the rest through.
//
// Config schema reference: upstream Zenoh's DEFAULT_CONFIG.json5 in
// upstream/zenoh/DEFAULT_CONFIG.json5.

/** Zenoh session mode. See upstream Zenoh's `WhatAmI` enum. */
export type SessionMode = 'client' | 'peer' | 'router';

/**
 * Query consolidation strategy — mirrors upstream Zenoh's
 * `ConsolidationMode` enum:
 *
 *   * `'auto'` — upstream's own default (behaves like `'latest'`
 *     for parameterless queries).
 *   * `'none'` — no deduplication; each reply is dispatched as it
 *     lands. Required for single-session round-trips (upstream
 *     `nb_final=2` never decrements past 1 in that path — see
 *     `docs/milestone-7-get-queryable.md` §6 for the analysis).
 *   * `'monotonic'` — deduplicate using monotonic timestamps.
 *   * `'latest'` — keep only the latest reply per key.
 *
 * The wrapper passes the string verbatim to the WIT
 * `query-consolidation` record; unknown values fall back to `'auto'`
 * on the guest side (stringly-typed for forward-compatibility with
 * upstream additions such as `ConsolidationMode::Unique`).
 */
export type QueryConsolidation = 'auto' | 'none' | 'monotonic' | 'latest';

/**
 * Endpoint sets used by `connect` and `listen`. In wasm hosts the
 * only currently supported scheme is `ext/<url>`, where the URL
 * portion is what the guest passes to `link-network::connect(url)` —
 * for the ws-browser composition (browser / Node / Deno), that's a
 * `ws://` or `wss://` URL zenohd is listening on.
 *
 * Non-`ext/` schemes (`tcp/`, `udp/`, `ws/`, `quic/` on native)
 * currently pass through only in composed .wasm artifacts whose link
 * component supports them. The wrapper does not validate the scheme —
 * upstream Zenoh's `Config::insert_json5` will.
 */
export interface EndpointSet {
    endpoints?: string[];
}

/**
 * M25-shard-cap-config — observability knobs mirroring the upstream
 * `Config::observability` section (patch 0035). Every field is
 * optional; omit the block for the built-in defaults. Serialized as
 * `observability: { drops_by_subscriber_cap: N }` in the JSON5
 * payload — the JS-side key is `dropsBySubscriberCap` but the
 * wire-format key follows upstream's `snake_case` convention.
 */
export interface ObservabilityConfig {
    /**
     * Cap on the per-source-face `drops_by_subscriber` LRU map.
     * Default 256 (see upstream `DEFAULT_CAP`). Increase for
     * high-cardinality subscriber workloads (many short-lived
     * mobile / browser / IoT sessions with unique ZIDs) where the
     * operator sees a non-zero `putStats.dropsBySubscriberEvicted`
     * counter and wants to widen the observability window before
     * entries roll out of the LRU. Total cap across all 16 shards;
     * the effective per-shard cap is `cap.div_ceil(16)`. Applied
     * at session-open time; existing faces are unaffected.
     */
    dropsBySubscriberCap?: number;
}

/**
 * Idiomatic Zenoh config object. Serialized to JSON5 via
 * `JSON.stringify` (JSON is a subset of JSON5). Additional keys are
 * accepted verbatim via the `[key: string]: unknown` index signature.
 *
 * @example
 * ```ts
 * const config: SessionConfig = {
 *     mode: 'client',
 *     connect: { endpoints: ['ext/ws://127.0.0.1:7447'] },
 * };
 * ```
 */
export interface SessionConfig {
    /** Zenoh mode. Defaults to `peer` upstream — use `client` when talking to a router. */
    mode?: SessionMode;
    /** Endpoints the session should dial. */
    connect?: EndpointSet;
    /** Endpoints the session should listen on. (Only useful for peer/router modes.) */
    listen?: EndpointSet;
    /** Session ID (hex string). Auto-generated when omitted. */
    id?: string;
    /**
     * M25-shard-cap-config — observability knobs. See
     * {@link ObservabilityConfig}. The wrapper re-keys the object
     * from camelCase (JS convention) to snake_case (upstream JSON5
     * convention) at serialization time.
     */
    observability?: ObservabilityConfig;
    /** Any upstream Zenoh config knob not covered by the typed fields above. */
    [key: string]: unknown;
}

/**
 * Serialize a `SessionConfig` object to a JSON5 string suitable for
 * the raw jco `session.open(configJson5)` entry point.
 *
 * We use `JSON.stringify` on purpose: JSON is a strict subset of
 * JSON5, upstream Zenoh's `Config::insert_json5` accepts valid JSON,
 * and JSON.stringify handles `undefined` → dropped-key correctly
 * (JSON5 does not have an `undefined` literal — `null` means
 * "explicit null", which upstream would reject for many typed
 * fields). Callers that need real JSON5 features (comments, trailing
 * commas, unquoted keys) can pass a raw string via
 * {@link openWithRawConfig}.
 */
export function serializeConfig(config: SessionConfig): string {
    // M25-shard-cap-config: re-key the observability block from
    // camelCase (JS convention) to snake_case (upstream JSON5
    // convention). Only touches this block; other typed fields are
    // pass-through and match upstream naming already. The bag of
    // additional unknown keys under the `[key: string]: unknown`
    // signature is emitted verbatim — callers wanting a
    // non-observability snake_case field can already spell it that
    // way in JS (e.g. `queries_default_timeout: 5000`).
    if (config.observability) {
        const { observability, ...rest } = config;
        const wire: Record<string, unknown> = {};
        if (typeof observability.dropsBySubscriberCap === 'number') {
            wire.drops_by_subscriber_cap = observability.dropsBySubscriberCap;
        }
        return JSON.stringify({ ...rest, observability: wire });
    }
    return JSON.stringify(config);
}

/**
 * Escape hatch: if a caller has a hand-crafted JSON5 string (comments,
 * trailing commas, etc.), they can pass it directly through
 * `Session.open` with `{ configJson5: '...' }` — see session.ts.
 * Exported here as a documentation anchor.
 */
export interface RawConfig {
    /**
     * Raw JSON5 string. Bypasses `serializeConfig` — must be a valid
     * JSON5 document that upstream Zenoh's `Config::insert_json5`
     * accepts.
     */
    configJson5: string;
}

/** Type guard: distinguishes a raw JSON5 config from the typed shape. */
export function isRawConfig(x: unknown): x is RawConfig {
    return !!x && typeof x === 'object' && typeof (x as RawConfig).configJson5 === 'string';
}
