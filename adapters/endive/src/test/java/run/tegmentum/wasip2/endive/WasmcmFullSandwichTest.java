package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import java.io.BufferedReader;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.List;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import org.junit.jupiter.api.Disabled;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;
import run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader;

/**
 * Full-sandwich end-to-end proof of the wasi-p2-rs + wasm-cm + webassembly4j thesis.
 *
 * <p>Path B (Task 22) landed the {@code wasmos:host/embedder@0.1.0} generated bindings ({@link
 * RuntimeInstance}, {@link HostProvider}, {@link EmbedderCallbacks}, {@link ImportSatisfaction})
 * and a hand-written {@link WasmosEmbedderConnector} that routes them onto wasm-cm's {@code
 * WasmcmRuntimeGuestLoader}. When every wall documented on {@link #sandwichSketch} closes, the
 * sandwich runs end to end:
 *
 * <pre>
 *   dist/sandwich.component.wasm    (clock_reader.component + wasi_p2_clocks.component,
 *                                    composed via `wac plug`)
 *        |
 *        | instantiated by wasmcm-runtime running INSIDE
 *        v
 *   target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm
 *        |
 *        | wasip2:host/primitives + wasi:io/poll imports satisfied
 *        | via HostProvider handles and routed through
 *        v
 *   EmbedderCallbacks.hostCall(providerHandle, funcIdx, args)
 *        |
 *        v
 *   JvmHostPrimitives.clockMonotonicNowNs()  ==>  System.nanoTime() delta
 * </pre>
 *
 * <p>The scalar payload — the u64 that leaves {@code JvmHostPrimitives} and lands back as {@code
 * clock_reader.elapsed(0)}'s return value — is the receipt that data crossed both component
 * boundaries and every marshalling seam in between.
 *
 * <h2>What lands in Task 22 vs. what remains</h2>
 *
 * <p>Task 22 lands the <em>JVM lane</em>: bindings + connector + a positive-assertion end-to-end
 * proof for the currently-supported runtime subset (see {@link #scalarComponentThroughConnector} —
 * a real components-model roundtrip through the same connector shape the sandwich test uses). The
 * sandwich itself is a <em>runtime</em> concern; three separate wasm-cm walls block it, all in the
 * frozen {@code wasm-cm/crates/} tree:
 *
 * <ol>
 *   <li><b>Wall 10a — composed sandwich: {@code Origin::Import} on instance space is
 *       unsupported.</b> {@code wac plug} composes clock_reader + wasi_p2_clocks into a single
 *       component whose outer instance-space entries have origin {@code Import} (each nested
 *       component-instance is projected back into the outer as an import). {@code
 *       resolve_instance_ordinal_to_nested_idx} only wires {@code Origin::Definition} today, so the
 *       composed component fails at instantiate-with-imports with {@code "instance-space ordinal #0
 *       has origin Import(0) — only Definition (via ComponentInstance::Instantiate) is wired at
 *       M7"}. See {@code wasm-cm/crates/wasmcm-runtime/src/lib.rs:4493-4499}.
 *   <li><b>Wall 10b — bare app + direct host-callback: canon-lower type-idx out of range when the
 *       imported interface {@code use}s a type from a sibling interface.</b> Loading {@code
 *       clock_reader.component.wasm} directly and satisfying the {@code
 *       wasi:clocks/monotonic-clock@0.2.3} import via a {@link HostProvider} fails at bind time
 *       with {@code "canon-lower target func 'now' in interface TypeIdx(0): local type-idx
 *       TypeIdx(2) out of range (interface has 2 local types)"}. The interface aliases {@code
 *       pollable} from {@code wasi:io/poll} into its local type space, but the {@code
 *       walk_interface_for_func_slot} pass only collects {@code InstanceTypeDecl::Type} entries
 *       into {@code local_types} — it skips {@code Alias} into the type space, so any func whose
 *       param/result-type resolves through the alias fails. See {@code
 *       wasm-cm/crates/wasmcm-runtime/src/lib.rs:2483-2519}.
 *   <li><b>Wall 10c — provider alone: per-func projection out of instance-typed exports is not
 *       wired.</b> {@code wasi_p2_clocks.component.wasm} instantiates cleanly (the
 *       endive4j-provider test proves that), and its exports enumerate as the interface names
 *       {@code wasi:clocks/monotonic-clock@0.2.3} and {@code wasi:clocks/wall-clock@0.2.3}. But
 *       there is no callable {@code #now} projection — {@code call_export_core} rejects
 *       instance-typed bindings with {@code "export 'X' is instance-typed (Wall 7b) — per-func
 *       projection out of an instance-typed binding is a separate wire; call the projected export
 *       on the underlying nested instance directly"}. See {@code
 *       wasm-cm/crates/wasmcm-runtime/src/lib.rs:3652-3658}.
 * </ol>
 *
 * <p>Any one of the three walls closing (composition support, alias-into-type-space collection, or
 * per-func projection out of instance exports) is enough to make the sandwich runnable — the
 * connector plumbing does not change.
 */
