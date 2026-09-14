package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assertions.fail;

import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.atomic.AtomicReference;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Nested;
import org.junit.jupiter.api.Test;
import run.tegmentum.wasip2.endive.wasmcm.CodecException;
import run.tegmentum.wasip2.endive.wasmcm.ComponentValue;
import run.tegmentum.wasip2.endive.wasmcm.RecordField;
import run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec;

/**
 * Round-trip and error-path coverage for {@link ProviderRouter}.
 *
 * <p>The dispatch happy path — arg frame decoded, handler invoked with typed {@link
 * ComponentValue}s, return frame re-encoded — is the middle-bridge contract that {@code
 * JvmWasmosHost} will bind against in the follow-on step. The negative tests pin the error surface
 * ({@link ProviderRouter.UnknownFuncException}, {@link ProviderRouter.DispatchException} wrapping
 * {@link CodecException}) so downstream {@code EmbedderCallbacks.hostCall} implementations can rely
 * on a single exception hierarchy at the router boundary.
 */
@DisplayName("ProviderRouter: decode -> dispatch -> encode round-trip")
final class ProviderRouterTest {

  private static final String IFACE = "wasip2:host/primitives@0.1.0";

  // ---------------------------------------------------------------------
  // Builder + introspection.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("builder retains interface name and bound slots")
  void builderRetainsMetadata() {
    ProviderHandler noop = args -> Collections.emptyList();
    ProviderRouter router = ProviderRouter.builder(IFACE).slot(0, noop).slot(2, noop).build();
    assertEquals(IFACE, router.interfaceName());
    assertTrue(router.hasSlot(0), "slot 0 was registered");
    assertTrue(router.hasSlot(2), "slot 2 was registered");
    assertEquals(false, router.hasSlot(1), "slot 1 was not registered");
    assertEquals(2, router.slots().size(), "only bound slots appear in slots()");
  }

  @Test
  @DisplayName("builder rejects negative slot index and null handler")
  void builderRejectsBadInputs() {
    ProviderRouter.Builder b = ProviderRouter.builder(IFACE);
    assertThrows(IllegalArgumentException.class, () -> b.slot(-1, args -> null));
    assertThrows(NullPointerException.class, () -> b.slot(0, null));
    assertThrows(NullPointerException.class, () -> ProviderRouter.builder(null));
  }

  @Test
  @DisplayName("slots() snapshot is unmodifiable")
  void slotsSnapshotIsUnmodifiable() {
    ProviderRouter router =
        ProviderRouter.builder(IFACE).slot(0, args -> Collections.emptyList()).build();
    assertThrows(
        UnsupportedOperationException.class,
        () -> router.slots().put(1, a -> Collections.emptyList()));
  }

  // ---------------------------------------------------------------------
  // Happy-path dispatch.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("dispatch: zero-arg -> u64 return (clock-monotonic-now-ns shape)")
  void dispatchZeroArgU64Return() {
    ProviderRouter router =
        ProviderRouter.builder(IFACE)
            .slot(0, args -> Collections.singletonList(ComponentValue.u64(42L)))
            .build();

    byte[] resultFrame = router.dispatch(0, new byte[0]);
    List<ComponentValue> decoded = WasmcmCodec.decodeFrame(resultFrame);
    assertEquals(1, decoded.size());
    assertEquals(42L, ((ComponentValue.U64) decoded.get(0)).value());
  }

  @Test
  @DisplayName("dispatch: null argFrame is treated as an empty frame")
  void dispatchNullArgFrame() {
    AtomicReference<List<ComponentValue>> observed = new AtomicReference<>();
    ProviderRouter router =
        ProviderRouter.builder(IFACE)
            .slot(
                0,
                args -> {
                  observed.set(args);
                  return Collections.emptyList();
                })
            .build();

    router.dispatch(0, null);
    assertNotNull(observed.get(), "handler was invoked");
    assertEquals(0, observed.get().size(), "null argFrame decoded to an empty list");
  }

  @Test
  @DisplayName("dispatch: null return is encoded as an empty frame")
  void dispatchNullReturnIsEmptyFrame() {
    ProviderRouter router = ProviderRouter.builder(IFACE).slot(0, args -> null).build();
    byte[] resultFrame = router.dispatch(0, new byte[0]);
    List<ComponentValue> decoded = WasmcmCodec.decodeFrame(resultFrame);
    assertTrue(decoded.isEmpty(), "null return decodes back to empty list");
  }

