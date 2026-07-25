package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.wasmtime4j.component.ComponentVal;
import ai.tegmentum.wasmtime4j.component.ComponentValFactory;
import ai.tegmentum.webassembly4j.api.Component;
import ai.tegmentum.webassembly4j.api.ComponentInstance;
import ai.tegmentum.webassembly4j.api.DefaultLinkingContext;
import ai.tegmentum.webassembly4j.api.DefaultWasiContext;
import ai.tegmentum.webassembly4j.api.Engine;
import ai.tegmentum.webassembly4j.api.WitHostFunction;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import ai.tegmentum.webassembly4j.provider.wasmtime.WasmtimeProvider;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;

/**
 * ADR-008 WIT-native sandwich (companion to {@link WasmcmFullSandwichTest}).
 *
 * <p>{@link WasmcmFullSandwichTest#sandwichSketch} exercises the raw-extern path (Endive core-Wasm
 * engine + {@link run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader}). This class exercises the
 * alternate WIT-native path: the componentized {@code wasmcm_runtime_guest.component.wasm} blob
 * loaded through {@code webassembly4j}'s Component surface (typically {@code wasmtime4j-provider}),
 * dispatched via {@link WasmtimeCmEmbedderRuntime}.
 *
 * <p>Both codepaths must stay covered so the additive-migration guarantee of ADR-008 §Per-embedder
 * migration is enforceable — landing the WIT path must not silently regress the raw-extern path,
 * and vice versa.
 */
@DisplayName("wasmcm full sandwich (WIT-native path — ADR-008)")
final class WasmcmFullSandwichWitPathTest {

  /** System-property override for the componentized runtime-guest blob. */
  static final String WASMCM_GUEST_COMPONENT_PROP = "wasmcm.runtime.guest.component.wasm";

  /** Fallback filesystem paths tried when the system property is unset. */
  private static final String[] FALLBACK_COMPONENT_PATHS = {
    "../../../wasm-cm/dist/wasmcm_runtime_guest.component.wasm",
    System.getProperty("user.home", "") + "/git/wasm-cm/dist/wasmcm_runtime_guest.component.wasm",
    System.getProperty("user.home", "")
        + "/git/wasm-cm/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.component.wasm",
  };

  private static Path locateComponentizedGuestOrNull() {
    String override = System.getProperty(WASMCM_GUEST_COMPONENT_PROP);
    if (override != null && !override.isEmpty()) {
      Path p = Paths.get(override);
      return Files.isRegularFile(p) ? p : null;
    }
    for (String candidate : FALLBACK_COMPONENT_PATHS) {
      if (candidate == null || candidate.isEmpty()) {
        continue;
      }
      Path p = Paths.get(candidate);
      if (Files.isRegularFile(p)) {
        return p;
      }
    }
    return null;
  }

  private static Path locateAppComponentOrNull() {
    Path[] candidates = {
      Paths.get("../../dist/clock_reader.component.wasm"),
      Paths.get("dist/clock_reader.component.wasm"),
    };
    for (Path p : candidates) {
      if (Files.isRegularFile(p)) {
        return p;
      }
    }
    return null;
  }

  private static Path locateSandwichOrNull() {
    Path app = locateAppComponentOrNull();
    if (app == null || app.getParent() == null) {
      return null;
    }
    Path composed = app.getParent().resolve("sandwich.component.wasm");
    return Files.isRegularFile(composed) ? composed : null;
  }

  private static boolean wasmtimeAvailable() {
    return new WasmtimeProvider().availability().available();
  }

  // ---------------------------------------------------------------------
  // Contract test — enforces the "no fake success" posture at scaffold
  // stage. Passes regardless of whether Task 51's live wire has landed.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("scaffold refuses construction until WIT-native wire is fully ready")
  void scaffoldRefusesConstructionUntilWireReady() {
    if (WasmtimeCmEmbedderRuntime.WIT_NATIVE_WIRE_READY) {
      // Post-Task-51-follow-on: constructor accepts a real ComponentInstance.
      // Scaffold guard is retired; nothing to assert here.
      return;
    }
    UnsupportedOperationException ex =
        assertThrows(
            UnsupportedOperationException.class,
            () -> new WasmtimeCmEmbedderRuntime(new StubComponentInstance(), new NoopCallbacks()));
    assertNotNull(ex.getMessage(), "scaffold guard must carry a diagnostic");
  }

