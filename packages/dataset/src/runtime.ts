// @wasmos/dataset runtime — the JS-side mirror of the WIT
// `wasmos:dataset/dataset` interface + a callback-friendly
// subscription wrapper on top of the WIT's polling shape.
//
// Central design shape:
//
//   The WIT `dataset` interface exposes `query` + `subscribe`;
//   `subscribe` returns a `subscription` resource with `next` /
//   `close`. JS callers overwhelmingly prefer a callback / async
//   iterator idiom, so this module provides both:
//
//     - `Dataset` — the low-level interface that mirrors the WIT
//       verbs exactly. `subscribe` returns a `Subscription` handle
//       whose `.next()` is a Promise resolving to the next
//       `SubscriptionUpdate` (or `null` when the subscription is
//       drained). Every real provider implements this shape.
//
//     - `subscribeWithCallbacks(dataset, query, { onInitial,
//       onDelta })` — the ergonomic wrapper. Registers a fire-and-
//       forget loop that pulls updates via `next()` and dispatches
//       each one to the corresponding callback. Returns a
//       `Subscription` handle the caller drops when done.
//
//     - `subscribeToChart(dataset, query, chart)` — the specific
//       wiring for the D-018 Phase-1 `<vela-chart>` reference
//       component: pipes `initial` → `chart.setData` and `delta` →
//       `chart.applyDelta`.

import type { Dataset as VizDataset, Delta, Row } from "@wasmos/protocol/viz";
import type {
  ApplyResult,
  ApplySpec,
  ColumnValue,
  DatasetError,
  QuerySpec,
  SubscriptionUpdate,
} from "./types.js";

/**
 * JS-side counterpart to `wasmos:dataset/dataset`. `query` is
 * one-shot; `subscribe` returns a live handle; `apply` is the
 * Phase-3 write side.
 *
 * `Promise<T>` on all methods because real providers drive I/O
 * (network round-trip to DuckDB / DBSP / a remote WasmOS instance).
 * A pure in-memory provider trivially satisfies the async signature.
 */
export interface Dataset {
  query(q: QuerySpec): Promise<VizDataset>;
  subscribe(q: QuerySpec): Promise<Subscription>;
  /**
   * Apply a mutation. The mutation is atomic per call (D-018
   * Phase-3 write-side landing does not include multi-call
   * transactions). Returns [`ApplyResult`] carrying the
   * affected-row count + the DBSP-shaped delta a subscriber against
   * the target table would observe from this mutation — the same
   * shape a `subscribe` delta-update carries, so a caller can
   * compose the result with `visualization.applyDelta` verbatim.
   *
   * Errors surface as [`DatasetError`] variants — `write-conflict`
   * for a unique-constraint refusal, `unknown-table` for a missing
   * target, `execution-error` for everything else, and
   * `write-forbidden` for a wrapping policy layer's denial
   * (providers may propagate D-016 / D-017 denials through this
   * variant; the DuckDB reference does not itself emit it).
   */
  apply(spec: ApplySpec): Promise<ApplyResult>;
}

/**
 * JS-side counterpart to `wasmos:dataset/dataset#subscription`.
 * Where the WIT resource exposes a synchronous `next()` that
 * returns `option<subscription-update>`, this JS shape exposes an
 * async `next()` that resolves to the next update or `null` when
 * the subscription has been closed (either by the caller via
 * `close()` or by the provider dropping the underlying source).
 *
 * `close()` is idempotent — calling it twice is a no-op. The
 * `Symbol.asyncDispose` binding lets callers use `await using`
 * syntax on runtimes that support explicit resource management.
 */
export interface Subscription {
  next(): Promise<SubscriptionUpdate | null>;
  close(): void;
  [Symbol.asyncDispose]?(): Promise<void>;
}

// ---------------------------------------------------------------------------
// Callback wrapper
// ---------------------------------------------------------------------------

/**
 * Callback shape for `subscribeWithCallbacks`. `onInitial` fires
 * exactly once, before any `onDelta`. `onError` fires zero or one
 * times; after it fires the subscription is closed.
 *
 * Every callback is invoked synchronously from the pull loop's
 * microtask — throwing from a callback terminates the loop, closes
 * the subscription, and re-raises via `onError` (or via an
 * unhandled promise rejection if no `onError` is registered).
 */
export interface SubscribeCallbacks {
  onInitial: (data: VizDataset) => void;
  onDelta: (delta: Delta) => void;
  /** Fired if the subscription itself errored (I/O failure, provider
   * disconnect). Not fired on caller-initiated `close()`. */
  onError?: (err: unknown) => void;
}

/**
 * Adapter that turns a WIT-shape polling `Subscription` into a
 * callback-driven stream. Starts a pull loop immediately; returns
 * the same `Subscription` handle so the caller can `.close()` when
 * done.
 *
 * The pull loop:
 *
 *   while (!closed) {
 *     const upd = await sub.next();
 *     if (upd === null) break;              // provider drained
 *     dispatch(upd);
 *   }
 *
 * Providers whose `next()` blocks until an update is available
 * (streaming, WebSocket, DBSP subscription) integrate naturally.
 * Polling providers (the DuckDB reference) satisfy the same shape
 * by having `next()` await an internal timer.
 */
