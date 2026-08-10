package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import ai.tegmentum.webassembly4j.provider.wasmtime.WasmtimeProvider;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.Arrays;
import java.util.List;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;

/**
 * ADR-011 native-CM pass-through sandwich (companion to {@link WasmcmFullSandwichTest}).
 *
 * <p>{@link WasmcmFullSandwichTest#sandwichSketch} exercises the portable-CM lane (Endive core-Wasm
 * engine + raw-extern {@link run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader} driving {@code
 * wasmcm_runtime_guest.wasm}). This class exercises the alternate ADR-011 pass-through lane: {@code
 * wasmtime4j-provider}'s native Component Model consumed directly, with no runtime-guest
 * involvement, via {@link WasmtimeCmEmbedderRuntime}.
 *
 * <p>Both lanes must stay covered so the two-lane split of ADR-011 §Decision is enforceable —
 * landing the pass-through must not silently regress the portable-CM path, and vice versa.
 *
 * <p>Task-70-parity receipt: the sandwich passes end-to-end with {@code elapsed > 0 &&
 * clock_monotonic_calls >= 1}, matching {@code hosts/rust-cm}'s Rust pass-through outcome.
 */
@DisplayName("wasmcm full sandwich (ADR-011 native-CM pass-through)")
final class WasmcmFullSandwichWitPathTest {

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
  // Live sandwich — pass-through against wasmtime4j-provider's native CM.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("sandwich.component clock_reader.elapsed(0) roundtrips via ADR-011 pass-through")
  void sandwichSketchWitPath() throws Exception {
    Path sandwich = locateSandwichOrNull();
    assumeTrue(
        sandwich != null,
        () ->
            "sandwich prerequisites missing: sandwich composition (clock_reader+wasi_p2_clocks) "
                + "not built. Run 'just build-components' in the wasi-rs sibling checkout.");
    assumeTrue(wasmtimeAvailable(), "wasmtime4j native runtime not available on this platform");
    assumeTrue(
        WasmtimeCmEmbedderRuntime.WIT_NATIVE_WIRE_READY,
        () ->
            "WIT_NATIVE_WIRE_READY = false. The rewrite is incomplete or a regression is "
                + "in play; see WasmtimeCmEmbedderRuntime for details.");

    byte[] sandwichBytes = Files.readAllBytes(sandwich);

    JvmHostPrimitives host = new JvmHostPrimitives();
    WasmcmFullSandwichTest.RoutingCallbacks callbacks =
        new WasmcmFullSandwichTest.RoutingCallbacks(host);

    try (WasmosEmbedderConnector connector =
        WasmosEmbedderConnector.openNativeCmPassThrough(callbacks)) {
      HostProvider primitivesProvider =
          connector.registerProvider("wasip2:host/primitives@0.1.0", 3);
      callbacks.bind(
          (int) primitivesProvider.handle(), new WasmcmFullSandwichTest.HostPrimitivesRouter(host));
      HostProvider pollProvider = connector.registerProvider("wasi:io/poll@0.2.6", 0);

      RuntimeInstance instance =
          connector.instantiate(
              sandwichBytes,
              Arrays.asList(
                  new ImportSatisfaction("wasip2:host/primitives@0.1.0", primitivesProvider),
                  new ImportSatisfaction("wasi:io/poll@0.2.6", pollProvider)));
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
