package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.List;
import java.util.concurrent.TimeUnit;
import org.junit.jupiter.api.Disabled;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;

/**
 * Full-sandwich end-to-end proof of the wasi-p2-rs + wasm-cm thesis.
 *
 * <p>Target execution path once every wall in the TODOs below has come down:
 *
 * <pre>
 *   dist/clock_reader.component.wasm     (app component: imports
 *                                          wasi:clocks/monotonic-clock)
 *        |
 *        | instantiated by wasmcm-runtime running INSIDE
 *        v
 *   target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm
 *        | (the portable wasm-cm runtime, driven from Java through
 *        |  wasm-cm's WasmcmRuntimeGuestLoader on top of Endive)
 *        v
 *   dist/wasi_p2_clocks.component.wasm    (capability provider: imports
 *                                          wasip2:host/primitives, exports
 *                                          wasi:clocks/monotonic-clock)
 *        |
 *        | wasip2:host/primitives import ==> wasi-p2-rs
 *        |    WasiP2EndiveShim binds wasip2_host.* core-Wasm imports to
 *        v
 *   JvmHostPrimitives.clockMonotonicNowNs()  ==>  System.nanoTime()
 * </pre>
 *
 * The scalar payload — the u64 that leaves {@code JvmHostPrimitives} and lands back as {@code
 * clock_reader.elapsed(0)}'s return value — is the receipt that data crossed both component
 * boundaries and every marshalling seam in between.
 *
 * <h2>Why this test is disabled</h2>
 *
 * <p>The sandwich cannot execute today. Three walls block it, listed from lowest-level to highest
 * so a follow-on can fix them in order:
 *
 * <ol>
 *   <li><b>Guest ABI does not expose an "instantiate with satisfying instances" entry point.</b>
 *       The current guest export {@code wasmcm_instantiate_v2(component_handle, out_err_ptr)}
 *       always calls {@code Runtime::instantiate} with an empty imports map. Any component that
 *       declares component-level imports lands as {@code RuntimeError::UnsatisfiedImport}. The
 *       runtime crate (see wasm-cm/crates/wasmcm-runtime/src/lib.rs:337) has the {@code
 *       Runtime::instantiate_with_imports(component, BTreeMap&lt;String, ImportedInstance&gt;)}
 *       shape, but it is not plumbed through the guest's C ABI. What has to land: {@code
 *       wasmcm_instantiate_with_imports_v2(component_handle, imports_frame_ptr, imports_frame_len,
 *       out_err_ptr)} where the imports frame is {@code [u32 count] { u32 name_ptr, u32 name_len,
 *       u32 provider_instance_handle } * count}.
 *   <li><b>Runtime does not wire cross-component invocation.</b> Even once (1) exists, the
 *       runtime's own doc-comment on {@code instantiate_with_imports} calls out that
 *       "cross-component *invocation* (guest code calling through a component-level func import) is
 *       still gated behind the dispatcher-callback wiring the host engine surface does not yet
 *       expose". Any canon lower entry (which is what a component-level func import compiles down
 *       to in the app-side wasi:clocks/monotonic-clock binding) lands as {@code
 *       RuntimeError::Unsupported} at bind time. What has to land: the FuncBinding::callback_id
 *       path in wasmcm-host-api, plus the corresponding lift/lower composition glue in
 *       wasmcm-runtime (M9 territory — deferred, per the milestone inventory).
 *   <li><b>wasi_p2_clocks.component.wasm imports wasip2:host/primitives at the component level.</b>
 *       A wit-bindgen-generated component lifts its own imports; those imports still need to be
 *       satisfied by *someone*. In the JVM sandwich the only party that can satisfy them is {@link
 *       JvmHostPrimitives}, which today only hooks up when the provider .wasm is loaded through
 *       {@link WasiP2EndiveShim} as a bare core module (which is how {@link WasiP2ClocksSmokeTest}
 *       works — it uses the {@code wasi_p2_clocks} core cdylib, not the componentized {@code
 *       wasi_p2_clocks.component.wasm}). What has to land: a way for wasmcm-runtime to accept a
 *       caller-supplied "host-primitives instance" (either a bag-of-native-funcs component-instance
 *       the runtime satisfies from a Java lambda table, or a fresh wasi-p2-common-host component
 *       whose {@code wasip2:host/primitives} exports are backed by JvmHostPrimitives).
 * </ol>
 *
 * <p>Additionally, this test intentionally does not add a compile-time dependency on {@code
 * run.tegmentum.wasmcm:wasmcm-endive-adapter} — the sibling project is not installed in the local
 * Maven repo on a fresh checkout, and pinning it via {@code mvn install}-side coupling would
 * surprise contributors. Once the three walls above are down, the pom.xml gains that dependency and
 * the reflection scaffolding in {@link #sandwichSketch} is replaced with a direct call into {@code
 * WasmcmRuntimeGuestLoader}.
 */