  // ---------------------------------------------------------------------
  // Live sandwich — assumes the componentized runtime-guest blob is
  // available. Skips otherwise. Stays a load-bearing regression alongside
  // WasmcmFullSandwichTest#sandwichSketch (raw-extern path).
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("componentized runtime-guest instantiates and clock_reader.elapsed(0) roundtrips")
  void sandwichSketchWitPath() throws Exception {
    Path componentizedGuest = locateComponentizedGuestOrNull();
    Path sandwich = locateSandwichOrNull();
    assumeTrue(
        componentizedGuest != null,
        () ->
            "componentized wasmcm_runtime_guest blob missing. Build it in the "
                + "sibling wasm-cm checkout ('cargo build --release --target "
                + "wasm32-unknown-unknown -p wasmcm-runtime-guest && cargo test "
                + "--release -p wasmcm-runtime-guest --test componentize') and set "
                + "-D"
                + WASMCM_GUEST_COMPONENT_PROP
                + "=/absolute/path/to/wasmcm_runtime_guest.component.wasm to run this test.");
    assumeTrue(
        sandwich != null,
        () ->
            "sandwich prerequisites missing: sandwich composition (clock_reader+wasi_p2_clocks) "
                + "not built. Run 'just build-components' in the wasi-rs sibling checkout.");
    assumeTrue(wasmtimeAvailable(), "wasmtime4j native runtime not available on this platform");
    assumeTrue(
        WasmtimeCmEmbedderRuntime.WIT_NATIVE_WIRE_READY,
        () ->
            "WIT-native path SKIP. Task 51 landed the SPI-side wire; Task 59 landed the "
                + "LinkingContext-side wire — this test binds the 3 "
                + "`wasmos:host/embedder-callbacks@0.1.0` WitHostFunctions AND all 11 "
                + "`wasmos:host/transport@0.1.0` primitives (via JvmTransportPrimitives). "
                + "Task 62 (wasm-cm 873eafd + wasi-rs c905eb4) closed the "
                + "host-instantiate-with-imports inlined-strings gap; Task 64A + wasm-cm "
                + "Task 61B (ffc8b9c) wired host-create-host-func's trampoline back through "
                + "the guest's `wasmos:host/embedder-api@0.1.0#dispatch-host-callback` WIT "
                + "export. One embedder-side gap remains: wasmtime4j-provider's "
                + "`JniComponentInstanceImpl.invokeWit` deadlocks when called synchronously "
                + "from within a WitHostFunction body — the enclosing "
                + "nativeInvokeResourceMethod still owns the wasmtime Store. See "
                + "WasmtimeCmEmbedderRuntime's WIT_NATIVE_WIRE_READY javadoc for the full "
                + "gap analysis. Flip the flag once wasmtime4j-provider grows re-entrant "
                + "store dispatch.");

    byte[] guestBytes = Files.readAllBytes(componentizedGuest);
    byte[] sandwichBytes = Files.readAllBytes(sandwich);

    JvmHostPrimitives host = new JvmHostPrimitives();
    WasmcmFullSandwichTest.RoutingCallbacks callbacks =
        new WasmcmFullSandwichTest.RoutingCallbacks(host);

    // Load the componentized runtime-guest through wasmtime4j-provider. Build a
    // LinkingContext that binds:
    //   1. the three wasmos:host/embedder-callbacks@0.1.0 imports onto the routing
    //      EmbedderCallbacks via WitHostFunction thunks that translate
    //      ComponentVal <-> primitive / List<Byte> (host-call / now-monotonic-ns / read-random),
    //   2. all 11 wasmos:host/transport@0.1.0 imports the componentized runtime-guest asks
    //      for (host-compile / host-instantiate / ... / host-module-import-at) onto a fresh
    //      {@link JvmTransportPrimitives}, which routes them onto a WasmcmEndiveAdapter for
    //      real core-Wasm compile / instantiate / call semantics. Sibling to what
    //      WasmcmRuntimeGuestLoader's handler block does for the raw-extern lane.
    JvmTransportPrimitives transport = new JvmTransportPrimitives();
    try (Engine engine = new WasmtimeProvider().create(null);
        Component component = engine.loadComponent(guestBytes)) {
      DefaultLinkingContext.Builder linkingBuilder =
          DefaultLinkingContext.builder()
              .wasiContext(DefaultWasiContext.builder().build())
              .addWitHostFunction(
                  WasmtimeCmEmbedderRuntime.WIT_EMBEDDER_CALLBACKS_HOST_CALL,
                  hostCallBinding(callbacks))
              .addWitHostFunction(
                  WasmtimeCmEmbedderRuntime.WIT_EMBEDDER_CALLBACKS_NOW_MONOTONIC_NS,
                  nowMonotonicNsBinding(callbacks))
              .addWitHostFunction(
                  WasmtimeCmEmbedderRuntime.WIT_EMBEDDER_CALLBACKS_READ_RANDOM,
                  readRandomBinding(callbacks));
      transport.bindOn(linkingBuilder);
      DefaultLinkingContext linking = linkingBuilder.build();
      ComponentInstance runtimeGuest = component.instantiate(linking);
      // Task 64A: attach the componentized runtime-guest to the transport so
      // host-create-host-func can mint trampolines that route back through the
      // WIT-level dispatch-host-callback export (wasm-cm Task 61B, commit ffc8b9c).
      transport.attachRuntimeGuest(runtimeGuest);

      try (WasmosEmbedderConnector connector =
          WasmosEmbedderConnector.openViaComponent(runtimeGuest, callbacks)) {
        HostProvider primitivesProvider =
            connector.registerProvider("wasip2:host/primitives@0.1.0", 3);
        callbacks.bind(
            (int) primitivesProvider.handle(),
            new WasmcmFullSandwichTest.HostPrimitivesRouter(host));
        HostProvider pollProvider = connector.registerProvider("wasi:io/poll@0.2.3", 0);

        RuntimeInstance instance =
            connector.instantiate(
                sandwichBytes,
                Arrays.asList(
                    new ImportSatisfaction("wasip2:host/primitives@0.1.0", primitivesProvider),
                    new ImportSatisfaction("wasi:io/poll@0.2.3", pollProvider)));
        assertNotNull(instance, "connector.instantiate must return a live RuntimeInstance");

        byte[] argFrame = WasmcmFullSandwichTest.encodeSingleU64Frame(0L);
        WitResult<List<Byte>, ai.tegmentum.wasmos.embedder.generated.Error> callResult =
            instance.callExport("elapsed", WasmcmFullSandwichTest.listOfBytes(argFrame));
        assertTrue(
            callResult.isOk(),
            () ->
                "elapsed(0) failed: "
                    + (callResult.isErr()
                        ? callResult.unwrapErr().code() + " / " + callResult.unwrapErr().message()
                        : "no error"));
        long elapsed =
            WasmcmFullSandwichTest.decodeSingleU64Frame(
                WasmcmFullSandwichTest.bytesOf(callResult.unwrap()));
        assertTrue(elapsed > 0L, () -> "expected elapsed(0) > 0, got " + elapsed);
        assertTrue(
            callbacks.clockMonotonicCallCount() >= 1,
            () ->
                "expected at least one clock-monotonic-now-ns callback; got "
                    + callbacks.clockMonotonicCallCount());
      }
    }
  }