@DisplayName("wasmcm full sandwich (app -> wasm-cm guest -> wasi-p2 provider -> JvmHostPrimitives)")
final class WasmcmFullSandwichTest {

  public static final String WASMCM_HOME_PROP = "wasmcm.home";
  public static final String WASMCM_CLI_PROP = "wasmcm.cli";
  public static final String WASMCM_GUEST_PROP = "wasmcm.runtime.guest.wasm";

  /**
   * Classpath fallback for the {@code scalar-component.wasm} fixture used by the connector proof.
   */
  public static final String SCALAR_COMPONENT_RESOURCE = "scalar-component.wasm";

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

  private static byte[] locateScalarComponentOrNull() {
    // Look under the sibling wasm-cm checkout first (its test resource
    // directory is the source of truth), then fall back to a system
    // property override for hosts that ship the fixture separately.
    String override = System.getProperty("wasmcm.scalar.component");
    if (override != null && !override.isEmpty()) {
      Path p = Paths.get(override);
      if (Files.isRegularFile(p)) {
        try {
          return Files.readAllBytes(p);
        } catch (IOException e) {
          return null;
        }
      }
    }
    Path[] candidates = {
      wasmcmHome().resolve("adapters/endive/src/test/resources/" + SCALAR_COMPONENT_RESOURCE),
      Paths.get("../../../wasm-cm/adapters/endive/src/test/resources/" + SCALAR_COMPONENT_RESOURCE),
    };
    for (Path p : candidates) {
      if (Files.isRegularFile(p)) {
        try {
          return Files.readAllBytes(p);
        } catch (IOException e) {
          return null;
        }
      }
    }
    try (InputStream is =
        WasmcmFullSandwichTest.class
            .getClassLoader()
            .getResourceAsStream(SCALAR_COMPONENT_RESOURCE)) {
      if (is != null) {
        return is.readAllBytes();
      }
    } catch (IOException e) {
      // fall through
    }
    return null;
  }

  // ---------------------------------------------------------------------
  // The headline test — remains @Disabled per the runtime walls above.
  //
  // The body is fully compiling and code-current with the generated
  // bindings + connector, so it stays version-controlled next to the
  // wall list. When any of the three walls close, remove @Disabled and
  // the assertion path becomes the sandwich receipt.
  // ---------------------------------------------------------------------

