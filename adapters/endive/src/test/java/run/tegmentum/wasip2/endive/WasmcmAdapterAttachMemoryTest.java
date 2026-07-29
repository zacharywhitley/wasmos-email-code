package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertDoesNotThrow;
import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.junit.jupiter.api.Assertions.assertSame;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import ai.tegmentum.webassembly4j.provider.wasmtime.WasmtimeProvider;
import java.util.List;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Nested;
import org.junit.jupiter.api.Test;
import run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader;

/**
 * End-to-end adapter proofs for the Holdout-3.5 {@code host-provider.attach-memory} wiring
 * (wasm-cm@9c2d606, {@code feat(runtime-guest): wire Holdout-3.5 memory-mode via
 * host-provider.attach-memory}).
 *
 * <p>Split across both embedder lanes:
 *
 * <ul>
 *   <li>{@link Native} exercises the ADR-011 native-CM pass-through
 *       ({@link WasmtimeCmEmbedderRuntime}) — attach-memory records the context on the
 *       provider state; asserts round-trip via the package-private
 *       {@link WasmtimeCmEmbedderRuntime#attachedMemoryFor} accessor. No runtime-guest
 *       wasm needed, so this arm runs on every platform where wasmtime4j is available.
 *   <li>{@link Portable} exercises the portable-CM lane ({@link WasmcmEmbedderRuntime}) —
 *       drives the raw-extern {@code wasmcm_host_provider_attach_memory} export on the
 *       runtime-guest wasm. Requires the wasm blob (skips cleanly when missing, matching
 *       {@link WasmcmAdapterSmokeTest#connectorInstantiateSmoke}).
 *   <li>{@link BackwardsCompat} pins the load-bearing guarantee: providers that never
 *       call {@code attachMemory} keep working — construction succeeds, closing succeeds,
 *       and the memory context stays {@code null} (native lane) / {@code None} (portable
 *       lane, verified indirectly via successful instantiation in
 *       {@link WasmcmAdapterSmokeTest#connectorInstantiateSmoke}).
 * </ul>
 */
@DisplayName("host-provider.attach-memory adapter wiring (Holdout-3.5)")
final class WasmcmAdapterAttachMemoryTest {

  /** Empty callbacks — none of the tests here exercise a live host-call dispatch. */
  private static final EmbedderCallbacks NOOP_CALLBACKS =
      new EmbedderCallbacks() {
        @Override
        public WitResult<List<Byte>, String> hostCall(
            int providerHandle, int funcIdx, List<Byte> args) {
          return WitResult.err(
              "NOOP_CALLBACKS: attach-memory tests don't dispatch hostCall (providerHandle="
                  + providerHandle
                  + " funcIdx="
                  + funcIdx
                  + ")");
        }

        @Override
        public long nowMonotonicNs() {
          return 0L;
        }

        @Override
        public List<Byte> readRandom(int len) {
          return java.util.Collections.nCopies(len, (byte) 0);
        }
      };

  private static boolean wasmtimeAvailable() {
    return new WasmtimeProvider().availability().available();
  }

  /**
   * Test-only reach-through: reflectively pull the concrete runtime out of
   * {@link WasmosEmbedderConnector}. Kept package-private + reflection-based so
   * production callers don't grow the habit of reaching around the SPI boundary.
   */
  private static Object reflectRuntime(WasmosEmbedderConnector connector) {
    try {
      java.lang.reflect.Field f = WasmosEmbedderConnector.class.getDeclaredField("runtime");
      f.setAccessible(true);
      return f.get(connector);
    } catch (ReflectiveOperationException e) {
      throw new AssertionError(
          "test setup: WasmosEmbedderConnector.runtime field lookup failed", e);
    }
  }

  private static WasmtimeCmEmbedderRuntime runtimeAsWasmtime(WasmosEmbedderConnector connector) {
    return (WasmtimeCmEmbedderRuntime) reflectRuntime(connector);
  }

  private static WasmcmEmbedderRuntime runtimeAsPortable(WasmosEmbedderConnector connector) {
    return (WasmcmEmbedderRuntime) reflectRuntime(connector);
  }

  // ------------------------------------------------------------------
  // Native-CM lane (ADR-011 pass-through). No runtime-guest wasm.
  // ------------------------------------------------------------------

  @Nested
  @DisplayName("native-CM pass-through (WasmtimeCmEmbedderRuntime)")
  final class Native {