  // ---------------------------------------------------------------------
  // Embedder-callbacks WIT bindings.
  //
  // Each binding takes provider-native ComponentVal args (the wasmtime
  // provider's WitHostFunction contract). We unwrap the args to
  // primitives/List<Byte>, delegate to the EmbedderCallbacks impl, then
  // wrap the result back into ComponentVal[] matching the WIT return
  // type.
  //
  //     host-call: func(u32, u32, list<u8>) -> result<list<u8>, string>
  //     now-monotonic-ns: func() -> u64
  //     read-random: func(u32) -> list<u8>
  // ---------------------------------------------------------------------

  private static WitHostFunction hostCallBinding(EmbedderCallbacks callbacks) {
    ComponentValFactory f = ComponentValFactory.INSTANCE;
    return args -> {
      int providerHandle = (int) ((ComponentVal) args[0]).asU32();
      int funcIdx = (int) ((ComponentVal) args[1]).asU32();
      List<Byte> argBytes = componentValToByteList((ComponentVal) args[2]);
      WitResult<List<Byte>, String> r = callbacks.hostCall(providerHandle, funcIdx, argBytes);
      ComponentVal result;
      if (r.isOk()) {
        List<Byte> ok = r.unwrap();
        result = f.createOk(f.createListU8(byteListToArray(ok)));
      } else {
        result = f.createErr(f.createString(r.unwrapErr()));
      }
      return new Object[] {result};
    };
  }