  @Test
  @DisplayName("dispatch: two-u32 args -> u32 return (add(u32, u32) shape)")
  void dispatchTwoU32ArgsU32Return() {
    ProviderRouter router =
        ProviderRouter.builder(IFACE)
            .slot(
                5,
                args -> {
                  int a = ((ComponentValue.U32) args.get(0)).value();
                  int b = ((ComponentValue.U32) args.get(1)).value();
                  return Collections.singletonList(ComponentValue.u32(a + b));
                })
            .build();

    byte[] argFrame =
        WasmcmCodec.encodeFrame(Arrays.asList(ComponentValue.u32(2), ComponentValue.u32(3)));
    byte[] resultFrame = router.dispatch(5, argFrame);
    List<ComponentValue> decoded = WasmcmCodec.decodeFrame(resultFrame);
    assertEquals(1, decoded.size());
    assertEquals(5, ((ComponentValue.U32) decoded.get(0)).value());
  }

  @Test
  @DisplayName("dispatch: record round-trips through decode / handler / encode")
  void dispatchRecordRoundtrip() {
    ProviderRouter router =
        ProviderRouter.builder(IFACE)
            .slot(
                0,
                args -> {
                  // Echo the first arg back out. Proves the decoded value is a
                  // usable ComponentValue tree that survives re-encoding
                  // byte-identically.
                  return Collections.singletonList(args.get(0));
                })
            .build();

    ComponentValue rec =
        ComponentValue.record(
            Arrays.asList(
                new RecordField("method", ComponentValue.str("POST")),
                new RecordField("timeout-ns", ComponentValue.u64(5_000_000_000L))));
    byte[] argFrame = WasmcmCodec.encodeFrame(Collections.singletonList(rec));
    byte[] resultFrame = router.dispatch(0, argFrame);

    List<ComponentValue> decoded = WasmcmCodec.decodeFrame(resultFrame);
    assertEquals(1, decoded.size(), "single-value return frame");
    assertEquals(rec, decoded.get(0), "record survived decode -> handler -> encode");
  }

  @Test
  @DisplayName("dispatch: multiple slots dispatch independently to their handlers")
  void dispatchMultipleSlotsIndependent() {
    ProviderRouter router =
        ProviderRouter.builder(IFACE)
            .slot(0, args -> Collections.singletonList(ComponentValue.u64(1L)))
            .slot(1, args -> Collections.singletonList(ComponentValue.u64(2L)))
            .slot(2, args -> Collections.singletonList(ComponentValue.u64(3L)))
            .build();

    for (int i = 0; i < 3; i++) {
      byte[] resultFrame = router.dispatch(i, new byte[0]);
      List<ComponentValue> decoded = WasmcmCodec.decodeFrame(resultFrame);
      assertEquals(1, decoded.size());
      assertEquals((long) (i + 1), ((ComponentValue.U64) decoded.get(0)).value());
    }
  }

  // ---------------------------------------------------------------------
  // Error paths.
  // ---------------------------------------------------------------------

  @Nested
  @DisplayName("error paths")
  final class Errors {

    @Test
    @DisplayName("unknown funcIdx throws UnknownFuncException carrying interface + slot")
    void unknownFuncIdx() {
      ProviderRouter router =
          ProviderRouter.builder(IFACE)
              .slot(0, args -> Collections.singletonList(ComponentValue.u64(0L)))
              .build();

      ProviderRouter.UnknownFuncException err =
          assertThrows(
              ProviderRouter.UnknownFuncException.class, () -> router.dispatch(7, new byte[0]));
      assertEquals(IFACE, err.interfaceName());
      assertEquals(7, err.funcIdx());
      // Also assert it is a DispatchException subclass so callers can catch either.
      assertTrue(
          err instanceof ProviderRouter.DispatchException,
          "UnknownFuncException must be a DispatchException subclass");
    }

    @Test
    @DisplayName("malformed argument frame surfaces as DispatchException wrapping CodecException")
    void malformedArgFrameSurfacesAsDispatchException() {
      ProviderRouter router =
          ProviderRouter.builder(IFACE).slot(0, args -> Collections.emptyList()).build();

      // Frame claims 5 values but contains no value bytes. Decoder should
      // trip Truncated inside decodeFrame; router wraps as DispatchException.
      byte[] malformed = new byte[8];
      // total-bytes header = 8, count = 5, no payload
      writeU32LE(malformed, 0, 8);
      writeU32LE(malformed, 4, 5);

      ProviderRouter.DispatchException err =
          assertThrows(ProviderRouter.DispatchException.class, () -> router.dispatch(0, malformed));
      assertTrue(
          err.getCause() instanceof CodecException,
          () -> "expected wrapped CodecException, got " + err.getCause());
      assertTrue(
          err.getMessage().contains("decode failed"),
          () -> "expected message to mention decode phase, got: " + err.getMessage());
      assertTrue(err.getMessage().contains(IFACE));
      assertTrue(err.getMessage().contains("funcIdx=0") || err.getMessage().contains("#0"));
    }

