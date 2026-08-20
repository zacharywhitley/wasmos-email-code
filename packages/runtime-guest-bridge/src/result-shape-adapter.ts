/**
 * Structural result-shape adapter for wasi-polyfill impls.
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
 * whatever the impl returned. `@wasmos/wasi-plugins`'s io streams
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
 * # Structural detection (FU-4)
 *
 * Historically this file carried a per-function-name-curated map of
 * `wasi:io/streams` result-returning fns (13 entries) that told the
 * bridge which impls needed wrapping. Every future addition to the
 * WASI throws-on-error surface required a matching entry.
 *
 * The map is now replaced with a two-level opt-in:
 *
 *   1. {@link RESULT_ADAPTED_INTERFACES} — per-interface-prefix flag:
 *      does this interface use the throws-on-error convention? If yes,
 *      every fn in it gets structurally wrapped at bridge time.
 *   2. {@link SHOULD_NOT_WRAP} — per-interface-prefix + per-fn
 *      exclusion list for fns inside an adapted interface that
 *      deliberately return a non-`result<T,E>` value (typically
 *      `own<T>` handles the emitter decoder rejects if wrapped).
 *
 * The wrap itself ({@link wrapResultReturningFn}) then decides per
 * invocation what to do with the returned value:
 *
 *   - throw / rejection → `{tag: "err", val: recoverErrorVariant(...)}`
 *   - already-shaped `{tag: "ok"|"err", val}` (exactly those two keys)
 *     → pass through unchanged (protects against double-wrapping)
 *   - anything else → `{tag: "ok", val: <returned>}`
 *
 * Adding a new WASI surface with throws-on-error semantics (e.g.
 * sockets) now costs one line in `RESULT_ADAPTED_INTERFACES` plus
 * whatever `own<T>` fns need excluding — no per-fn allow-list.
 *
 * # Why not "wrap every polyfill fn" universally
 *
 * The emitter router treats result-returning imports (`_x.tag === "ok"
 * ? {result,ok:true,...} : {result,ok:false,...}`) differently from
 * non-result imports (bare-value encoders like
 * `Uint8Array.from(_r)`). Wrapping a `getRandomBytes` return into
 * `{tag:"ok", val: Uint8Array}` fails the `Uint8Array.from(object)`
 * fallback silently (empty Uint8Array). The opt-in gate keeps
 * structural wrap scoped to interfaces whose fns are all
 * `result<T,E>` (modulo the exclusion list).
 *
 * # Runtime cost
 *
 * One typeof + property-name check per call on the returned value
 * (see {@link isAlreadyShaped}). No deep inspection. Same order of
 * magnitude as the old per-fn allow-list lookup, and only paid for
 * fns in adapted interfaces.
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
 * Per-interface-prefix opt-in: interfaces whose polyfill impls use
 * the "throws on error, resolves to bare T on ok" convention. Every
 * fn in a listed interface is wrapped structurally at bridge time
 * (subject to {@link SHOULD_NOT_WRAP}).
 *
 * Keyed on the version-less `pkg:ns/name` prefix so a 0.2.6 caller
 * and a 0.2.9 caller share the same entry — the wire shape does not
 * shift between 0.2.x patch releases in ways the wrap cares about.
 *
 * Adding a new interface here is the ONLY per-interface curation
 * needed to onboard a new throws-on-error WASI surface. No per-fn
 * allow-list to maintain.
 */
export const RESULT_ADAPTED_INTERFACES: Readonly<
  Record<string, ResultErrorShape>
> = {
  "wasi:io/streams": "stream-error",
};

/**
 * Per-interface-prefix + per-fn exclusion list: fns inside an
 * adapted interface whose polyfill impl deliberately returns a
 * non-`result<T,E>` value (typically an `own<T>` handle for a
 * related resource). Wrapping these would break the emitter's
 * decoder — the router expects a raw handle, not `{tag, val}`.
 *
 * This is the ONLY per-fn curated data the structural adapter needs.
 * Extends naturally to any future adapted interface that mixes
 * result-returning ops with a handful of `own<T>` operations
 * (subscribe-style fns, resource constructors that hand back a
 * different resource, etc.).
 */