    @Test
    @DisplayName("attachMemory records the memory context on the provider state")
    void attachMemory_recordsContext() {
      assumeTrue(wasmtimeAvailable(), "wasmtime4j not available on this platform");
      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.openNativeCmPassThrough(NOOP_CALLBACKS)) {
        WasmtimeCmEmbedderRuntime rt = runtimeAsWasmtime(connector);

        HostProvider provider = connector.registerProvider("test:iface/one@0.1.0", 3);
        assertNotNull(provider);
        assertNull(
            rt.attachedMemoryFor(provider.handle()),
            "fresh provider must have no memory context attached");

        HostProviderMemory mem =
            new HostProviderMemory(0xCAFEBABEL, 0xDEADBEEFL, StringEncoding.UTF8);
        rt.attachMemory(provider, mem);

        ai.tegmentum.wasmos.embedder.generated.HostProviderMemory landed =
            rt.attachedMemoryFor(provider.handle());
        assertNotNull(landed, "attachMemory must land the context on the provider state");
        assertEquals(0xCAFEBABEL, landed.memory());
        assertEquals(0xDEADBEEFL, landed.realloc());
        assertTrue(
            landed.stringEncoding()
                instanceof ai.tegmentum.wasmos.embedder.generated.StringEncoding.Utf8);
      }
    }

