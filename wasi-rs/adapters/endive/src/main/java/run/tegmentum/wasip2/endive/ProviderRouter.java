package run.tegmentum.wasip2.endive;

import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import run.tegmentum.wasip2.endive.wasmcm.CodecException;
import run.tegmentum.wasip2.endive.wasmcm.ComponentValue;
import run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec;

/**
 * Production dispatch table for a single wasmcm host-provider interface.
 *
 * <p>Bridges the raw {@code (funcIdx, argFrame) -> resultFrame} shape that {@link
 * ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks#hostCall(int, int, java.util.List)
 * EmbedderCallbacks.hostCall} delivers onto typed {@link ProviderHandler} invocations. Each router
 * carries a fixed set of function slots (indexed by the WIT-declared function order for the wrapped
 * interface), each bound to a {@link ProviderHandler} at construction time.
 *
 * <p>Every {@link #dispatch(int, byte[])} call:
 *
 * <ol>
 *   <li>decodes the {@code argFrame} bytes into a {@code List<ComponentValue>} via {@link
 *       WasmcmCodec#decodeFrame(byte[])} — an empty {@code argFrame} (matches
 *       wasmcm-runtime-guest's zero-arg calling convention) decodes to an empty list,
 *   <li>looks up the {@link ProviderHandler} at {@code funcIdx}; missing slots throw {@link
 *       UnknownFuncException},
 *   <li>invokes the handler with the decoded args,
 *   <li>encodes the handler's return value back into a wire frame via {@link
 *       WasmcmCodec#encodeFrame(List)} — a {@code null} return is treated as an empty list.
 * </ol>
 *
 * <p>Codec failures at either end surface as {@link DispatchException} wrapping the underlying
 * {@link CodecException}, so callers translating to an {@code EmbedderCallbacks.hostCall} err-arm
 * see a single exception hierarchy.
 *
 * <p>Runtime exceptions thrown by the handler itself propagate to the {@link #dispatch(int,
 * byte[])} caller unwrapped, matching the ad-hoc test-side {@code ProviderRouter} it replaces.
 *
 * <h2>Construction</h2>
 *
 * <pre>
 *   ProviderRouter router = ProviderRouter.builder("wasip2:host/primitives@0.1.0")
 *       .slot(0, args -&gt; nowMonotonicNs())     // clock-monotonic-now-ns
 *       .slot(1, args -&gt; nowWallNs())          // clock-wall-now-ns
 *       .slot(2, args -&gt; monotonicResolutionNs())
 *       .build();
 * </pre>
 *
 * <p>The {@link Builder} returns the built router; a companion {@code
 * ai.tegmentum.wasmos.embedder.generated.HostProvider} handle acquired from {@link
 * WasmosEmbedderConnector#registerProvider(String, int)} carries the wire-side registration. Wiring
 * the two together (usually in the caller's {@code EmbedderCallbacks} implementation) closes the
 * dispatch loop.
 */
public final class ProviderRouter {

  private final String interfaceName;
  private final Map<Integer, ProviderHandler> slots;

  private ProviderRouter(String interfaceName, Map<Integer, ProviderHandler> slots) {
    this.interfaceName = interfaceName;
    this.slots = Collections.unmodifiableMap(new HashMap<>(slots));
  }

  // ---------------------------------------------------------------------
  // Factory + Builder.
  // ---------------------------------------------------------------------

  /**
   * Start building a router for the given WIT interface. The {@code interfaceName} is metadata —
   * used only in error messages; the wire-side registration lives on the companion {@code
   * HostProvider} handle.
   */
  public static Builder builder(String interfaceName) {
    return new Builder(interfaceName);
  }

  /** Mutable builder for {@link ProviderRouter}. Not thread-safe. */
  public static final class Builder {
    private final String interfaceName;
    private final Map<Integer, ProviderHandler> slots = new HashMap<>();

    private Builder(String interfaceName) {
      this.interfaceName = Objects.requireNonNull(interfaceName, "interfaceName");
    }

