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

    /**
     * M35-dropnotice-capability — flush cadence for the per-face
     * `OAM(OAM_DROP_NOTICE)` remote-router drop visibility path landed
     * in M34-dropnotice-wire. The router-side background task ticks at
     * this cadence, snapshots the M33 aggregator, and schedules an
     * `OAM(OAM_DROP_NOTICE)` frame on every remote face whose peer
     * (typically a wasm publisher) reads `putStats.remoteDropped`.
     *
     * Semantics:
     *   * omitted / `undefined` — use the built-in 250 ms default
     *     (M34's always-on cadence).
     *   * `> 0` — cadence in milliseconds. A larger value trades
     *     `putStats.remoteDropped` freshness for lower wire overhead
     *     on a high-fanout router; a smaller value shrinks the
     *     publisher-side observability lag.
     *   * `0` — disable the automatic flush task entirely. The
     *     aggregator continues to accumulate but no
     *     `OAM(OAM_DROP_NOTICE)` frames leave the router; wasm
     *     publishers see `putStats.remoteDropped === 0n` even under
     *     sustained congestion. Use this when the operator has taken
     *     the M17-bc baseline stance (no remote-router visibility
     *     required on this deployment) and wants an explicit off
     *     switch.
     *
     * Serialized as `observability: { drop_notice_cadence_ms: N }`
     * on the wire (upstream snake_case convention). Live-mutable via
     * `Session.updateConfig({ observability: { dropNoticeCadenceMs: N }})`
     * per M28-live-config-hook — the retune applies to remote faces
     * created AFTER the update lands; already-spawned per-face tasks
     * keep their spawn-time cadence (documented M36-followup for a
     * per-task retune channel).
     */
    dropNoticeCadenceMs?: number;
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
        // M35-dropnotice-capability — re-key the drop-notice cadence
        // field to the upstream snake_case form. Zero is a legal
        // value (operator-disabled emit) — we must not filter it
        // out with a `typeof …=== 'number' && value > 0` guard.
        if (typeof observability.dropNoticeCadenceMs === 'number') {
            wire.drop_notice_cadence_ms = observability.dropNoticeCadenceMs;
        }
        return JSON.stringify({ ...rest, observability: wire });
    }
    return JSON.stringify(config);
}

/**
 * Milestone 29-wrapper-update-config — typed payload for
 * `Session.updateConfig`. A strict subset of `SessionConfig`
 * covering only the top-level prefixes upstream currently
 * live-mutates (`observability/**` via patch 0043); other
 * prefixes are load-once and would be rejected by
 * `Notifier::insert_json5` anyway, so we don't accept them at the
 * TS type level. The `[key: string]: unknown` index signature is a
 * forward-compat escape hatch — a future upstream patch that
 * widens the allow-list can be exercised without a wrapper
 * bump (subject to the caller spelling the wire-format key
 * themselves; the wrapper only re-keys `observability.*`).
 *
 * Passing `{}` is a legal no-op — `Session.updateConfig`
 * short-circuits before the wasm hop in that case.
 */
export interface SessionConfigUpdate {
    /**
     * Observability knobs — live-mutable via upstream's
     * `Notifier::insert_json5` allow-list (patch 0043
     * M28-live-config-hook). Currently:
     *   * `dropsBySubscriberCap` — M25-shard-cap-config; retunes the
     *     per-source-face LRU cap on ALL live faces
     *     (M27-live-config).
     *   * `dropNoticeCadenceMs` — M35-dropnotice-capability;
     *     retunes the `TablesData` cadence slot. Applies to remote
     *     faces created AFTER the update; already-spawned per-face
     *     flush tasks keep their spawn-time cadence
     *     (M36-followup).
     *
     * The wrapper re-keys to snake_case in the wire payload,
     * matching upstream's convention (see `serializeConfig` for the
     * mirror at `Session.open`).
     */
    observability?: ObservabilityConfig;
    /** Escape hatch — additional keys pass through verbatim. */
    [key: string]: unknown;
}

/**
 * Milestone 29-wrapper-update-config — serialize a
 * `SessionConfigUpdate` to the JSON5 string the guest expects.
 * Applies the same camelCase → snake_case re-key
 * `serializeConfig` uses for `Session.open`, but only for the
 * fields `Session.updateConfig` accepts. Every unknown top-level
 * key is emitted verbatim so a forward-compat caller who spelled
 * a `plugins/*` path themselves gets it delivered to the guest
 * unchanged.
 *
 * Returns `'{}'` for an empty / all-undefined update — the
 * wrapper uses that sentinel to short-circuit the WIT crossing.
 */
export function serializeConfigUpdate(update: SessionConfigUpdate): string {
    const out: Record<string, unknown> = {};
    // Observability block: re-key each defined leaf, drop the
    // block entirely if every leaf is undefined so the guest
    // sees a genuinely empty payload rather than a spurious
    // `observability: {}` (upstream's `insert_json5` on an empty
    // object is a no-op, but skipping keeps the wire tighter).
    if (update.observability) {
        const wire: Record<string, unknown> = {};
        if (typeof update.observability.dropsBySubscriberCap === 'number') {
            wire.drops_by_subscriber_cap = update.observability.dropsBySubscriberCap;
        }
        // M35-dropnotice-capability — same re-key discipline as
        // `serializeConfig`. 0 is a legal live-update value
        // (operator disabling emit on a running router); accept it.
        if (typeof update.observability.dropNoticeCadenceMs === 'number') {
            wire.drop_notice_cadence_ms = update.observability.dropNoticeCadenceMs;
        }
        if (Object.keys(wire).length > 0) {
            out.observability = wire;
        }
    }
    // Pass-through for any other top-level key (`plugins/...`,
    // future observability additions the wrapper's TS surface
    // hasn't caught up with, etc.).
    for (const [k, v] of Object.entries(update)) {
        if (k === 'observability') continue;
        if (v === undefined) continue;
        out[k] = v;
    }
    return JSON.stringify(out);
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
