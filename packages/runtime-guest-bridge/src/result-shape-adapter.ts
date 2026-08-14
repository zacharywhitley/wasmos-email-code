/**
 * Per-interface, per-function shape-adapter map for wasi-polyfill impls
 * whose WIT signatures return `result<T,E>`.
 *
 * # Why this exists
 *
 * The runtime-guest emitter (`--role runtime-guest` in wit-js-bindgen)
 * generates a router callback in every `.mjs` binding whose shape for a
 * `result<T,E>`-returning import is:
 *
 * ```js
 * const _r = _impl["<flatName>"](...args);
 * // …then either sync or awaited-async:
 * const _v = _r; // or await _r
 * encodeFrame([
 *   _v.tag === "ok"
 *     ? { tag: "result", ok: true,  payload: <encode T>(_v.val) }
 *     : { tag: "result", ok: false, payload: <encode E>(_v.val) },
 * ]);
 * ```
 *
 * i.e. the router *unconditionally* dereferences `.tag` and `.val` on
 * whatever the impl returned. `@tegmentum/wasi-polyfill`'s io streams
 * plugin, however, uses the alternate "throws on error" convention:
 *
 *   - Ok  → resolve to the bare `T` value (or `undefined` for `result<_,E>`)
 *   - Err → *throw* the WIT error variant (or a stripped-down form of it)
 *
 * A stubbed `outputStreamBlockingWriteAndFlush(...)` in the polyfill
 * resolves to `undefined` on success, at which point the router
 * dereferences `undefined.tag` and TypeErrors — the wasm-cm dispatcher
 * catches the throw, emits a 0-length result frame, and the wasip2
 * component traps with:
 *
 *   canon-lower memfull: interface declared one result but dispatcher returned 0 values
 *
 * This is a *convention mismatch*, not a bug on either side. The
 * emitted bindings are the contract; the polyfill contract is a
 * well-established shape used throughout jco. This bridge layer is the
 * right seam to reconcile them without touching either side.
 *
 * # What this map is
 *
 * A hand-curated, per-interface, per-function allow-list. Each entry
 * names an import that the polyfill treats as throws-on-error *and*
 * the WIT declares as `result<T,E>`, along with a tag describing the
 * error variant shape the emitter expects to encode.
 *
 * The wrap ({@link wrapResultReturningFn}) folds bare returns into
 * `{tag: "ok", val}` and folds throws into `{tag: "err", val: <E>}` by
 * running the caught value through a per-shape mapper that recovers
 * the WIT variant tag the polyfill's throw-strip erased.
 *
 * # What this map is NOT
 *
 * - It does NOT list `own<T>`-returning imports (e.g.
 *   `[method]input-stream.subscribe` returns `own<pollable>`). Wrapping
 *   those would break the emitter's `_encOwn` decoder — the router
 *   expects a raw handle, not `{tag,val}`.
 * - It does NOT list `wasi:filesystem/types` fns even though many
 *   return `result<T,E>` in the WIT. The wasi-polyfill filesystem
 *   plugin already returns tagged `{tag:"ok"|"err", val}` values from
 *   its impl seams (via the `ok()`/`err()` helpers in `chunk-…`).
 *   Wrapping them would DOUBLE-wrap: `{tag:"ok", val: {tag:"ok", val: T}}`.
 * - It does NOT list `wasi:cli/*`, `wasi:clocks/*`, `wasi:random/*`,
 *   `wasi:io/error`, `wasi:io/poll` — none of them return `result<T,E>`
 *   at all in the current 0.2.x WIT.
 *
 * # Coverage
 *
 * As of wasi-polyfill's io-streams plugin (dist tag ~2026-Q3), only
 * `wasi:io/streams` currently needs wrapping. If a future
 * wasi-polyfill plugin ships another interface with the throws-on-
 * error convention (e.g. sockets returning `result<T, error-code>`),
 * an entry here plus a per-shape error mapper is the right addition.
 */

/**
 * A tag naming the WIT error variant shape the emitter's router
 * expects on the err branch. The wrap uses this tag to route caught
 * values through the right recovery mapping.
 *
 * - `"stream-error"` — `wasi:io/streams` result payload. WIT:
 *   `variant stream-error { last-operation-failed(own<error>), closed }`.
 *   Polyfill throws `{ tag: "closed" }` verbatim for the closed case,
 *   or throws the bare u32 error handle (`.val` from its internal
 *   `{ tag: "last-operation-failed", val: <handle> }`) for the
 *   last-operation-failed case. The recovery mapper puts the tag back.
 */
export type ResultErrorShape = "stream-error";

/**
 * Per-interface (version-less prefix) → per-fn WIT flat name → error
 * shape. The wasi-provider builder looks the interface up by its
 * `pkg:ns/name` prefix so a 0.2.6 caller and a 0.2.9 caller share the
 * same table.
 *
 * Every entry must correspond to a WIT signature that returns
 * `result<T,E>` — see the docstring at the top of this file for the
 * discipline.
 */
export const RESULT_SHAPE_ADAPTERS: Readonly<
  Record<string, Readonly<Record<string, ResultErrorShape>>>