    @Test
    @DisplayName("attachMemory has replace-semantics on repeated calls")
    void attachMemory_replacesOnSecondCall() {
      assumeTrue(wasmtimeAvailable(), "wasmtime4j not available on this platform");
      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.openNativeCmPassThrough(NOOP_CALLBACKS)) {
        WasmtimeCmEmbedderRuntime rt = runtimeAsWasmtime(connector);

        HostProvider provider = connector.registerProvider("test:iface/two@0.1.0", 1);
        rt.attachMemory(provider, new HostProviderMemory(1L, 2L, StringEncoding.UTF8));
        rt.attachMemory(provider, new HostProviderMemory(9L, 8L, StringEncoding.UTF16));

        ai.tegmentum.wasmos.embedder.generated.HostProviderMemory landed =
            rt.attachedMemoryFor(provider.handle());
        assertEquals(9L, landed.memory(), "second attach must win");
        assertEquals(8L, landed.realloc(), "second attach must win");
        assertTrue(
            landed.stringEncoding()
                instanceof ai.tegmentum.wasmos.embedder.generated.StringEncoding.Utf16);
      }
    }

    @Test
    @DisplayName("hostProviderAttachMemory on an unknown handle throws IllegalStateException")
    void attachMemory_unknownHandle_throws() {
      assumeTrue(wasmtimeAvailable(), "wasmtime4j not available on this platform");
      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.openNativeCmPassThrough(NOOP_CALLBACKS)) {
        WasmtimeCmEmbedderRuntime rt = runtimeAsWasmtime(connector);
        IllegalStateException e =
            assertThrows(
                IllegalStateException.class,
                () ->
                    rt.hostProviderAttachMemory(
                        0xFFFF_FFFFL,
                        new HostProviderMemory(0L, 0L, StringEncoding.UTF8).toSpi()),
                "attach-memory on unknown handle must surface a clean diagnostic");
        assertTrue(
            e.getMessage().contains("unknown provider handle"),
            () -> "diagnostic should key on the unknown-handle case: " + e.getMessage());
      }
    }

    @Test
    @DisplayName("attachMemory rejects null args at the wasi-rs facade")
    void attachMemory_rejectsNull() {
      assumeTrue(wasmtimeAvailable(), "wasmtime4j not available on this platform");
      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.openNativeCmPassThrough(NOOP_CALLBACKS)) {
        WasmtimeCmEmbedderRuntime rt = runtimeAsWasmtime(connector);
        assertThrows(
            IllegalArgumentException.class,
            () -> rt.attachMemory(null, new HostProviderMemory(0L, 0L, StringEncoding.UTF8)));
        HostProvider provider = connector.registerProvider("test:iface/three@0.1.0", 0);
        assertThrows(IllegalArgumentException.class, () -> rt.attachMemory(provider, null));
      }
    }
  }

  // ------------------------------------------------------------------
  // Portable-CM lane. Requires the wasm-cm runtime-guest wasm.
  // ------------------------------------------------------------------

  @Nested
  @DisplayName("portable-CM raw-extern (WasmcmEmbedderRuntime)")
  final class Portable {

    @Test
    @DisplayName("attachMemory drives wasmcm_host_provider_attach_memory to a success return")
    void attachMemory_reachesGuestExport() {
      byte[] guestBytes = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
      assumeTrue(
          guestBytes != null,
          () ->
              "wasm-cm runtime-guest wasm not built -- see WasmcmFullSandwichTest.sandwichSketch "
                  + "for the recipe; the harness itself is landed regardless");
      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.open(guestBytes, NOOP_CALLBACKS)) {
        WasmcmEmbedderRuntime rt = runtimeAsPortable(connector);
        HostProvider provider = connector.registerProvider("test:iface/portable@0.1.0", 2);
        // The u64 handles here are opaque to the guest -- it interprets them via
        // MemoryHandle::from_raw / FuncHandle::from_raw only on demand from a
        // canon-lower callback. Any value round-trips at attach time.
        HostProviderMemory mem =
            new HostProviderMemory(0x1234L, 0x5678L, StringEncoding.UTF8);
        assertDoesNotThrow(
            () -> rt.attachMemory(provider, mem),
            "attach-memory to a live provider on the raw-extern lane must succeed");
        // Replace-semantics on the guest side too.
        assertDoesNotThrow(
            () ->
                rt.attachMemory(provider, new HostProviderMemory(9L, 10L, StringEncoding.UTF16)),
            "second attach must succeed (replace-semantics on the guest)");
      }
    }

    @Test
    @DisplayName("attachMemory on an unknown provider handle surfaces the guest's diagnostic")
    void attachMemory_unknownHandle_surfacesDiagnostic() {
      byte[] guestBytes = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
      assumeTrue(guestBytes != null, "runtime-guest not built");
      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.open(guestBytes, NOOP_CALLBACKS)) {
        WasmcmEmbedderRuntime rt = runtimeAsPortable(connector);
        // Fabricate a handle that no register-host-provider call issued.
        IllegalStateException e =
            assertThrows(
                IllegalStateException.class,
                () ->
                    rt.hostProviderAttachMemory(
                        0xDEAD_BEEFL,
                        new HostProviderMemory(0L, 0L, StringEncoding.UTF8).toSpi()));
        assertTrue(
            e.getMessage().contains("wasmcm_host_provider_attach_memory returned 0")
                || e.getMessage().contains("unknown provider handle"),
            () -> "diagnostic must key on the failure mode: " + e.getMessage());
      }
    }
  }

  // ------------------------------------------------------------------
  // Backwards-compat: legacy providers keep working end-to-end.
  // ------------------------------------------------------------------

  @Nested
  @DisplayName("backwards-compat: legacy providers (no attachMemory call)")
  final class BackwardsCompat {

    @Test
    @DisplayName("native-CM: register + close a provider without ever calling attachMemory")
    void native_legacyProvider() {
      assumeTrue(wasmtimeAvailable(), "wasmtime4j not available on this platform");
      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.openNativeCmPassThrough(NOOP_CALLBACKS)) {
        WasmtimeCmEmbedderRuntime rt = runtimeAsWasmtime(connector);
        HostProvider legacy = connector.registerProvider("legacy:iface/one@0.1.0", 2);
        assertNotNull(legacy);
        assertNull(
            rt.attachedMemoryFor(legacy.handle()),
            "legacy provider must NOT have a memory context (backwards-compat)");
        legacy.close();
        assertNull(
            rt.attachedMemoryFor(legacy.handle()),
            "close must clear provider state and leave the accessor at null");
      }
    }

    @Test
    @DisplayName("portable-CM: register + close a legacy provider without attachMemory")
    void portable_legacyProvider() {
      byte[] guestBytes = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
      assumeTrue(guestBytes != null, "runtime-guest not built");
      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.open(guestBytes, NOOP_CALLBACKS)) {
        HostProvider legacy = connector.registerProvider("legacy:iface/portable@0.1.0", 2);
        assertNotNull(legacy);
        // Close is a no-op on the raw-extern lane (guest arena is reclaimed at
        // shutdown), so we just assert it doesn't throw.
        assertDoesNotThrow(legacy::close);
      }
    }

    @Test
    @DisplayName("legacy provider handle stays distinct from attach-memory-enrolled provider")
    void legacyAndAttached_coexist() {
      assumeTrue(wasmtimeAvailable(), "wasmtime4j not available on this platform");
      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.openNativeCmPassThrough(NOOP_CALLBACKS)) {
        WasmtimeCmEmbedderRuntime rt = runtimeAsWasmtime(connector);
        HostProvider legacy = connector.registerProvider("mixed:iface/legacy@0.1.0", 1);
        HostProvider withMemory = connector.registerProvider("mixed:iface/withmem@0.1.0", 1);
        HostProviderMemory mem =
            new HostProviderMemory(0xAAL, 0xBBL, StringEncoding.LATIN1_OR_UTF16);
        rt.attachMemory(withMemory, mem);

        assertNull(
            rt.attachedMemoryFor(legacy.handle()),
            "legacy provider must remain memory-less alongside an enrolled sibling");
        ai.tegmentum.wasmos.embedder.generated.HostProviderMemory landed =
            rt.attachedMemoryFor(withMemory.handle());
        assertNotNull(landed, "enrolled provider must retain its memory context");
        assertSame(
            StringEncoding.LATIN1_OR_UTF16,
            StringEncoding.fromSpi(landed.stringEncoding()),
            "landed context must preserve the string-encoding hint");
      }
    }
  }
}