export const SHOULD_NOT_WRAP: Readonly<
  Record<string, ReadonlySet<string>>
> = {
  "wasi:io/streams": new Set([
    // Both subscribe fns return `own<pollable>`, not
    // `result<T, stream-error>`. Wrapping their return in {tag,val}
    // would fail the emitter's `_asOwn` decoder.
    "[method]input-stream.subscribe",
    "[method]output-stream.subscribe",
  ]),
};

/**
 * @deprecated Superseded by {@link RESULT_ADAPTED_INTERFACES} +
 * {@link SHOULD_NOT_WRAP} + structural detection in
 * {@link wrapResultReturningFn}. Kept as an empty export for
 * backward compat with anyone that imported the per-fn map
 * directly — the wrap decision is no longer driven by lookups
 * against this table.
 */
export const RESULT_SHAPE_ADAPTERS: Readonly<
  Record<string, Readonly<Record<string, ResultErrorShape>>>
> = Object.freeze({});

/**
 * Shape of the FU-4 Path B emitter-emitted declared-return map. The
 * runtime-guest emitter exports one of these as `IMPORT_RESULT_SHAPES`
 * in every `.runtime-guest.mjs` binding — outer key is the full
 * `pkg:ns/iface@ver` string the router dispatches under (or `$root`
 * for world-level freestanding imports); inner key is the router's
 * `impl` lookup key (`safe_ident` for freestanding, WIT flat form for
 * resource ops). The single value `"result"` means the fn's declared
 * return type resolves to `result<T,E>`.
 *
 * Absence of an entry means the return is NOT `result<T,E>` — the
 * bridge must not fold the impl return into `{tag, val}` for those.
 *
 * Passing this map into {@link pickWrapShape} (via the third param
 * or through {@link buildWasiImpls}'s `resultShapes` option) makes
 * the wrap decision key off the emitted contract instead of the
 * fallback structural inference — eliminating the need for the
 * `SHOULD_NOT_WRAP` per-fn exclusion list for that binding.
 */
export type ImportResultShapes = Readonly<
  Record<string, Readonly<Record<string, "result">>>
>;

/**
 * Decide whether the polyfill fn at `(interfaceKey, flatName)`
 * should be wrapped by {@link wrapResultReturningFn} at bridge
 * time. Returns the {@link ResultErrorShape} to pass into the wrap
 * on wrap, or `undefined` when the raw fn should pass through
 * unwrapped.
 *
 * Two-mode decision:
 *
 * 1. Emitter-map mode (FU-4 Path B). When `emitterMap` is passed —
 *    typically the `IMPORT_RESULT_SHAPES` export of the runtime-guest
 *    binding — wrap iff the interface is in
 *    {@link RESULT_ADAPTED_INTERFACES} AND the emitter marks this fn
 *    as `"result"`-returning. The declared contract does the work
 *    the {@link SHOULD_NOT_WRAP} exclusion list did in mode 2 (a fn
 *    returning `own<pollable>` simply has no map entry). Only the
 *    error-shape lookup for reconstruction still consults the
 *    per-interface table.
 *
 * 2. Structural fallback mode. When `emitterMap` is undefined — for
 *    bindings emitted before FU-4 Path B, or code paths that don't
 *    thread the map through — wrap iff the interface is in
 *    {@link RESULT_ADAPTED_INTERFACES} AND the flat name is NOT in
 *    the interface's {@link SHOULD_NOT_WRAP} entry.
 *
 * `interfaceKey` is the full `pkg:ns/name@ver` form the emitter
 * uses; the lookup strips `@ver` to canonical `pkg:ns/name` before
 * consulting the tables. Emitter-map lookups use the full versioned
 * key verbatim (matching what the emitter writes).
 */
