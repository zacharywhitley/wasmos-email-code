package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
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
 *
 * <h2>Preparation-landing status</h2>
 *
 * <p>Task 37 (env-mapping fix in {@code ~/git/wasm-cm/crates/wasmcm-runtime-guest/}) must have
 * landed for the componentized blob to exist. Until then, the live-invocation test skips
 * (assumption-fails on the missing {@code dist/wasmcm_runtime_guest.component.wasm}) rather than
 * being marked green under false pretences. A companion contract test asserts the scaffold's
 * fail-fast behaviour is what's shipping today.
 *
 * <p>When Task 37 lands, both codepath tests should run positively and the scaffold guard in {@link
 * WasmtimeCmEmbedderRuntime#WIT_NATIVE_WIRE_READY} flips to true — that same edit lets this class'
 * {@code sandwichSketchWitPath} body exercise the actual wire.
 */
@DisplayName("wasmcm full sandwich (WIT-native path — ADR-008)")
final class WasmcmFullSandwichWitPathTest {

  /** System-property override for the componentized runtime-guest blob. */
  static final String WASMCM_GUEST_COMPONENT_PROP = "wasmcm.runtime.guest.component.wasm";

  /** Fallback filesystem paths tried when the system property is unset. */
  private static final String[] FALLBACK_COMPONENT_PATHS = {
    "../../../wasm-cm/dist/wasmcm_runtime_guest.component.wasm",
    // Sibling checkout override — useful when the local dev loop rebuilds
    // wasm-cm frequently and wants the freshest artifact.
    System.getProperty("user.home", "") + "/git/wasm-cm/dist/wasmcm_runtime_guest.component.wasm",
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

  // ---------------------------------------------------------------------
  // Contract test — enforces the "no fake success" posture at scaffold
  // stage. Passes regardless of whether Task 37 has landed.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("scaffold refuses construction until Task 37 lands (no silent partial behaviour)")
  void scaffoldRefusesConstructionUntilWireReady() {
    // A no-op EmbedderCallbacks + a null ComponentInstance is enough to
    // exercise the constructor's argument checks and the wire-ready gate.
    // Once WIT_NATIVE_WIRE_READY flips (Task 37 follow-on), this test
    // reads as "construction succeeds," and this assertion needs a
    // matching update — deliberately keeping the two paths obvious.
    if (WasmtimeCmEmbedderRuntime.WIT_NATIVE_WIRE_READY) {
      // Post-Task-37: constructor accepts a real ComponentInstance.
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
  // available. Skips otherwise. When Task 37 lands and the blob is on
  // disk, this test should PASS and stay a load-bearing regression
  // alongside WasmcmFullSandwichTest#sandwichSketch (raw-extern path).
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("componentized runtime-guest instantiates and clock_reader.elapsed(0) roundtrips")
  void sandwichSketchWitPath() throws Exception {
    Path componentizedGuest = locateComponentizedGuestOrNull();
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
        WasmtimeCmEmbedderRuntime.WIT_NATIVE_WIRE_READY,
        () ->
            "WIT-native SPI wire deferred to a standalone task. ADR-010 Phase 2 "
                + "landed CM-native transport shape (`wasmos:host/transport@0.1.0`) "
                + "AND the raw-extern JVM lane migrated to bind it (Phase 2C — "
                + "see WasmcmFullSandwichTest#sandwichSketch, which is green). "
                + "This WIT-native path additionally needs (1) wasmtime4j-provider "
                + "on the runtime classpath (currently <optional>true</optional> in "
                + "adapters/endive/pom.xml), and (2) typed WitValue marshalling in "
                + "WasmtimeCmEmbedderRuntime's five SPI methods for the "
                + "ImportSatisfaction record and Error variant. Flip "
                + "WasmtimeCmEmbedderRuntime.WIT_NATIVE_WIRE_READY = true when both "
                + "land.");

    // ------- WIRE (deferred, post-Phase-2C follow-on) -------
    // 1. Load componentizedGuest via wasmtime4j-provider (or any webassembly4j
    //    Engine with native CM support).
    // 2. Build LinkingContext binding the three
    //    wasmos:host/embedder-callbacks@0.1.0 imports onto the supplied
    //    EmbedderCallbacks (paths on WasmtimeCmEmbedderRuntime).
    // 3. Instantiate → ComponentInstance runtimeGuest.
    // 4. try (WasmosEmbedderConnector c =
    //         WasmosEmbedderConnector.openViaComponent(runtimeGuest, callbacks)) {
    //        // mirror WasmcmFullSandwichTest#sandwichSketch:
    //        // registerProvider / instantiate composed / callExport("elapsed", ...)
    //    }
    // 5. Assert elapsed > 0 + callback count ≥ 1.
    //
    // Kept explicit here rather than fake-succeeded so the day the wire
    // lands, this method has the exact spec to build against — no risk
    // of a "sandwich looked green all along" oversight.
    throw new AssertionError(
        "WIT-native wire body pending — see this method's TODO block for the exact steps.");
  }

  // ---------------------------------------------------------------------
  // Test doubles kept intentionally minimal — scaffold contract test only.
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
   * Bare-bones {@link ai.tegmentum.webassembly4j.api.ComponentInstance} stand-in so the scaffold
   * contract test does not require a live wasmtime4j on the classpath. All methods throw; the
   * scaffold constructor never invokes them.
   */
  private static final class StubComponentInstance
      implements ai.tegmentum.webassembly4j.api.ComponentInstance {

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

  /** Suppress unused import lint on {@link IOException} — Files.readAllBytes convention. */
  @SuppressWarnings("unused")
  private static byte[] readAll(Path p) throws IOException {
    return Files.readAllBytes(p);
  }
}