  private static WitHostFunction nowMonotonicNsBinding(EmbedderCallbacks callbacks) {
    ComponentValFactory f = ComponentValFactory.INSTANCE;
    return args -> new Object[] {f.createU64(callbacks.nowMonotonicNs())};
  }

  private static WitHostFunction readRandomBinding(EmbedderCallbacks callbacks) {
    ComponentValFactory f = ComponentValFactory.INSTANCE;
    return args -> {
      int len = (int) ((ComponentVal) args[0]).asU32();
      List<Byte> bytes = callbacks.readRandom(len);
      return new Object[] {f.createListU8(byteListToArray(bytes))};
    };
  }

  private static List<Byte> componentValToByteList(ComponentVal val) {
    if (val.isList()) {
      // Prefer the zero-copy asByteArray path when the provider surfaces list<u8>
      // efficiently. Fall back to per-element asU8 for the generic list shape.
      try {
        byte[] bs = val.asByteArray();
        List<Byte> out = new ArrayList<>(bs.length);
        for (byte b : bs) {
          out.add(b);
        }
        return out;
      } catch (UnsupportedOperationException ignored) {
        // fall through
      }
      List<ComponentVal> elems = val.asList();
      List<Byte> out = new ArrayList<>(elems.size());
      for (ComponentVal e : elems) {
        out.add((byte) (e.asU8() & 0xFF));
      }
      return out;
    }
    throw new IllegalStateException("expected list<u8> ComponentVal; got " + val.getType());
  }

  private static byte[] byteListToArray(List<Byte> list) {
    if (list == null || list.isEmpty()) {
      return new byte[0];
    }
    byte[] out = new byte[list.size()];
    for (int i = 0; i < out.length; i++) {
      out[i] = list.get(i);
    }
    return out;
  }

  /** Suppress unused import lint on {@link IOException} — Files.readAllBytes convention. */
  @SuppressWarnings("unused")
  private static byte[] readAll(Path p) throws IOException {
    return Files.readAllBytes(p);
  }

  // ---------------------------------------------------------------------
  // Test doubles for the scaffold contract test — intentionally minimal.
  // ---------------------------------------------------------------------

  private static final class NoopCallbacks implements EmbedderCallbacks {
    @Override
    public WitResult<List<Byte>, String> hostCall(
        int providerHandle, int funcIdx, List<Byte> args) {
      return WitResult.ok(Collections.emptyList());
    }

    @Override
    public long nowMonotonicNs() {
      return 0L;
    }

    @Override
    public List<Byte> readRandom(int len) {
      return Collections.emptyList();
    }
  }

  /**
   * Bare-bones {@link ComponentInstance} stand-in so the scaffold contract test does not require a
   * live wasmtime4j on the classpath. All methods throw; the scaffold constructor never invokes
   * them.
   */
  private static final class StubComponentInstance implements ComponentInstance {

    @Override
    public Object invoke(String functionName, Object... args) {
      throw fail();
    }

    @Override
    public Object invokeWit(String functionName, Object... args) {
      throw fail();
    }

    @Override
    public ai.tegmentum.webassembly4j.api.WitCallableResource asCallableResource(Object resource) {
      throw fail();
    }

    @Override
    public boolean hasFunction(String name) {
      return false;
    }

    @Override
    public java.util.List<String> exportedFunctions() {
      return Collections.emptyList();
    }

    @Override
    public java.util.List<String> exportedInterfaces() {
      return Collections.emptyList();
    }

    @Override
    public boolean exportsInterface(String name) {
      return false;
    }

    @Override
    public java.util.Optional<ai.tegmentum.webassembly4j.api.Function> function(String name) {
      return java.util.Optional.empty();
    }

    @Override
    public java.util.Optional<ai.tegmentum.webassembly4j.api.Memory> memory(String name) {
      return java.util.Optional.empty();
    }

    @Override
    public java.util.Optional<ai.tegmentum.webassembly4j.api.Table> table(String name) {
      return java.util.Optional.empty();
    }

    @Override
    public java.util.Optional<ai.tegmentum.webassembly4j.api.Global> global(String name) {
      return java.util.Optional.empty();
    }

    @Override
    public void consumeFuel(long amount) {}

    @Override
    public long fuelConsumed() {
      return 0L;
    }

    @Override
    public <T> java.util.Optional<T> unwrap(Class<T> nativeType) {
      return java.util.Optional.empty();
    }

    private static UnsupportedOperationException fail() {
      return new UnsupportedOperationException("StubComponentInstance: test-only");
    }
  }
}
