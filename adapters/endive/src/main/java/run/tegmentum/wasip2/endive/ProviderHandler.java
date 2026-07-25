package run.tegmentum.wasip2.endive;

import java.util.List;
import run.tegmentum.wasip2.endive.wasmcm.ComponentValue;

/**
 * Per-slot handler for a wasmcm host-provider function.
 *
 * <p>A {@link ProviderRouter} decodes the incoming {@code arg_frame} into a list of {@link
 * ComponentValue} via {@link run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec#decodeFrame(byte[])},
 * looks up the {@link ProviderHandler} registered at the invoked function slot, calls {@link
 * #handle(List)} with the decoded arguments, and re-encodes the returned values back into a wire
 * frame via {@link run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec#encodeFrame(List)}.
 *
 * <p>Implementations receive strongly-typed arguments (after casting each {@link ComponentValue} to
 * the expected subclass — {@link ComponentValue.U64}, {@link ComponentValue.Str}, {@link
 * ComponentValue.Record}, …) and return the function's result as a list of {@link ComponentValue}.
 * A {@code void}-returning function returns {@link java.util.Collections#emptyList()} (or {@code
 * null} — the router treats null identically).
 *
 * <p>The handler contract is single-return-frame per invocation. If a handler needs to signal an
 * application-level error, it should return a {@link ComponentValue.Result} value; runtime failures
 * (bad-cast, index-out-of-bounds, IO) may throw — the router surfaces the exception at the {@link
 * ProviderRouter#dispatch(int, byte[])} boundary.
 *
 * <p>Instances of this interface will typically be method references or lambdas that project onto
 * strongly-typed methods of a host object (e.g. {@code JvmWasmosHost} in the follow-on step).
 */
@FunctionalInterface
public interface ProviderHandler {

  /**
   * Invoke the wrapped function slot with the decoded {@code args}.
   *
   * @param args decoded {@link ComponentValue} arguments for the function slot. Never {@code null};
   *     may be empty for zero-arg functions.
   * @return the function's return values as a list of {@link ComponentValue}. May return {@code
   *     null} or {@link java.util.Collections#emptyList()} for {@code void}-returning functions.
   */
  List<ComponentValue> handle(List<ComponentValue> args);
}
