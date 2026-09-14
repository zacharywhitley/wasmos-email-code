package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;
import run.tegmentum.wasip2.endive.wasmcm.ComponentValue;
import run.tegmentum.wasip2.endive.wasmcm.ResourceHandle;
import run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec;

/**
 * Direct exercise of {@link JvmComponentRuntime} without the wasmcm-runtime-guest in the loop.
 * Proves the Java-side resource-dispatch handling for {@code wasmcm:host/component-runtime@0.1.0} —
 * the handle table, wire-frame codec round-trip via {@link ProviderRouter}, and wasmtime4j
 * component compilation / export-name enumeration — all work independently of the connector's
 * runtime-guest driver.
 *
 * <p>Uses the on-disk {@code adapter-wasm-cm.component.wasm} artifact as the component fixture
 * (already validated by {@link WasmcmAdapterSmokeTest}). {@code assumeTrue}-skips when the dist
 * artifact is missing, matching the sibling smoke test's skip discipline.
 */
@DisplayName("JvmComponentRuntime resource-dispatch smoke (Java-side only, no runtime-guest)")
final class JvmComponentRuntimeTest {

  private static final String ADAPTER_WASM = "adapter-wasm-cm.component.wasm";

  @Test
  @DisplayName("compile + component-export-names round-trip through the ProviderRouter wire")
  void compileAndExportNamesRoundTrip() throws IOException {
    Path adapterWasm = WasmcmAdapterSmokeTest.locateDistFileOrNull(ADAPTER_WASM);
    assumeTrue(
        adapterWasm != null,
        () -> "dist/" + ADAPTER_WASM + " missing -- see WasmcmAdapterSmokeTest for the recipe");
    byte[] adapterBytes = Files.readAllBytes(adapterWasm);

    try (JvmComponentRuntime rt = new JvmComponentRuntime()) {
      ProviderRouter router = rt.router();
      assertEquals(4, router.slots().size(), "router must expose all four WIT slots");
      assertEquals(JvmComponentRuntime.INTERFACE, router.interfaceName());

      // Compile the adapter through slot 0. The call frame is a single arg —
      // list<u8> — carrying the whole component byte sequence.
      byte[] compileArgFrame =
          WasmcmCodec.encodeFrame(Collections.singletonList(bytesList(adapterBytes)));
      byte[] compileResultFrame =
          router.dispatch(JvmComponentRuntime.SLOT_COMPILE, compileArgFrame);
      List<ComponentValue> compileDecoded = WasmcmCodec.decodeFrame(compileResultFrame);
      assertEquals(1, compileDecoded.size());
      assertTrue(
          compileDecoded.get(0) instanceof ComponentValue.Result,
          () -> "compile returned " + compileDecoded.get(0).getClass().getSimpleName());
      ComponentValue.Result compileResult = (ComponentValue.Result) compileDecoded.get(0);
      assertTrue(
          compileResult.isOk(),
          () ->
              "compile failed: " + compileResult.payload().map(Object::toString).orElse("<none>"));
      ComponentValue okPayload =
          compileResult
              .payload()
              .orElseThrow(() -> new AssertionError("compile Ok arm missing own<component>"));
      assertTrue(
          okPayload instanceof ComponentValue.Own,
          () -> "compile Ok arm not own<T>: " + okPayload.getClass().getSimpleName());
      ResourceHandle componentHandle = ((ComponentValue.Own) okPayload).handle();
      assertNotNull(componentHandle);

      // Enumerate the compiled component's export names through slot 3.
      byte[] namesArgFrame =
          WasmcmCodec.encodeFrame(
              Collections.singletonList(ComponentValue.borrow(componentHandle)));
      byte[] namesResultFrame =
          router.dispatch(JvmComponentRuntime.SLOT_COMPONENT_EXPORT_NAMES, namesArgFrame);
      List<ComponentValue> namesDecoded = WasmcmCodec.decodeFrame(namesResultFrame);
      assertEquals(1, namesDecoded.size());
      assertTrue(
          namesDecoded.get(0) instanceof ComponentValue.ListVal,
          () -> "export-names not a list: " + namesDecoded.get(0).getClass().getSimpleName());
      List<String> names = new ArrayList<>();
      for (ComponentValue v : ((ComponentValue.ListVal) namesDecoded.get(0)).items()) {
        assertTrue(
            v instanceof ComponentValue.Str,
            () -> "export-names element not string: " + v.getClass().getSimpleName());
        names.add(((ComponentValue.Str) v).value());
      }
      // The componentized adapter-wasm-cm publishes at least the five
      // wasmos:runtime/* exports the harness cares about. wasmtime4j surfaces
      // top-level export items keyed by their WIT interface identifier, so a
      // simple "any of them present" check keeps the test resilient across
      // wasmtime4j versions.
      assertTrue(
          names.stream().anyMatch(n -> n.contains("wasmos:runtime/") || n.contains("timers")),
          () -> "no wasmos:runtime/* exports enumerated; got " + names);
    }
  }

  @Test
  @DisplayName("compile err arm on garbage bytes; instantiate err arm on unknown handle")
  void errorArmsExercised() {
    try (JvmComponentRuntime rt = new JvmComponentRuntime()) {
      ProviderRouter router = rt.router();

      // Garbage bytes -> compile returns Err(error).
      byte[] garbage = new byte[] {0x11, 0x22, 0x33, 0x44};
      byte[] argFrame = WasmcmCodec.encodeFrame(Collections.singletonList(bytesList(garbage)));
      List<ComponentValue> decoded =
          WasmcmCodec.decodeFrame(router.dispatch(JvmComponentRuntime.SLOT_COMPILE, argFrame));
      assertTrue(decoded.get(0) instanceof ComponentValue.Result, "expected Result");
      assertTrue(
          ((ComponentValue.Result) decoded.get(0)).isErr(), "garbage bytes must return Err arm");

      // Unknown handle -> instantiate returns Err(invalid-handle).
      byte[] instantiateArgFrame =
          WasmcmCodec.encodeFrame(
              java.util.Arrays.asList(
                  ComponentValue.borrow(new ResourceHandle(0xdeadbeef)),
                  ComponentValue.list(Collections.emptyList())));
      List<ComponentValue> instDecoded =
          WasmcmCodec.decodeFrame(
              router.dispatch(JvmComponentRuntime.SLOT_INSTANTIATE, instantiateArgFrame));
      assertTrue(instDecoded.get(0) instanceof ComponentValue.Result);
      ComponentValue.Result r = (ComponentValue.Result) instDecoded.get(0);
      assertTrue(r.isErr(), "unknown handle must return Err arm");
      ComponentValue errPayload =
          r.payload().orElseThrow(() -> new AssertionError("Err arm missing payload"));
      assertTrue(
          errPayload instanceof ComponentValue.Variant,
          () -> "error payload not a variant: " + errPayload.getClass().getSimpleName());
      assertEquals("invalid-handle", ((ComponentValue.Variant) errPayload).caseName());
    }
  }

  private static ComponentValue bytesList(byte[] bytes) {
    List<ComponentValue> items = new java.util.ArrayList<>(bytes.length);
    for (byte b : bytes) {
      items.add(ComponentValue.u8(b & 0xFF));
    }
    return ComponentValue.list(items);
  }

  // Silence unused-import warnings on javac -Werror when the test suite trims imports.
  @SuppressWarnings("unused")
  private static void referenceMap(Map<Integer, Integer> ignored) {}
}