export function pickWrapShape(
  interfaceKey: string,
  flatName: string,
  emitterMap?: ImportResultShapes,
): ResultErrorShape | undefined {
  const at = interfaceKey.lastIndexOf("@");
  const prefix = at >= 0 ? interfaceKey.slice(0, at) : interfaceKey;
  const shape = RESULT_ADAPTED_INTERFACES[prefix];
  if (shape === undefined) return undefined;
  if (emitterMap !== undefined) {
    return emitterMap[interfaceKey]?.[flatName] === "result" ? shape : undefined;
  }
  const excluded = SHOULD_NOT_WRAP[prefix];
  if (excluded?.has(flatName)) return undefined;
  return shape;
}

/**
 * Wrap a wasi-polyfill impl fn that uses the throws-on-error
 * convention so it returns the emitter-router-expected
 * `{tag:"ok"|"err", val}` shape.
 *
 * Structural detection at call time:
 *
 *   - Sync throw / Promise rejection → `{tag:"err", val:<mapped>}`
 *     via {@link recoverErrorVariant}.
 *   - Already-shaped return with exactly `tag` + `val` own keys
 *     where `tag` is `"ok"` or `"err"` → passed through unchanged
 *     (same object identity). Protects against double-wrapping when
 *     an adapted-interface fn happens to already return the
 *     emitter-expected shape.
 *   - Anything else → `{tag:"ok", val:<returned>}`.
 *
 * The router itself is Promise-aware — it forwards a returned Promise
 * to the wasm-cm dispatcher's Suspending path — so returning a Promise
 * for both success and error is legal and preserved here for async
 * impls. Sync impls stay sync (no accidental async lift that would
 * force the router down the JSPI branch when the guest expected a
 * synchronous frame).
 *
 * Signature is preserved from the pre-FU-4 shape for backward
 * compat — external callers still pass `errShape` explicitly.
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
    if (
      out !== null &&
      typeof out === "object" &&
      "then" in out &&
      typeof (out as PromiseLike<unknown>).then === "function"
    ) {
      return (out as PromiseLike<unknown>).then(
        (val) => wrapOkOrPassThrough(val),
        (thrown) => ({
          tag: "err",
          val: recoverErrorVariant(thrown, errShape),
        }),
      );
    }
    return wrapOkOrPassThrough(out);
  };
}

/**
 * Fold a bare (or already-shaped) impl return into the emitter's
 * expected `{tag, val}` shape. Already-shaped values pass through by
 * reference — preserving object identity means a caller that
 * asserts `expect(fn()).toBe(precomputedTagVal)` still passes across
 * the wrap.
 */
function wrapOkOrPassThrough(val: unknown): unknown {
  if (isAlreadyShaped(val)) return val;
  return { tag: "ok", val };
}

/**
 * A "plain object with exactly `tag` + `val` own keys where `tag` is
 * `"ok"` or `"err"`" — the structural signature of an already-
 * emitter-shape-compatible return. Kept strict (exactly two own
 * keys) to keep the false-positive space tiny: a domain object that
 * happens to carry unrelated `tag` / `val` fields plus extras is
 * not mistaken for a result shape.
 *
 * The check is intentionally shallow — no recursive shape inspection
 * of `val`. Runtime cost: one typeof, up to two property reads, one
 * `Object.keys().length` call. Same order of magnitude as the old
 * per-fn allow-list lookup.
 */
function isAlreadyShaped(val: unknown): boolean {
  if (val === null || typeof val !== "object") return false;
  const o = val as { tag?: unknown; val?: unknown };
  const t = o.tag;
  if (t !== "ok" && t !== "err") return false;
  if (!("val" in o)) return false;
  // Strict: exactly two own props. Extras would suggest the caller
  // handed us a richer domain object that isn't a WIT result shape.
  return Object.keys(o).length === 2;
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
