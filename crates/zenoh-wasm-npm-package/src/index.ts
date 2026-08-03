// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Public API entry point for `@tegmentum/zenoh-wasm`.
//
// The API surface is deliberately small: `Session.open`, `Session.put`,
// `Session.subscribe`, `Subscription` (async-iterable), `Sample`,
// `ZenohSessionError`. Everything else (raw jco surface, host-impl
// bindings, error taxonomy) is exported for advanced users but kept
// under named exports so `import { Session } from '@tegmentum/zenoh-wasm'`
// stays clean.

export {
    Session,
    type OpenOptions,
    type WebSocketBindingChoice,
    type ReconnectConfig,
    type ReplayQueryableConfig,
    type ReplayHandler,
    type DisconnectHandler,
    type ReconnectHandler,
    type SessionGate,
    type PutStats,
    type PutBackoffOptions,
    type ConcurrencyCollisionHandler,
    type ConcurrencyCollisionInfo,
    type CongestionControl,
} from './session.js';
export { Subscription, type SubscriptionOptions } from './subscription.js';
export { Query } from './query.js';
export { Queryable, type QueryableOptions } from './queryable.js';
export { Publisher } from './publisher.js';
export { LivelinessToken } from './liveliness.js';
export { Querier } from './querier.js';
export { MatchingListener } from './matching-listener.js';
export { Encoding, type EncodingName } from './encoding.js';
// M68 scope-cleanup — scout module deleted (was wasm-unavailable stub).
export { zenohGitVersion, zenohFeatures, AdminKe } from './version.js';
export {
    keyexprIsValid,
    keyexprCanonize,
    keyexprIntersects,
    keyexprIncludes,
} from './keyexpr.js';
export type { SampleKind } from './sample.js';
export type { SessionInfo, Timestamp } from './session.js';
export {
    ReplyStream,
    type Reply,
    type ReplyErr,
    type ReplyStreamOptions,
} from './reply-stream.js';
export {
    type Sample,
    type SourceInfo,
    payloadAsString,
    payloadAsJSON,
} from './sample.js';
export {
    type SessionConfig,
    type SessionConfigUpdate,
    type SessionMode,
    type EndpointSet,
    type ObservabilityConfig,
    type QueryConsolidation,
    type RawConfig,
    serializeConfig,
    serializeConfigUpdate,
    isRawConfig,
} from './config.js';
export {
    ZenohSessionError,
    type SessionErrorTag,
    wrapSessionError,
} from './errors.js';
export {
    webSocketBinding,
    type WebSocketBinding,
    type WebSocketLike,
} from './host-impls/websocket-web.js';
export { wsPackageBinding } from './host-impls/websocket-ws.js';

// Milestone 19 — plug-and-play cooperating queryable for the M18
// replay-on-reconnect recipe. See src/replay-queryable.ts.
export {
    BoundedReplayQueryable,
    InMemoryReplayStorage,
    type InMemoryReplayStorageOptions,
    PerKeyInMemoryReplayStorage,
    type PerKeyInMemoryReplayStorageOptions,
    type ReplayStorage,
    type BoundedReplayQueryableOptions,
} from './replay-queryable.js';

// Milestone 22 — canonical rate helper on top of `Session.putStats()`.
// See src/put-stats-rate-reporter.ts and
// docs/milestone-22-observability.md.
export {
    PutStatsRateReporter,
    type PutStatsRate,
    type PutStatsRateReporterOptions,
} from './put-stats-rate-reporter.js';

// Milestone 23 — canonical Prometheus text-format exporter built on
// PutStatsRateReporter. See src/prometheus-exporter.ts and
// docs/milestone-23-prometheus.md.
export {
    PrometheusExporter,
    type PrometheusExporterOptions,
} from './prometheus-exporter.js';

// Advanced: escape hatch to the raw jco surface. Consumers who want to
// drive the composed .wasm without any wrapper can `import { loadRaw }
// from '@tegmentum/zenoh-wasm'` and call it directly.
export {
    loadRaw,
    type RawSession,
    type RawSubscription,
    type RawSample,
    type RawQuery,
    type RawQueryable,
    type RawReplyStream,
    type RawReplyResult,
    type RawQueryConsolidation,
    type RawPutStats,
    type RawCongestionControl,
    type RawReceivedCongestionControl,
} from './raw.js';