@DisplayName("wasmcm full sandwich (app -> wasm-cm guest -> wasi-p2 provider -> JvmHostPrimitives)")
final class WasmcmFullSandwichTest {

  /**
   * System property naming a directory where the wasm-cm project's build outputs live. When set,
   * the test will look for {@code
   * $dir/target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm} and {@code
   * $dir/target/release/wasmcm}. Defaults to {@code ../wasm-cm} (the sibling clone in the common
   * developer layout).
   */
  public static final String WASMCM_HOME_PROP = "wasmcm.home";

  /** Alternate override for the wasmcm CLI binary specifically. */
  public static final String WASMCM_CLI_PROP = "wasmcm.cli";

  /** Alternate override for the wasmcm_runtime_guest.wasm blob specifically. */
  public static final String WASMCM_GUEST_PROP = "wasmcm.runtime.guest.wasm";

  private static Path wasmcmHome() {
    String dir = System.getProperty(WASMCM_HOME_PROP);
    return Paths.get(dir == null || dir.isEmpty() ? "../../../wasm-cm" : dir);
  }

  private static Path locateCliOrNull() {
    String override = System.getProperty(WASMCM_CLI_PROP);
    if (override != null && !override.isEmpty()) {
      Path p = Paths.get(override);
      return Files.isRegularFile(p) ? p : null;
    }
    Path guess = wasmcmHome().resolve("target/release/wasmcm");
    return Files.isRegularFile(guess) ? guess : null;
  }

  private static Path locateGuestBlobOrNull() {
    String override = System.getProperty(WASMCM_GUEST_PROP);
    if (override != null && !override.isEmpty()) {
      Path p = Paths.get(override);
      return Files.isRegularFile(p) ? p : null;
    }
    Path guess =
        wasmcmHome().resolve("target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm");
    return Files.isRegularFile(guess) ? guess : null;
  }

  private static Path locateAppComponentOrNull() {
    // Reuses the same search order as WasiP2EndiveShim#locateWasmOrNull.
    byte[] bytes = WasiP2EndiveShim.locateWasmOrNull("clock_reader");
    if (bytes == null) {
      return null;
    }
    // The above returns bytes; also spot-check that the disk copy exists
    // under the standard dist dir so downstream shell-outs to wasmcm CLI
    // have a Path to hand it.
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

  private static Path locateClocksProviderOrNull() {
    Path[] candidates = {
      Paths.get("../../dist/wasi_p2_clocks.component.wasm"),
      Paths.get("dist/wasi_p2_clocks.component.wasm"),
    };
    for (Path p : candidates) {
      if (Files.isRegularFile(p)) {
        return p;
      }
    }
    return null;
  }

  // ---------------------------------------------------------------------
  // The disabled headline test.
  //
  // Kept as a compiling sketch so the shape of the eventual invocation
  // is version-controlled next to the disable reason. When the three
  // TODO walls in the class doc come down, remove @Disabled and swap
  // the reflection scaffolding for a direct WasmcmRuntimeGuestLoader
  // usage.
  // ---------------------------------------------------------------------

  @Test
  @Disabled(
      "Sandwich cannot execute yet: (1) guest ABI has no wasmcm_instantiate_with_imports_v2, "
          + "(2) wasmcm-runtime does not wire cross-component invocation (M9 deferred), "
          + "(3) wasmcm-runtime cannot route a component-level wasip2:host/primitives import "
          + "through to JvmHostPrimitives. See the class-level Javadoc for the exact APIs "
          + "each wall requires.")
  @DisplayName("clock_reader.elapsed(0) roundtrips through the full sandwich")
  void sandwichSketch() throws Exception {
    Path cli = locateCliOrNull();
    Path guest = locateGuestBlobOrNull();
    Path app = locateAppComponentOrNull();
    Path provider = locateClocksProviderOrNull();
    assumeTrue(
        cli != null && guest != null && app != null && provider != null,
        () ->
            "sandwich prerequisites missing: cli="
                + cli
                + " guest="
                + guest
                + " app="
                + app
                + " provider="
                + provider);

    // Sketch: the eventual body (pseudocode below since
    // WasmcmRuntimeGuestLoader is not yet a compile-time dependency).
    //
    //   HostPrimitives spy = new SpyingHost(new JvmHostPrimitives());
    //   WasiP2EndiveShim providerShim = WasiP2EndiveShim.load(
    //           Files.readAllBytes(providerCore()), spy);
    //   // Actually we don't want the *core* provider here — that's what
    //   // WasiP2ClocksSmokeTest exercises. We want the *component*
    //   // provider running inside wasmcm-runtime-guest so its exports are
    //   // proper wasi:clocks/monotonic-clock canon lifts, which is what
    //   // the app component's canon lower targets.
    //
    //   byte[] guestBytes = Files.readAllBytes(guest);
    //   WasmcmRuntimeGuestLoader loader = new WasmcmRuntimeGuestLoader(guestBytes);
    //   long providerComp = loader.parseComponent(Files.readAllBytes(provider));
    //   long providerInst = loader.instantiate(providerComp); // FAILS today —
    //       // provider component imports wasip2:host/primitives and
    //       // wasmcm-runtime has no way to satisfy that from Java.
    //
    //   long appComp = loader.parseComponent(Files.readAllBytes(app));
    //   long appInst = loader.instantiateWithImports(              // API missing
    //       appComp,
    //       Map.of("wasi:clocks/monotonic-clock@0.2.3", providerInst));
    //
    //   byte[] resultFrame = loader.callExport(appInst, "elapsed",
    //           encodeU64Arg(0L));
    //   long elapsedNs = decodeU64Result(resultFrame);
    //   assertTrue(elapsedNs > 0);
    //   assertTrue(spy.clockMonotonicNowCount() >= 1);

    // Until the walls are down, we intentionally do nothing here — the
    // @Disabled marker is what protects `mvn test` from a bogus green.
  }

  // ---------------------------------------------------------------------
  // Companion smoke: kept enabled so a working (or half-working) toolchain
  // still gets a signal on every `mvn test`. This does NOT prove the
  // sandwich runs — it proves the fixture components exist and are shaped
  // correctly, so the ONLY thing missing is the runtime-side plumbing
  // enumerated in the disabled-test's Javadoc.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName(
      "fixture is buildable: clock_reader.component.wasm imports wasi:clocks/monotonic-clock")
  void appComponentShape() throws Exception {
    Path cli = locateCliOrNull();
    Path app = locateAppComponentOrNull();
    assumeTrue(
        cli != null,
        "wasmcm CLI not built -- run 'cargo build --release -p wasmcm-cli' in the wasm-cm "
            + "sibling checkout, or set -D"
            + WASMCM_CLI_PROP
            + "=/absolute/path/to/wasmcm");
    assumeTrue(
        app != null,
        "clock_reader.component.wasm not built -- run 'just build-app-components' or "
            + "'cargo build -p clock-reader --target wasm32-unknown-unknown --release && "
            + "wasm-tools component new target/wasm32-unknown-unknown/release/clock_reader.wasm "
            + "-o dist/clock_reader.component.wasm'");

    List<String> lines = runProcess(cli.toString(), "inspect", app.toString());
    String joined = String.join("\n", lines);
    assertTrue(
        joined.contains("wasi:clocks/monotonic-clock"),
        () ->
            "expected wasi:clocks/monotonic-clock to appear in the app component's import list; "
                + "got:\n"
                + joined);
    assertTrue(
        joined.contains("elapsed"),
        () -> "expected 'elapsed' to appear in the app component's export list; got:\n" + joined);
  }