  @Test
  @Disabled(
      "Sandwich cannot execute yet: three separate wasm-cm runtime walls remain — "
          + "(1) Origin::Import on instance space unsupported (composed sandwich path), "
          + "(2) canon-lower type-idx out of range on interface with `use`d type (bare-app path), "
          + "(3) per-func projection out of instance-typed exports not wired (provider-only path). "
          + "See class Javadoc for file:line pointers into wasm-cm/crates/wasmcm-runtime.")
  @DisplayName("clock_reader.elapsed(0) roundtrips through the full sandwich")
  void sandwichSketch() throws Exception {
    byte[] guestBytes = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
    Path app = locateAppComponentOrNull();
    Path provider = locateClocksProviderOrNull();
    assumeTrue(
        guestBytes != null && app != null && provider != null,
        () ->
            "sandwich prerequisites missing: guestBytes="
                + (guestBytes != null)
                + " app="
                + app
                + " provider="
                + provider);

    // The sandwich composes clock_reader + wasi_p2_clocks via `wac plug`,
    // then satisfies the two remaining imports of the composition (which
    // are the imports of the wasi_p2_clocks provider — wasip2:host/primitives
    // and wasi:io/poll) via HostProvider callbacks routed to JvmHostPrimitives.
    JvmHostPrimitives host = new JvmHostPrimitives();
    RoutingCallbacks callbacks = new RoutingCallbacks(host);

    try (WasmosEmbedderConnector connector = WasmosEmbedderConnector.open(guestBytes, callbacks)) {
      HostProvider primitivesProvider =
          connector.registerProvider("wasip2:host/primitives@0.1.0", 3);
      callbacks.bind((int) primitivesProvider.handle(), new HostPrimitivesRouter(host));

      HostProvider pollProvider = connector.registerProvider("wasi:io/poll@0.2.3", 0);

      Path composed = app.getParent().resolve("sandwich.component.wasm");
      byte[] componentBytes = Files.readAllBytes(composed);
      RuntimeInstance instance =
          connector.instantiate(
              componentBytes,
              Arrays.asList(
                  new ImportSatisfaction("wasip2:host/primitives@0.1.0", primitivesProvider),
                  new ImportSatisfaction("wasi:io/poll@0.2.3", pollProvider)));
      assertNotNull(instance, "connector.instantiate must return a live RuntimeInstance");

      byte[] argFrame = encodeSingleU64Frame(0L);
      WitResult<List<Byte>, ai.tegmentum.wasmos.embedder.generated.Error> callResult =
          instance.callExport("elapsed", listOfBytes(argFrame));
      assertTrue(
          callResult.isOk(),
          () ->
              "elapsed(0) failed: "
                  + (callResult.isErr()
                      ? callResult.unwrapErr().code() + " / " + callResult.unwrapErr().message()
                      : "no error"));
      long elapsed = decodeSingleU64Frame(bytesOf(callResult.unwrap()));
      assertTrue(elapsed > 0L, () -> "expected elapsed(0) > 0, got " + elapsed);
      assertTrue(
          callbacks.clockMonotonicCallCount() >= 1,
          () ->
              "expected at least one clock-monotonic-now-ns callback; got "
                  + callbacks.clockMonotonicCallCount());
    }
  }

  // ---------------------------------------------------------------------
  // Companion positive test: proves the JVM lane end-to-end for the
  // subset the runtime supports today. Instantiates the scalar-component
  // fixture through the same {@link WasmosEmbedderConnector} the
  // sandwich test uses, and calls its {@code add(u32, u32) -> u32}
  // export. Success here is the receipt that:
  //
  //   * webassembly4j-bindgen's generated wasmos:host/embedder surface
  //     compiles and links against the JVM lane's dependency graph,
  //   * {@link WasmosEmbedderConnector} correctly maps
  //     {@link RuntimeInstance#instantiate} / {@link RuntimeInstance#callExport}
  //     onto wasmcm-runtime-guest,
  //   * the wire-format encoding this test uses (which mirrors the codec
  //     wasm-cm's runtime guest speaks) roundtrips values cleanly.
  //
  // What it does NOT prove is host-callback routing — the scalar
  // fixture has no imports. The sandwich test above is the receipt
  // for that, and remains disabled per the wall list.
  // ---------------------------------------------------------------------

  @Test
  @DisplayName("connector: scalar-component add(u32, u32) roundtrips through generated bindings")
  void scalarComponentThroughConnector() throws Exception {
    byte[] guestBytes = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
    byte[] componentBytes = locateScalarComponentOrNull();
    assumeTrue(
        guestBytes != null && componentBytes != null,
        () ->
            "prereqs missing: guestBytes="
                + (guestBytes != null)
                + " scalarComponent="
                + (componentBytes != null)
                + " (build the wasm-cm sibling checkout so its test-classes ship the fixture)");

    JvmHostPrimitives host = new JvmHostPrimitives();
    RoutingCallbacks callbacks = new RoutingCallbacks(host);

    try (WasmosEmbedderConnector connector = WasmosEmbedderConnector.open(guestBytes, callbacks)) {
      RuntimeInstance instance = connector.instantiate(componentBytes, Collections.emptyList());
      assertNotNull(instance, "connector.instantiate must return a live RuntimeInstance");
      // add(2, 3) — two u32 args, one u32 result.
      byte[] argFrame = encodeTwoU32Frame(2, 3);
      WitResult<List<Byte>, ai.tegmentum.wasmos.embedder.generated.Error> r =
          instance.callExport("add", listOfBytes(argFrame));
      assertTrue(
          r.isOk(),
          () ->
              "add(2, 3) failed: "
                  + (r.isErr()
                      ? r.unwrapErr().code() + " / " + r.unwrapErr().message()
                      : "no error"));
      long sum = decodeSingleU32Frame(bytesOf(r.unwrap()));
      assertTrue(sum == 5L, () -> "add(2, 3) expected 5, got " + sum);
    }
  }

