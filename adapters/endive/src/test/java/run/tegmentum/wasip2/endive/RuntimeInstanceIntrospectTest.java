package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Arrays;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;
import run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader;

/**
 * Receipt for the {@code TODO(bindgen 2.x)} follow-on that wired per-instance {@code introspect}
 * through the runtime-guest.
 *
 * <p>Instantiates the sandwich component through the same {@link WasmosEmbedderConnector} the
 * {@link WasmcmFullSandwichTest} uses, then asks the returned {@link RuntimeInstance} for its JSON
 * WIT manifest via {@link RuntimeInstance#introspect()}. Success proves:
 *
 * <ul>
 *   <li>the runtime-guest blob shipped from wasm-cm now publishes {@code
 *       wasmcm_instance_introspect} — the extra symbol lookup in {@code WasmcmRuntimeGuestLoader}'s
 *       ctor found the export;
 *   <li>{@link WasmcmEmbedderRuntime#runtimeInstanceIntrospect(long)} replaced its bindgen-2.x-era
 *       {@code UnsupportedOperationException} stub with a real call into the loader; and
 *   <li>the JSON body the guest emits (via {@code wasmcm_tools_core::component_json::emit_json})
 *       makes it across the guest→host boundary without truncation and parses on the Java side as
 *       UTF-8.
 * </ul>
 *
 * <p>The assertion is deliberately schema-shallow: any real component emits at least a non-empty
 * {@code "world"}/{@code "package"}/{@code "imports"}/{@code "exports"} shape, so a length +
 * substring check on those field names is enough to prove the guest wired the output back to the
 * caller. Full-shape parity is asserted upstream in {@code wasmcm-tools-guest}'s test suite against
 * the same fixture; there is no reason to duplicate it here.
 */
@DisplayName("RuntimeInstance.introspect() surfaces the guest-emitted JSON manifest")
final class RuntimeInstanceIntrospectTest {

  @Test
  @DisplayName("sandwich instance.introspect() returns a non-empty JSON manifest")
  void sandwichIntrospect() throws Exception {
    byte[] guestBytes = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
    Path app = locate("clock_reader.component.wasm");
    Path provider = locate("wasi_p2_clocks.component.wasm");
    assumeTrue(
        guestBytes != null && app != null && provider != null,
        () ->
            "introspect prereqs missing: guestBytes="
                + (guestBytes != null)
                + " app="
                + app
                + " provider="
                + provider
                + " (build the runtime-guest blob and the sandwich fixtures first)");

    JvmHostPrimitives host = new JvmHostPrimitives();
    WasmcmFullSandwichTest.RoutingCallbacks callbacks =
        new WasmcmFullSandwichTest.RoutingCallbacks(host);

    try (WasmosEmbedderConnector connector = WasmosEmbedderConnector.open(guestBytes, callbacks)) {
      HostProvider primitivesProvider =
          connector.registerProvider("wasip2:host/primitives@0.1.0", 3);
      callbacks.bind(
          (int) primitivesProvider.handle(), new WasmcmFullSandwichTest.HostPrimitivesRouter(host));
      HostProvider pollProvider = connector.registerProvider("wasi:io/poll@0.2.6", 0);

      Path composed = app.getParent().resolve("sandwich.component.wasm");
      byte[] componentBytes = Files.readAllBytes(composed);
      RuntimeInstance instance =
          connector.instantiate(
              componentBytes,
              Arrays.asList(
                  new ImportSatisfaction("wasip2:host/primitives@0.1.0", primitivesProvider),
                  new ImportSatisfaction("wasi:io/poll@0.2.6", pollProvider)));
      assertNotNull(instance, "connector.instantiate must return a live RuntimeInstance");

      String json = instance.introspect();
      assertNotNull(json, "introspect() must not return null");
      assertTrue(
          json.length() > 32,
          () -> "expected a non-trivial JSON manifest, got " + json.length() + " bytes: " + json);
      // Shape-shallow check — see class Javadoc.
      assertTrue(json.contains("\"imports\""), () -> "manifest missing \"imports\" key: " + json);
      assertTrue(json.contains("\"exports\""), () -> "manifest missing \"exports\" key: " + json);
      assertTrue(json.contains("\"world\""), () -> "manifest missing \"world\" key: " + json);
    }
  }

  /** Same relative-lookup discipline {@link WasmcmFullSandwichTest} uses. */
  private static Path locate(String basename) {
    Path[] candidates = {
      Path.of("../../dist", basename), Path.of("dist", basename),
    };
    for (Path p : candidates) {
      if (Files.isRegularFile(p)) {
        return p;
      }
    }
    return null;
  }
}