export function subscribeWithCallbacks(
  subscription: Subscription,
  callbacks: SubscribeCallbacks,
): Subscription {
  let closed = false;
  const originalClose = subscription.close.bind(subscription);
  const wrappedClose = () => {
    if (closed) return;
    closed = true;
    originalClose();
  };
  const wrapped: Subscription = {
    next: subscription.next.bind(subscription),
    close: wrappedClose,
    [Symbol.asyncDispose]: async () => {
      wrappedClose();
    },
  };

  void (async () => {
    try {
      // The Component-Model wire guarantees the first update is
      // `initial`; the JS wrapper trusts the wire (a verifier layer
      // rejects providers that misorder). If the provider ships an
      // `initial` after a `delta-update`, the callback fires with
      // whatever the provider produced — the wrapper does not
      // second-guess.
      while (!closed) {
        const upd = await subscription.next();
        if (upd === null) {
          // Provider drained. Close from the wrapper side so
          // subsequent `close()` calls from the caller are no-ops.
          if (!closed) {
            closed = true;
            originalClose();
          }
          return;
        }
        if (upd.tag === "initial") callbacks.onInitial(upd.val);
        else callbacks.onDelta(upd.val);
      }
    } catch (err) {
      if (!closed) {
        closed = true;
        originalClose();
      }
      if (callbacks.onError) callbacks.onError(err);
      else throw err;
    }
  })();

  return wrapped;
}

// ---------------------------------------------------------------------------
// Dataset error helper — lift a WIT `dataset-error` into a JS Error
// ---------------------------------------------------------------------------

/**
 * Turn a WIT-shape `DatasetError` variant into a JS `Error` whose
 * `.name` reflects the variant tag. Providers that surface
 * `query`/`subscribe`/`apply` failures through the JS interface use
 * standard `throw` semantics; this helper is the recommended lift
 * for provider authors.
 *
 * Phase-3 write-side landing adds three variants — `write-conflict`,
 * `write-forbidden`, `unknown-table` — surfaced by `apply`. Each
 * lifts to a distinctly-named `Error` so callers can `switch` on
 * `.name` without string-matching the message.
 */
export function toError(err: DatasetError): Error {
  const e = new Error(err.val);
  switch (err.tag) {
    case "parse-error":
      e.name = "DatasetParseError";
      break;
    case "execution-error":
      e.name = "DatasetExecutionError";
      break;
    case "unsupported":
      e.name = "DatasetUnsupportedError";
      break;
    case "write-conflict":
      e.name = "DatasetWriteConflictError";
      break;
    case "write-forbidden":
      e.name = "DatasetWriteForbiddenError";
      break;
    case "unknown-table":
      e.name = "DatasetUnknownTableError";
      break;
  }
  return e;
}

// ---------------------------------------------------------------------------
// Phase-3 write side — ergonomic wrappers around `Dataset.apply`
// Landed 2026-08-08 per D-018 §Follows-from write-side candidate. The
// four verbs `insert` / `upsert` / `update` / `delete` compose a
// well-formed `ApplySpec` for their respective op and delegate to
// `dataset.apply`. Every wrapper accepts + returns the same wire
// shapes the raw `apply` uses so a caller can drop down to `apply`
// for anything richer without a re-marshalling step.
// ---------------------------------------------------------------------------

/**
 * Insert `rows` into `table`. Positional cell → column mapping.
 * PK / unique-constraint conflict on any row surfaces as
 * `dataset-error::write-conflict` (rolled back atomically per call).
 */
export function insert(
  dataset: Dataset,
  table: string,
  rows: Row[],
): Promise<ApplyResult> {
  return dataset.apply({
    table,
    op: { tag: "insert", val: { rows } },
  });
}

/**
 * Upsert `rows` into `table`, keyed by `keyColumns` — insert-or-
 * update, atomic per call. `keyColumns` MUST match a declared
 * UNIQUE / PRIMARY KEY index on the target. Idempotent: two
 * identical upserts converge on the same table state (one row per
 * key).
 */
export function upsert(
  dataset: Dataset,
  table: string,
  rows: Row[],
  keyColumns: string[],
): Promise<ApplyResult> {
  return dataset.apply({
    table,
    op: {
      tag: "upsert",
      val: { rows, keyColumns },
    },
  });
}

/**
 * Update `set` column values in `table` under an optional `where`
 * clause. `where.sql` empty = update every row (matches the WIT
 * `update-spec` docstring — callers who want a guard pass an
 * explicit predicate).
 */
export function update(
  dataset: Dataset,
  table: string,
  set: ColumnValue[],
  where: QuerySpec,
): Promise<ApplyResult> {
  return dataset.apply({
    table,
    op: { tag: "update", val: { set, where } },
  });
}

/**
 * Delete rows from `table` under an optional `where` clause. Empty
 * `where.sql` deletes every row. A zero-match delete is NOT an
 * error — the returned `ApplyResult.affectedRows` is `0` and
 * `.delta` is empty.
 *
 * Exported as `deleteRows` (not `delete`) because `delete` is a
 * reserved word in ES modules — importers cannot bind it. The verb
 * on the WIT / Rust side stays `delete`; only the JS surface renames
 * to sidestep the keyword collision.
 */
export function deleteRows(
  dataset: Dataset,
  table: string,
  where: QuerySpec,
): Promise<ApplyResult> {
  return dataset.apply({
    table,
    op: { tag: "delete", val: { where } },
  });
}