  // ---------------------------------------------------------------------
  // Fixture-shape companions kept for a still-buildable-signal after a
  // wac-less checkout. These don't run the sandwich; they just verify
  // the sibling artifacts have the expected imports/exports.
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
  // Callbacks routing.
  // ---------------------------------------------------------------------

  /**
   * Runtime-guest callback routing table. Each provider handle registers a per-provider {@link
   * ProviderRouter}; incoming host calls dispatch on {@code (providerHandle, funcIdx)}. {@code
   * nowMonotonicNs} / {@code readRandom} — the runtime-guest's own dependencies — are served
   * directly, mirroring what {@link JvmHostPrimitives} exposes.
   */
  static final class RoutingCallbacks implements EmbedderCallbacks {
    private final JvmHostPrimitives host;
    private final java.util.HashMap<Integer, ProviderRouter> byHandle = new java.util.HashMap<>();
    private final AtomicInteger clockMonotonicCallCount = new AtomicInteger(0);

    RoutingCallbacks(JvmHostPrimitives host) {
      this.host = host;
    }

    void bind(int providerHandle, ProviderRouter router) {
      byHandle.put(providerHandle, router);
    }

    int clockMonotonicCallCount() {
      return clockMonotonicCallCount.get();
    }

    @Override
    public WitResult<List<Byte>, String> hostCall(
        int providerHandle, int funcIdx, List<Byte> args) {
      ProviderRouter router = byHandle.get(providerHandle);
      if (router == null) {
        return WitResult.err("no ProviderRouter registered for providerHandle=" + providerHandle);
      }
      try {
        byte[] result = router.dispatch(funcIdx, bytesOf(args), clockMonotonicCallCount);
        return WitResult.ok(listOfBytes(result));
      } catch (RuntimeException e) {
        return WitResult.err(e.getClass().getSimpleName() + ": " + e.getMessage());
      }
    }

    @Override
    public long nowMonotonicNs() {
      return host.clockMonotonicNowNs();
    }

    @Override
    public List<Byte> readRandom(int len) {
      return listOfBytes(host.randomGetBytes(len));
    }
  }

  interface ProviderRouter {
    byte[] dispatch(int funcIdx, byte[] argFrame, AtomicInteger clockMonotonicCallCount);
  }

  /**
   * Dispatch table for {@code wasip2:host/primitives@0.1.0}. Slot indices match the WIT declaration
   * order:
   *
   * <pre>
   *   0 : clock-monotonic-now-ns    -> ()  -> u64
   *   1 : clock-wall-now-ns          -> ()  -> u64
   *   2 : clock-monotonic-resolution-ns -> ()  -> u64
   * </pre>
   */
  static final class HostPrimitivesRouter implements ProviderRouter {
    private final JvmHostPrimitives host;

    HostPrimitivesRouter(JvmHostPrimitives host) {
      this.host = host;
    }

    @Override
    public byte[] dispatch(int funcIdx, byte[] argFrame, AtomicInteger clockMonotonicCallCount) {
      switch (funcIdx) {
        case 0:
          clockMonotonicCallCount.incrementAndGet();
          return encodeSingleU64Frame(host.clockMonotonicNowNs());
        case 1:
          return encodeSingleU64Frame(host.clockWallNowNs());
        case 2:
          return encodeSingleU64Frame(host.clockMonotonicResolutionNs());
        default:
          throw new IllegalStateException("wasip2:host/primitives: no function at slot " + funcIdx);
      }
    }
  }

  // ---------------------------------------------------------------------
  // Wasmcm-codec helpers — the minimum encode/decode needed for the
  // scalar u32/u64 cases exercised here. Frame layout mirrors
  // wasmcm_runtime_guest::codec:
  //   frame  := [u32 total_bytes][u32 count][value*]
  //   value  := [u32 tag][payload]
  //   u32 tag = 6; u64 tag = 8. u32 payload = 4 bytes LE; u64 = 8 bytes LE.
  // ---------------------------------------------------------------------