> = {
  // wasi:io/streams — the interface that motivated this seam. Every
  // input-stream / output-stream method whose WIT returns
  // `result<T, stream-error>` is listed. `subscribe` is deliberately
  // absent — it returns `own<pollable>`, not a result, and wrapping
  // would break the emitter's `_encOwn` handoff.
  "wasi:io/streams": {
    // input-stream
    "[method]input-stream.read": "stream-error",
    "[method]input-stream.blocking-read": "stream-error",
    "[method]input-stream.skip": "stream-error",
    "[method]input-stream.blocking-skip": "stream-error",
    // NOTE: "[method]input-stream.subscribe" is own<pollable> — NOT wrapped.
    // output-stream
    "[method]output-stream.check-write": "stream-error",
    "[method]output-stream.write": "stream-error",
    "[method]output-stream.blocking-write-and-flush": "stream-error",
    "[method]output-stream.flush": "stream-error",
    "[method]output-stream.blocking-flush": "stream-error",
    "[method]output-stream.write-zeroes": "stream-error",
    "[method]output-stream.blocking-write-zeroes-and-flush": "stream-error",
    "[method]output-stream.splice": "stream-error",
    "[method]output-stream.blocking-splice": "stream-error",
    // NOTE: "[method]output-stream.subscribe" is own<pollable> — NOT wrapped.
  },
};

/**
 * Wrap a wasi-polyfill impl fn that uses the throws-on-error
 * convention so it returns the emitter-router-expected
 * `{tag:"ok"|"err", val}` shape.
 *
 * Handles the three shapes wasi-polyfill fns come in:
 *   - Sync bare-return → `{tag:"ok", val: <bare>}`
 *   - Sync throw       → `{tag:"err", val: <mapped>}`
 *   - Async (Promise)  → same rules resolved through the promise
 *
 * The router itself is Promise-aware — it forwards a returned Promise
 * to the wasm-cm dispatcher's Suspending path — so returning a Promise
 * for both success and error is legal and preserved here for async
 * impls. Sync impls stay sync (no accidental async lift that would
 * force the router down the JSPI branch when the guest expected a
 * synchronous frame).
 */
export function wrapResultReturningFn(
  fn: (...args: unknown[]) => unknown,
  errShape: ResultErrorShape,
): (...args: unknown[]) => unknown {
  return function wrapped(this: unknown, ...args: unknown[]): unknown {
    let out: unknown;
    try {
      out = fn.apply(this, args);
    } catch (thrown) {
      return { tag: "err", val: recoverErrorVariant(thrown, errShape) };
    }
    if (out !== null && typeof out === "object" && "then" in out &&
        typeof (out as PromiseLike<unknown>).then === "function") {
      return (out as PromiseLike<unknown>).then(
        (val) => ({ tag: "ok", val }),
        (thrown) => ({
          tag: "err",
          val: recoverErrorVariant(thrown, errShape),
        }),
      );
    }
    return { tag: "ok", val: out };
  };
}

/**
 * Convert a value thrown by a wasi-polyfill impl fn into the WIT
 * variant the emitter's router will encode. This is the shape-recovery
 * step — polyfill throws erase the WIT variant tag in one case
 * (`throw result.val`), so we reconstruct it from the shape of the
 * thrown value plus the declared `errShape`.
 *
 * Explicit programmer-bug pass-through: an ordinary `Error` (thrown by
 * the polyfill's own precondition checks — `throw new Error("Invalid
 * input stream handle: ...")`) is NOT masked as a WIT error variant.
 * Those are always latent bugs where the guest handed a stale or bogus
 * resource handle to the host; encoding them as `stream-error.closed`
 * or `.last-operation-failed` would swallow the diagnostic. Re-throw
 * to keep them visible up the router → dispatcher → trap chain.
 */
function recoverErrorVariant(
  thrown: unknown,
  errShape: ResultErrorShape,
): unknown {
  // Preserve the programmer-bug signal — see docstring.
  if (thrown instanceof Error) throw thrown;

  switch (errShape) {
    case "stream-error": {
      // Already a WIT variant with a valid case tag — pass through.
      if (
        thrown !== null &&
        typeof thrown === "object" &&
        typeof (thrown as { tag?: unknown }).tag === "string"
      ) {
        const t = (thrown as { tag: string }).tag;
        if (t === "closed" || t === "last-operation-failed") return thrown;
        // Some other tagged shape — unexpected but pass through so
        // the emitter's `_encode_stream_error` surfaces a legible
        // `RangeError` instead of silently corrupting the frame.
        return thrown;
      }
      // Bare u32 error handle (or something coercible to one) — the
      // polyfill's `throw result.val` shape for `last-operation-failed`
      // strips the variant tag. Restore it.
      if (typeof thrown === "number") {
        return { tag: "last-operation-failed", val: thrown >>> 0 };
      }
      if (typeof thrown === "bigint") {
        return { tag: "last-operation-failed", val: Number(thrown) >>> 0 };
      }
      // Fallback: give the emitter enough to produce a legible codec
      // failure rather than crashing in an unhelpful place. Handle 0
      // is the polyfill's "no ioerror registered" sentinel.
      return { tag: "last-operation-failed", val: 0 };
    }
  }
}