    @Test
    @DisplayName("handler RuntimeException propagates unwrapped (matches ad-hoc router contract)")
    void handlerRuntimeExceptionPropagates() {
      RuntimeException boom = new IllegalStateException("handler blew up");
      ProviderRouter router =
          ProviderRouter.builder(IFACE)
              .slot(
                  0,
                  args -> {
                    throw boom;
                  })
              .build();

      IllegalStateException thrown =
          assertThrows(IllegalStateException.class, () -> router.dispatch(0, new byte[0]));
      // Must be the same instance — the router does NOT wrap handler exceptions,
      // so upstream code can catch its own throw types.
      assertSame(boom, thrown, "router must propagate handler exceptions unwrapped");
    }

    @Test
    @DisplayName("nested slot dispatch does not confuse handlers")
    void reentrantDispatch() {
      // Slot 0 recursively dispatches into slot 1 to prove no per-call state
      // leaks between invocations.
      List<ProviderRouter> ref = new ArrayList<>();
      ProviderRouter router =
          ProviderRouter.builder(IFACE)
              .slot(
                  0,
                  args -> {
                    byte[] inner = ref.get(0).dispatch(1, new byte[0]);
                    List<ComponentValue> innerVals = WasmcmCodec.decodeFrame(inner);
                    long v = ((ComponentValue.U64) innerVals.get(0)).value();
                    return Collections.singletonList(ComponentValue.u64(v + 100));
                  })
              .slot(1, args -> Collections.singletonList(ComponentValue.u64(7L)))
              .build();
      ref.add(router);

      byte[] resultFrame = router.dispatch(0, new byte[0]);
      List<ComponentValue> decoded = WasmcmCodec.decodeFrame(resultFrame);
      assertEquals(107L, ((ComponentValue.U64) decoded.get(0)).value());
    }
  }

  // ---------------------------------------------------------------------
  // Handler-as-method-reference shape — proof that JvmWasmosHost can bind
  // strongly-typed methods directly to slots in the follow-on step.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("handlers can be method references to a typed host object")
  void methodReferenceBinding() {
    FakeTypedHost host = new FakeTypedHost();
    ProviderRouter router =
        ProviderRouter.builder(IFACE)
            .slot(0, host::clockMonotonicNowNs)
            .slot(1, host::echoU32)
            .build();

    byte[] r0 = router.dispatch(0, new byte[0]);
    assertEquals(123L, ((ComponentValue.U64) WasmcmCodec.decodeFrame(r0).get(0)).value());

    byte[] argFrame = WasmcmCodec.encodeFrame(Collections.singletonList(ComponentValue.u32(9)));
    byte[] r1 = router.dispatch(1, argFrame);
    assertEquals(9, ((ComponentValue.U32) WasmcmCodec.decodeFrame(r1).get(0)).value());

    if (host.calls != 2) {
      fail("expected 2 host method calls, saw " + host.calls);
    }
  }

  /**
   * Miniature stand-in for the eventual {@code JvmWasmosHost}. Demonstrates the shape a real host
   * will use: methods that consume typed {@link ComponentValue}s and return typed ones.
   */
  static final class FakeTypedHost {
    int calls = 0;

    List<ComponentValue> clockMonotonicNowNs(List<ComponentValue> args) {
      calls++;
      return Collections.singletonList(ComponentValue.u64(123L));
    }

    List<ComponentValue> echoU32(List<ComponentValue> args) {
      calls++;
      int v = ((ComponentValue.U32) args.get(0)).value();
      return Collections.singletonList(ComponentValue.u32(v));
    }
  }

  // ---------------------------------------------------------------------
  // Local low-level helpers (mirror the WasmcmCodec test-side helpers).
  // ---------------------------------------------------------------------

  private static void writeU32LE(byte[] buf, int off, int v) {
    buf[off] = (byte) (v & 0xFF);
    buf[off + 1] = (byte) ((v >>> 8) & 0xFF);
    buf[off + 2] = (byte) ((v >>> 16) & 0xFF);
    buf[off + 3] = (byte) ((v >>> 24) & 0xFF);
  }
}