  @Test
  @DisplayName(
      "fixture is buildable: wasi_p2_clocks.component.wasm exports wasi:clocks/monotonic-clock")
  void providerComponentShape() throws Exception {
    Path cli = locateCliOrNull();
    Path provider = locateClocksProviderOrNull();
    assumeTrue(cli != null, "wasmcm CLI not built -- see appComponentShape for the recipe");
    assumeTrue(
        provider != null,
        "wasi_p2_clocks.component.wasm not built -- run 'just build-components' in the "
            + "wasi-p2-rs checkout");

    List<String> lines = runProcess(cli.toString(), "inspect", provider.toString());
    String joined = String.join("\n", lines);
    assertTrue(
        joined.contains("wasi:clocks/monotonic-clock"),
        () -> "expected wasi:clocks/monotonic-clock in provider's export list; got:\n" + joined);
  }

  // ---------------------------------------------------------------------
  // Tiny local process runner. Avoids pulling in Guava / commons-exec
  // just for a two-line shell-out.
  // ---------------------------------------------------------------------

  private static List<String> runProcess(String... argv) throws IOException, InterruptedException {
    ProcessBuilder pb = new ProcessBuilder(argv);
    pb.redirectErrorStream(true);
    Process p = pb.start();
    List<String> out = new ArrayList<>();
    try (BufferedReader r =
        new BufferedReader(new InputStreamReader(p.getInputStream(), StandardCharsets.UTF_8))) {
      String line;
      while ((line = r.readLine()) != null) {
        out.add(line);
      }
    }
    if (!p.waitFor(30, TimeUnit.SECONDS)) {
      p.destroyForcibly();
      throw new IOException("timed out: " + String.join(" ", argv));
    }
    if (p.exitValue() != 0) {
      throw new IOException(
          "non-zero exit ("
              + p.exitValue()
              + ") from "
              + String.join(" ", argv)
              + "\n---output---\n"
              + String.join("\n", out));
    }
    return out;
  }
}