  private static final int TAG_U32 = 6;
  private static final int TAG_U64 = 8;

  static byte[] encodeSingleU64Frame(long value) {
    // total = 4 (header) + 4 (count) + 4 (tag) + 8 (u64) = 20
    byte[] out = new byte[20];
    writeU32LE(out, 0, 20);
    writeU32LE(out, 4, 1);
    writeU32LE(out, 8, TAG_U64);
    writeI64LE(out, 12, value);
    return out;
  }

  static long decodeSingleU64Frame(byte[] frame) {
    if (frame == null || frame.length < 20) {
      throw new IllegalStateException(
          "expected a 20-byte single-u64 wasmcm frame, got " + (frame == null ? -1 : frame.length));
    }
    int total = readU32LE(frame, 0);
    int count = readU32LE(frame, 4);
    int tag = readU32LE(frame, 8);
    if (total < 20 || count != 1 || tag != TAG_U64) {
      throw new IllegalStateException(
          "malformed single-u64 frame: total=" + total + " count=" + count + " tag=" + tag);
    }
    return readI64LE(frame, 12);
  }

  static byte[] encodeTwoU32Frame(int a, int b) {
    // total = 4 (header) + 4 (count) + 2 * (4 tag + 4 u32) = 24
    byte[] out = new byte[24];
    writeU32LE(out, 0, 24);
    writeU32LE(out, 4, 2);
    writeU32LE(out, 8, TAG_U32);
    writeU32LE(out, 12, a);
    writeU32LE(out, 16, TAG_U32);
    writeU32LE(out, 20, b);
    return out;
  }

  static long decodeSingleU32Frame(byte[] frame) {
    if (frame == null || frame.length < 16) {
      throw new IllegalStateException(
          "expected a 16-byte single-u32 wasmcm frame, got " + (frame == null ? -1 : frame.length));
    }
    int total = readU32LE(frame, 0);
    int count = readU32LE(frame, 4);
    int tag = readU32LE(frame, 8);
    if (total < 16 || count != 1 || tag != TAG_U32) {
      throw new IllegalStateException(
          "malformed single-u32 frame: total=" + total + " count=" + count + " tag=" + tag);
    }
    return ((long) readU32LE(frame, 12)) & 0xFFFFFFFFL;
  }

  private static void writeU32LE(byte[] buf, int off, int v) {
    buf[off] = (byte) (v & 0xFF);
    buf[off + 1] = (byte) ((v >>> 8) & 0xFF);
    buf[off + 2] = (byte) ((v >>> 16) & 0xFF);
    buf[off + 3] = (byte) ((v >>> 24) & 0xFF);
  }

  private static void writeI64LE(byte[] buf, int off, long v) {
    for (int i = 0; i < 8; i++) {
      buf[off + i] = (byte) ((v >>> (i * 8)) & 0xFF);
    }
  }

  private static int readU32LE(byte[] buf, int off) {
    return (buf[off] & 0xFF)
        | ((buf[off + 1] & 0xFF) << 8)
        | ((buf[off + 2] & 0xFF) << 16)
        | ((buf[off + 3] & 0xFF) << 24);
  }

  private static long readI64LE(byte[] buf, int off) {
    long v = 0;
    for (int i = 0; i < 8; i++) {
      v |= (((long) (buf[off + i] & 0xFF)) << (i * 8));
    }
    return v;
  }

  static List<Byte> listOfBytes(byte[] bytes) {
    if (bytes == null || bytes.length == 0) {
      return Collections.emptyList();
    }
    List<Byte> out = new ArrayList<>(bytes.length);
    for (byte b : bytes) {
      out.add(b);
    }
    return out;
  }

  static byte[] bytesOf(List<Byte> list) {
    if (list == null || list.isEmpty()) {
      return new byte[0];
    }
    byte[] out = new byte[list.size()];
    for (int i = 0; i < out.length; i++) {
      out[i] = list.get(i);
    }
    return out;
  }

  // ---------------------------------------------------------------------
  // Local process runner. Avoids pulling in guava / commons-exec for a
  // two-line shell-out.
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
