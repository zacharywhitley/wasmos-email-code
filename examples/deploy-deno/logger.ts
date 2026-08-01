// Structured logging for the Deno demo.
//
// Emits one JSON object per log line on stderr. Fields:
//
//   { time, level, msg, ...extra }
//
// The `extra` bag is any object passed as the second arg to
// `logger.info` / `logger.warn` / `logger.error`. Per-request loggers
// (returned by `forRequest`) fold in a `requestId` automatically so
// every line from a single HTTP handler can be joined in `jq` or a
// log aggregator by grouping on that field.
//
// Level is controlled by the `LOG_LEVEL` env var (`DEBUG`, `INFO`,
// `WARN`, `ERROR`, `CRITICAL`). Default is `INFO`.
//
// Deno 2.x also exposes built-in OpenTelemetry when the process is
// started with `OTEL_DENO=true` — see the README's "Observability"
// section for the exact incantation. `console.error` (which this
// module writes to via `@std/log`'s `ConsoleHandler`) is auto-scraped
// into an OTel `LogRecord`, so *no additional wiring is required* to
// ship these lines to an OTel collector. That's the whole point of
// keeping the log format machine-readable and going through `@std/log`
// rather than raw `console.log`.

import * as log from '@std/log';

export type LogExtra = Record<string, unknown>;

const LEVEL = (Deno.env.get('LOG_LEVEL') ?? 'INFO').toUpperCase() as log.LevelName;

// One-time setup — @std/log is a global registry, so calling `setup`
// more than once (e.g. from tests + main together) is safe but
// redundant.
let didSetup = false;
function ensureSetup(): void {
  if (didSetup) return;
  didSetup = true;
  log.setup({
    handlers: {
      json: new log.ConsoleHandler(LEVEL, {
        useColors: false,
        formatter: (record) => {
          // record.args is the variadic tail of `logger.info(msg, ...args)`.
          // We treat the first arg as a structured extra bag when it's a
          // plain object; otherwise we fold it into an `args` list.
          const first = record.args[0];
          const extra: LogExtra = first && typeof first === 'object' && !Array.isArray(first)
            ? (first as LogExtra)
            : record.args.length > 0
            ? { args: record.args }
            : {};
          return JSON.stringify({
            time: record.datetime.toISOString(),
            level: record.levelName,
            msg: record.msg,
            ...extra,
          });
        },
      }),
    },
    loggers: {
      default: {
        level: LEVEL,
        handlers: ['json'],
      },
    },
  });
}

ensureSetup();

/** Root logger with no bound context. Prefer `forRequest(id)` inside handlers. */
export const rootLogger = log.getLogger();

export interface RequestLogger {
  info(msg: string, extra?: LogExtra): void;
  warn(msg: string, extra?: LogExtra): void;
  error(msg: string, extra?: LogExtra): void;
}

/**
 * Returns a logger that auto-injects `{ requestId }` into every line.
 *
 * The intended shape is:
 *
 *   const log = forRequest(crypto.randomUUID());
 *   log.info('handling request', { method, path });
 *   ...
 *   log.info('request done', { status, durationMs });
 *
 * Every line from one request shares the same `requestId`, so a log
 * aggregator can rebuild the per-request timeline with a `jq
 * 'select(.requestId=="...")'` filter.
 */
export function forRequest(requestId: string): RequestLogger {
  return {
    info: (msg, extra) => rootLogger.info(msg, { requestId, ...(extra ?? {}) }),
    warn: (msg, extra) => rootLogger.warn(msg, { requestId, ...(extra ?? {}) }),
    error: (msg, extra) => rootLogger.error(msg, { requestId, ...(extra ?? {}) }),
  };
}

/** Generate an opaque, URL-safe request id. Prefers `crypto.randomUUID` when present. */
export function newRequestId(): string {
  // deno-lint-ignore no-explicit-any
  const cr = (globalThis as any).crypto as Crypto | undefined;
  if (cr && typeof cr.randomUUID === 'function') return cr.randomUUID();
  return `req-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}`;
}