    /**
     * Register {@code handler} at function slot {@code funcIdx} (WIT declaration order). Overwrites
     * any prior binding for the same slot.
     *
     * @throws IllegalArgumentException if {@code funcIdx} is negative
     * @throws NullPointerException if {@code handler} is {@code null}
     */
    public Builder slot(int funcIdx, ProviderHandler handler) {
      if (funcIdx < 0) {
        throw new IllegalArgumentException("funcIdx must be non-negative, got " + funcIdx);
      }
      slots.put(funcIdx, Objects.requireNonNull(handler, "handler"));
      return this;
    }

    /** Materialise the router. The returned instance is immutable. */
    public ProviderRouter build() {
      return new ProviderRouter(interfaceName, slots);
    }
  }

  // ---------------------------------------------------------------------
  // Introspection.
  // ---------------------------------------------------------------------

  /** WIT interface name this router was built for (metadata only). */
  public String interfaceName() {
    return interfaceName;
  }

  /** Immutable snapshot of the bound function slots, keyed by {@code funcIdx}. */
  public Map<Integer, ProviderHandler> slots() {
    return slots;
  }

  /** {@code true} if a handler is registered for {@code funcIdx}. */
  public boolean hasSlot(int funcIdx) {
    return slots.containsKey(funcIdx);
  }

  // ---------------------------------------------------------------------
  // Dispatch.
  // ---------------------------------------------------------------------

  /**
   * Decode {@code argFrame}, dispatch to the handler at {@code funcIdx}, encode the return values.
   *
   * @param funcIdx WIT-declared function slot index for the wrapped interface
   * @param argFrame wire-encoded argument frame. {@code null} is treated as an empty frame (matches
   *     wasmcm-runtime-guest's zero-arg convention).
   * @return wire-encoded return-value frame; never {@code null}. Guaranteed to be a well-formed
   *     wasmcm frame — the length header matches the returned array's length.
   * @throws UnknownFuncException if no handler is registered at {@code funcIdx}
   * @throws DispatchException if the argument frame or return frame fails codec round-trip
   */
  public byte[] dispatch(int funcIdx, byte[] argFrame) {
    ProviderHandler handler = slots.get(funcIdx);
    if (handler == null) {
      throw new UnknownFuncException(interfaceName, funcIdx);
    }
    List<ComponentValue> args;
    try {
      args = WasmcmCodec.decodeFrame(argFrame == null ? new byte[0] : argFrame);
    } catch (CodecException e) {
      throw new DispatchException(
          "decode failed for " + interfaceName + "#" + funcIdx + ": " + e.getMessage(), e);
    }
    List<ComponentValue> ret = handler.handle(args);
    if (ret == null) {
      ret = Collections.emptyList();
    }
    try {
      return WasmcmCodec.encodeFrame(ret);
    } catch (CodecException e) {
      throw new DispatchException(
          "encode failed for " + interfaceName + "#" + funcIdx + ": " + e.getMessage(), e);
    }
  }

  // ---------------------------------------------------------------------
  // Errors.
  // ---------------------------------------------------------------------

  /**
   * Thrown from {@link ProviderRouter#dispatch(int, byte[])} on any failure that is not the
   * handler's own {@link RuntimeException} escaping. Kept unchecked so that upstream {@code
   * EmbedderCallbacks.hostCall} implementations can translate at their own boundary rather than
   * carrying a {@code throws} clause.
   */
  public static class DispatchException extends RuntimeException {
    private static final long serialVersionUID = 1L;

    public DispatchException(String message) {
      super(message);
    }

    public DispatchException(String message, Throwable cause) {
      super(message, cause);
    }
  }

  /** Dispatched-to {@code funcIdx} has no registered handler. */
  public static final class UnknownFuncException extends DispatchException {
    private static final long serialVersionUID = 1L;
    private final String interfaceName;
    private final int funcIdx;

    public UnknownFuncException(String interfaceName, int funcIdx) {
      super("no handler registered at " + interfaceName + " funcIdx=" + funcIdx);
      this.interfaceName = interfaceName;
      this.funcIdx = funcIdx;
    }

    public String interfaceName() {
      return interfaceName;
    }

    public int funcIdx() {
      return funcIdx;
    }
  }
}
