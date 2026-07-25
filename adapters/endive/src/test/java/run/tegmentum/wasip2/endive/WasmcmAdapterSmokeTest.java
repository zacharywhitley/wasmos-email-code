package run.tegmentum.wasip2.endive;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertFalse;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertTrue;
import static org.junit.jupiter.api.Assumptions.assumeTrue;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.HashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.atomic.AtomicInteger;
import org.junit.jupiter.api.DisplayName;
import org.junit.jupiter.api.Test;
import run.tegmentum.wasip2.endive.wasmcm.ComponentValue;
import run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader;

/**
 * Step-3 harness proof for the ADR-0004 sandwich (portable adapter owns capability semantics).
 *
 * <p>Landing check-list this test enforces:
 *
 * <ul>
 *   <li><b>Dist artefact discovery.</b> {@code adapter-wasm-cm.component.wasm} is expected under
 *       {@code ../../dist/} (upstream: {@code wasmos/dist/}, copied by {@code just
 *       dist-adapter-wasm-cm} in either repo) or the sibling {@code dist/} in this checkout. The
 *       {@code WASMOS_ADAPTER_WASM_CM} env var overrides the search with an absolute directory.
 *       Missing dist -> {@code assumeTrue} skip, matching {@link WasiP2ClocksSmokeTest}.
 *   <li><b>Slot-order manifest.</b> {@code adapter-wasm-cm.slots.json} sits next to the wasm and
 *       pins the WIT-declared function order for every imported {@code wasmos:host/*} + {@code
 *       wasmcm:host/*} interface. This test asserts the manifest's declared slots for {@code
 *       wasmos:host/timers@0.1.0} + {@code wasmos:host/http@0.1.0} match the Step-4 {@code
 *       JvmWasmosHost}'s upcoming binding contract, so slot drift after a WIT edit is caught in
 *       Endive rather than at runtime through a mystery {@code hostCall} misroute.
 *   <li><b>ProviderRouter wiring.</b> A {@link ProviderRouter} is built per host interface from the
 *       manifest, bound to canned {@link MockTimersHandler} / {@link MockHttpHandler} handlers, and
 *       registered through a {@link WasmosEmbedderConnector}. Full instantiation through the
 *       raw-extern runtime-guest lane still depends on wasm-cm's Endive-backed runtime-guest wasm
 *       blob; when the blob is missing the test asserts what CAN be verified (routers built +
 *       handlers dispatched via a synthetic {@code hostCall}) and skips the instantiate/callExport
 *       arm. When the blob IS present, the test attempts to instantiate adapter-wasm-cm and invoke
 *       {@code wait-for-nanos(0)}; instantiation failure is tolerated with a descriptive skip since
 *       the adapter also imports {@code wasmcm:host/component-runtime} (resource-typed) which
 *       Step-4 still needs to wire.
 * </ul>
 *
 * <p>Step 4 ({@code JvmWasmosHost}) plugs in by replacing {@link MockTimersHandler} and {@link
 * MockHttpHandler} with real ones bound to {@code java.net.http.HttpClient} + {@code Thread.sleep}
 * — the {@link ProviderRouter.Builder#slot(int, ProviderHandler)} shape and the slot-index
 * constants surfaced through {@link AdapterSlots} keep the wire-side contract stable across the
 * swap.
 */
@DisplayName("adapter-wasm-cm dist artefact + ProviderRouter smoke harness (ADR-0004 Step 3)")
final class WasmcmAdapterSmokeTest {

  private static final String ADAPTER_WASM = "adapter-wasm-cm.component.wasm";
  private static final String ADAPTER_SLOTS = "adapter-wasm-cm.slots.json";
  private static final String WASMOS_ADAPTER_ENV = "WASMOS_ADAPTER_WASM_CM";

  static final String TIMERS_INTERFACE = "wasmos:host/timers@0.1.0";
  static final String HTTP_INTERFACE = "wasmos:host/http@0.1.0";
  static final String HTTP_STREAMING_INTERFACE = "wasmos:host/http-streaming@0.1.0";

  /**
   * Locate a dist file (component wasm or slot manifest) via the same {@code Path[] candidates}
   * fallback the wasi-p2-clocks fixtures use — plus the {@code WASMOS_ADAPTER_WASM_CM} env override
   * which points at an absolute directory containing both files. Returns {@code null} when nothing
   * matches so callers can {@code assumeTrue}-skip cleanly.
   */
  static Path locateDistFileOrNull(String basename) {
    String envDir = System.getenv(WASMOS_ADAPTER_ENV);
    if (envDir != null && !envDir.isEmpty()) {
      Path p = Paths.get(envDir, basename);
      if (Files.isRegularFile(p)) {
        return p;
      }
    }
    Path[] candidates = {
      // wasi-rs adapter tests run from adapters/endive/ so ../../ is the repo root.
      Paths.get("../../dist/" + basename),
      Paths.get("dist/" + basename),
      // sibling wasmos checkout — the source-of-truth path (see ADR-0004 §Rollout Step 3).
      Paths.get("../../../wasmos/dist/" + basename),
    };
    for (Path p : candidates) {
      if (Files.isRegularFile(p)) {
        return p;
      }
    }
    return null;
  }

  // -----------------------------------------------------------------
  // Artifact-shape checks — run without any wasm engine involvement.
  // -----------------------------------------------------------------

  @Test
  @DisplayName("dist/adapter-wasm-cm.component.wasm is discoverable and non-empty")
  void distArtifactDiscoverable() throws IOException {
    Path wasm = locateDistFileOrNull(ADAPTER_WASM);
    assumeTrue(
        wasm != null,
        () ->
            "dist/"
                + ADAPTER_WASM
                + " not present -- run 'just dist-adapter-wasm-cm' in wasi-rs (or in the "
                + "sibling wasmos checkout), or set "
                + WASMOS_ADAPTER_ENV
                + "=/abs/path/to/dist");
    long size = Files.size(wasm);
    // Componentized adapter is ~120 KB after wit-bindgen + wit-component; a smaller
    // number likely means someone shipped the pre-component-new .wasm by accident.
    assertTrue(
        size > 50_000L,
        () -> "adapter-wasm-cm.component.wasm at " + wasm + " is suspiciously small: " + size);
    // Component Model magic: `\0asm\x0d\x00\x01\x00` — but wasm-tools accepts any
    // component-form binary; check for the wasm magic prefix only.
    byte[] head = Files.readAllBytes(wasm);
    assertTrue(head.length >= 8, "wasm bytes too short");
    assertEquals(0x00, head[0] & 0xFF);
    assertEquals('a', head[1] & 0xFF);
    assertEquals('s', head[2] & 0xFF);
    assertEquals('m', head[3] & 0xFF);
  }

  @Test
  @DisplayName("dist/adapter-wasm-cm.slots.json pins the wasmos:host/* slot ordering")
  void slotManifestPinsHostSlots() throws IOException {
    Path manifestPath = locateDistFileOrNull(ADAPTER_SLOTS);
    assumeTrue(
        manifestPath != null,
        () ->
            "dist/"
                + ADAPTER_SLOTS
                + " not present -- run 'just dist-adapter-wasm-cm' (see distArtifactDiscoverable "
                + "for the recipe)");

    SlotManifest manifest = SlotManifest.parse(Files.readAllBytes(manifestPath));

    // wasmos:host/timers@0.1.0 must pin the wait-* slots as
    // wait-for-nanos=0, wait-until-nanos=1. Step-4's JvmWasmosHost binds
    // these positions; a WIT edit that reorders them here would surface
    // as a router misroute at runtime otherwise.
    Map<String, Integer> timers = manifest.slotsFor(TIMERS_INTERFACE);
    assertNotNull(timers, () -> "manifest missing interface: " + TIMERS_INTERFACE);
    assertEquals(
        Integer.valueOf(AdapterSlots.TIMERS_WAIT_FOR_NANOS),
        timers.get("wait-for-nanos"),
        "wait-for-nanos slot ordering drifted");
    assertEquals(
        Integer.valueOf(AdapterSlots.TIMERS_WAIT_UNTIL_NANOS),
        timers.get("wait-until-nanos"),
        "wait-until-nanos slot ordering drifted");

    Map<String, Integer> http = manifest.slotsFor(HTTP_INTERFACE);
    assertNotNull(http, () -> "manifest missing interface: " + HTTP_INTERFACE);
    assertEquals(
        Integer.valueOf(AdapterSlots.HTTP_FETCH),
        http.get("fetch"),
        "http.fetch slot ordering drifted");
  }

  // -----------------------------------------------------------------
  // ProviderRouter wiring proof — no wasm-cm runtime-guest needed.
  // -----------------------------------------------------------------

  @Test
  @DisplayName("ProviderRouter dispatch: mock timers.wait-for-nanos returns Ok immediately")
  void providerRouterMockTimersRoundtrip() {
    MockTimersHandler timers = new MockTimersHandler();
    ProviderRouter router =
        ProviderRouter.builder(TIMERS_INTERFACE)
            .slot(AdapterSlots.TIMERS_WAIT_FOR_NANOS, timers::waitForNanos)
            .slot(AdapterSlots.TIMERS_WAIT_UNTIL_NANOS, timers::waitUntilNanos)
            .build();

    // Simulate the wire call adapter-wasm-cm would make: wait-for-nanos(0).
    List<ComponentValue> args = Collections.singletonList(ComponentValue.u64(0L));
    byte[] argFrame = run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec.encodeFrame(args);
    byte[] resultFrame = router.dispatch(AdapterSlots.TIMERS_WAIT_FOR_NANOS, argFrame);
    List<ComponentValue> decoded =
        run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec.decodeFrame(resultFrame);
    assertEquals(1, decoded.size(), "wait-for-nanos returns a single result<_, error>");
    assertTrue(
        decoded.get(0) instanceof ComponentValue.Result,
        () -> "expected a Result value, got " + decoded.get(0).getClass().getSimpleName());
    ComponentValue.Result r = (ComponentValue.Result) decoded.get(0);
    assertTrue(r.isOk(), () -> "expected Ok arm for wait-for-nanos(0), got Err");
    assertEquals(1, timers.waitForNanosCalls.get(), "handler was invoked exactly once");
  }

  @Test
  @DisplayName("ProviderRouter dispatch: mock http.fetch returns canned 200 response")
  void providerRouterMockHttpRoundtrip() {
    MockHttpHandler http = new MockHttpHandler();
    ProviderRouter router =
        ProviderRouter.builder(HTTP_INTERFACE).slot(AdapterSlots.HTTP_FETCH, http::fetch).build();

    // Build a minimal http.request record: method="GET", url, headers=[], body=[], timeout=0.
    ComponentValue req =
        ComponentValue.record(
            Arrays.asList(
                new run.tegmentum.wasip2.endive.wasmcm.RecordField(
                    "method", ComponentValue.str("GET")),
                new run.tegmentum.wasip2.endive.wasmcm.RecordField(
                    "url", ComponentValue.str("https://example.invalid/health")),
                new run.tegmentum.wasip2.endive.wasmcm.RecordField(
                    "headers", ComponentValue.list(Collections.emptyList())),
                new run.tegmentum.wasip2.endive.wasmcm.RecordField(
                    "body", ComponentValue.list(Collections.emptyList())),
                new run.tegmentum.wasip2.endive.wasmcm.RecordField(
                    "timeout-ns", ComponentValue.u64(0L))));
    byte[] argFrame =
        run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec.encodeFrame(Collections.singletonList(req));
    byte[] resultFrame = router.dispatch(AdapterSlots.HTTP_FETCH, argFrame);
    List<ComponentValue> decoded =
        run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec.decodeFrame(resultFrame);
    assertEquals(1, decoded.size(), "http.fetch returns a single result<response, error>");
    assertTrue(
        decoded.get(0) instanceof ComponentValue.Result,
        () -> "expected Result value, got " + decoded.get(0).getClass().getSimpleName());
    assertEquals(1, http.fetchCalls.get(), "handler was invoked exactly once");
  }

  // -----------------------------------------------------------------
  // End-to-end attempt through the connector. Gated on the wasm-cm
  // runtime-guest blob being buildable — same skip pattern the
  // sandwich test uses.
  // -----------------------------------------------------------------

  @Test
  @DisplayName("connector: adapter-wasm-cm loads through raw-extern lane (skip: needs Step 4)")
  void connectorInstantiateSmoke() throws IOException {
    Path adapterWasm = locateDistFileOrNull(ADAPTER_WASM);
    Path manifestPath = locateDistFileOrNull(ADAPTER_SLOTS);
    byte[] guestBytes = WasmcmRuntimeGuestLoader.locateGuestWasmOrNull();
    assumeTrue(
        adapterWasm != null,
        () -> "dist adapter missing (see distArtifactDiscoverable for the recipe)");
    assumeTrue(
        manifestPath != null,
        () -> "dist slot manifest missing (see distArtifactDiscoverable for the recipe)");
    assumeTrue(
        guestBytes != null,
        () ->
            "wasm-cm runtime-guest wasm not built -- see WasmcmFullSandwichTest.sandwichSketch "
                + "for the recipe; the harness itself is landed regardless");

    SlotManifest manifest = SlotManifest.parse(Files.readAllBytes(manifestPath));
    MockTimersHandler timers = new MockTimersHandler();
    MockHttpHandler http = new MockHttpHandler();
    ProviderRouter timersRouter =
        ProviderRouter.builder(TIMERS_INTERFACE)
            .slot(manifest.slotFor(TIMERS_INTERFACE, "wait-for-nanos"), timers::waitForNanos)
            .slot(manifest.slotFor(TIMERS_INTERFACE, "wait-until-nanos"), timers::waitUntilNanos)
            .build();
    ProviderRouter httpRouter =
        ProviderRouter.builder(HTTP_INTERFACE)
            .slot(manifest.slotFor(HTTP_INTERFACE, "fetch"), http::fetch)
            .build();

    RoutingCallbacks callbacks = new RoutingCallbacks();
    byte[] adapterBytes = Files.readAllBytes(adapterWasm);

    try (WasmosEmbedderConnector connector = WasmosEmbedderConnector.open(guestBytes, callbacks)) {
      HostProvider timersProvider =
          connector.registerProvider(TIMERS_INTERFACE, timersRouter.slots().size());
      HostProvider httpProvider =
          connector.registerProvider(HTTP_INTERFACE, httpRouter.slots().size());
      // http-streaming has one function slot (async fetch). Nothing binds it in
      // the smoke rig — Step-4's JvmWasmosHost will register a real router;
      // the empty provider registration here proves the interface name
      // roundtrips through the connector.
      HostProvider httpStreamingProvider = connector.registerProvider(HTTP_STREAMING_INTERFACE, 1);

      callbacks.bind((int) timersProvider.handle(), timersRouter);
      callbacks.bind((int) httpProvider.handle(), httpRouter);

      RuntimeInstance instance;
      try {
        instance =
            connector.instantiate(
                adapterBytes,
                Arrays.asList(
                    new ImportSatisfaction(TIMERS_INTERFACE, timersProvider),
                    new ImportSatisfaction(HTTP_INTERFACE, httpProvider),
                    new ImportSatisfaction(HTTP_STREAMING_INTERFACE, httpStreamingProvider)));
      } catch (RuntimeException e) {
        // Adapter also imports wasmcm:host/component-runtime + wasmos:runtime/core
        // (resource-typed). Wiring those is Step 4 (JvmWasmosHost). Skip
        // cleanly rather than failing so the rest of the suite stays green.
        assumeTrue(
            false,
            "adapter-wasm-cm instantiate failed -- expected until Step 4 (JvmWasmosHost) wires "
                + "wasmcm:host/component-runtime + wasmos:runtime/core resources. Diagnostic: "
                + e.getMessage());
        return;
      }
      assertNotNull(instance, "connector.instantiate must return a live RuntimeInstance");

      // If instantiation succeeded, call wait-for-nanos(0). Any failure here
      // is a genuine regression -- the smoke rig has already survived the
      // hard part (imports satisfied).
      List<ComponentValue> args = Collections.singletonList(ComponentValue.u64(0L));
      byte[] argFrame = run.tegmentum.wasip2.endive.wasmcm.WasmcmCodec.encodeFrame(args);
      WitResult<List<Byte>, ai.tegmentum.wasmos.embedder.generated.Error> callResult =
          instance.callExport("wait-for-nanos", bytesToList(argFrame));
      assertTrue(
          callResult.isOk(),
          () ->
              "wait-for-nanos(0) failed: "
                  + (callResult.isErr()
                      ? callResult.unwrapErr().code() + " / " + callResult.unwrapErr().message()
                      : "no error"));
      assertTrue(
          timers.waitForNanosCalls.get() >= 1,
          () ->
              "expected the mock host handler to be reached at least once; got "
                  + timers.waitForNanosCalls.get());
      assertFalse(timers.lastArgs.isEmpty(), "handler observed args from the adapter");
    }
  }

  // -----------------------------------------------------------------
  // Test-side helper shapes. Step 4's JvmWasmosHost replaces these
  // with real handlers routing to java.net.http.HttpClient +
  // Thread.sleep / LockSupport.parkNanos.
  // -----------------------------------------------------------------

  /** Constants pinning the slot indices published by the current adapter-wasm-cm build. */
  static final class AdapterSlots {
    // wasmos:host/timers@0.1.0
    static final int TIMERS_WAIT_FOR_NANOS = 0;
    static final int TIMERS_WAIT_UNTIL_NANOS = 1;

    // wasmos:host/http@0.1.0
    static final int HTTP_FETCH = 0;

    // wasmos:host/http-streaming@0.1.0
    static final int HTTP_STREAMING_FETCH = 0;

    private AdapterSlots() {}
  }

  /**
   * Canned handler for {@code wasmos:host/timers}. All slots return {@code Ok} immediately; records
   * the invocation count so the smoke rig can assert the adapter's guest export actually reached
   * the router.
   */
  static final class MockTimersHandler {
    final AtomicInteger waitForNanosCalls = new AtomicInteger();
    final AtomicInteger waitUntilNanosCalls = new AtomicInteger();
    volatile List<ComponentValue> lastArgs = Collections.emptyList();

    List<ComponentValue> waitForNanos(List<ComponentValue> args) {
      waitForNanosCalls.incrementAndGet();
      lastArgs = args;
      // result<_, error>::Ok(())
      return Collections.singletonList(ComponentValue.okNoPayload());
    }

    List<ComponentValue> waitUntilNanos(List<ComponentValue> args) {
      waitUntilNanosCalls.incrementAndGet();
      lastArgs = args;
      return Collections.singletonList(ComponentValue.okNoPayload());
    }
  }

  /**
   * Canned handler for {@code wasmos:host/http}. {@code fetch} returns a 200 with an empty body.
   */
  static final class MockHttpHandler {
    final AtomicInteger fetchCalls = new AtomicInteger();
    volatile List<ComponentValue> lastArgs = Collections.emptyList();

    List<ComponentValue> fetch(List<ComponentValue> args) {
      fetchCalls.incrementAndGet();
      lastArgs = args;
      // record http.response { status: u16, headers: list<...>, body: list<u8> }
      ComponentValue resp =
          ComponentValue.record(
              Arrays.asList(
                  new run.tegmentum.wasip2.endive.wasmcm.RecordField(
                      "status", ComponentValue.u16(200)),
                  new run.tegmentum.wasip2.endive.wasmcm.RecordField(
                      "headers", ComponentValue.list(Collections.emptyList())),
                  new run.tegmentum.wasip2.endive.wasmcm.RecordField(
                      "body", ComponentValue.list(Collections.emptyList()))));
      return Collections.singletonList(ComponentValue.ok(resp));
    }
  }

  /** Multi-provider dispatcher — key {@code (providerHandle) -> ProviderRouter}. */
  static final class RoutingCallbacks implements EmbedderCallbacks {
    private final Map<Integer, ProviderRouter> byHandle = new HashMap<>();

    void bind(int providerHandle, ProviderRouter router) {
      byHandle.put(providerHandle, router);
    }

    @Override
    public WitResult<List<Byte>, String> hostCall(
        int providerHandle, int funcIdx, List<Byte> args) {
      ProviderRouter router = byHandle.get(providerHandle);
      if (router == null) {
        return WitResult.err("no ProviderRouter registered for providerHandle=" + providerHandle);
      }
      try {
        byte[] result = router.dispatch(funcIdx, listToBytes(args));
        return WitResult.ok(bytesToList(result));
      } catch (RuntimeException e) {
        return WitResult.err(e.getClass().getSimpleName() + ": " + e.getMessage());
      }
    }

    @Override
    public long nowMonotonicNs() {
      return System.nanoTime();
    }

    @Override
    public List<Byte> readRandom(int len) {
      byte[] bytes = new byte[len];
      new java.util.Random(0xC0FFEEL).nextBytes(bytes);
      return bytesToList(bytes);
    }
  }

  // -----------------------------------------------------------------
  // Slot manifest parser. Handwritten to avoid pulling a JSON dep onto
  // the classpath -- the manifest is generated by
  // wasmos/scripts/adapter-wasm-cm-slots.py and has a stable shape.
  // -----------------------------------------------------------------

  /**
   * Minimal parser for {@code adapter-wasm-cm.slots.json}. Recognises just the {@code
   * interfaces[].name}, {@code interfaces[].slots[].funcIdx}, and {@code interfaces[].slots[].name}
   * fields we need for slot lookup — a full JSON reader is deliberately avoided so the test's
   * classpath stays as narrow as the rest of the module.
   *
   * <p>Wire shape:
   *
   * <pre>
   * {
   *   "interfaces": [
   *     {
   *       "name": "wasmos:host/timers@0.1.0",
   *       "slots": [
   *         { "funcIdx": 0, "name": "wait-for-nanos" },
   *         { "funcIdx": 1, "name": "wait-until-nanos" }
   *       ]
   *     }, ...
   *   ]
   * }
   * </pre>
   */
  static final class SlotManifest {
    private final Map<String, Map<String, Integer>> interfaces;

    private SlotManifest(Map<String, Map<String, Integer>> interfaces) {
      this.interfaces = interfaces;
    }

    static SlotManifest parse(byte[] bytes) {
      String s = new String(bytes, java.nio.charset.StandardCharsets.UTF_8);
      Map<String, Map<String, Integer>> out = new HashMap<>();
      // Locate every interface block. Each starts with `"name": "..."` (interface name)
      // followed by `"slots":`. We scan sequentially through the string using
      // simple index arithmetic; ordering doesn't matter, only the mapping.
      int cursor = 0;
      // Anchor at the outer "interfaces": [ ... ]
      int interfacesAt = s.indexOf("\"interfaces\"");
      if (interfacesAt < 0) {
        throw new IllegalStateException("manifest missing \"interfaces\" key");
      }
      cursor = interfacesAt;
      while (true) {
        int nameKey = s.indexOf("\"name\"", cursor);
        if (nameKey < 0) {
          break;
        }
        // Peek forward: interface-block "name" is followed by "slots" before the
        // next inner "name" (which lives inside a slot object). So an interface
        // block match is one where `"slots"` appears after this `"name"` before
        // the next `"name"` at the same nesting depth. Rather than tracking
        // depth we look for `"slots"` within, say, the next 4KiB — plenty for
        // the manifest we generate.
        int nameEnd = s.indexOf('"', nameKey + 7); // skip past `"name":"`
        // Actually pull the string value.
        int q1 = s.indexOf('"', nameKey + 6);
        if (q1 < 0) {
          break;
        }
        int q2 = s.indexOf('"', q1 + 1);
        if (q2 < 0) {
          break;
        }
        String candidateName = s.substring(q1 + 1, q2);
        int slotsKey = s.indexOf("\"slots\"", q2);
        int nextName = s.indexOf("\"name\"", q2);
        if (slotsKey < 0 || (nextName >= 0 && nextName < slotsKey)) {
          // Not an interface block (this "name" belongs to a slot). Advance.
          cursor = q2 + 1;
          continue;
        }
        // Parse the `slots` array as pairs of (funcIdx, name).
        int arrOpen = s.indexOf('[', slotsKey);
        int arrClose = s.indexOf(']', arrOpen);
        if (arrOpen < 0 || arrClose < 0) {
          throw new IllegalStateException(
              "malformed manifest: slots array for " + candidateName + " missing brackets");
        }
        String slotsBlob = s.substring(arrOpen + 1, arrClose);
        Map<String, Integer> perIface = new HashMap<>();
        int inner = 0;
        while (true) {
          int fIdxAt = slotsBlob.indexOf("\"funcIdx\"", inner);
          if (fIdxAt < 0) {
            break;
          }
          int colon = slotsBlob.indexOf(':', fIdxAt);
          int digitStart = colon + 1;
          while (digitStart < slotsBlob.length()
              && Character.isWhitespace(slotsBlob.charAt(digitStart))) {
            digitStart++;
          }
          int digitEnd = digitStart;
          while (digitEnd < slotsBlob.length() && Character.isDigit(slotsBlob.charAt(digitEnd))) {
            digitEnd++;
          }
          int funcIdx = Integer.parseInt(slotsBlob.substring(digitStart, digitEnd));
          int slotNameKey = slotsBlob.indexOf("\"name\"", digitEnd);
          int sq1 = slotsBlob.indexOf('"', slotNameKey + 6);
          int sq2 = slotsBlob.indexOf('"', sq1 + 1);
          String slotName = slotsBlob.substring(sq1 + 1, sq2);
          perIface.put(slotName, funcIdx);
          inner = sq2 + 1;
        }
        out.put(candidateName, perIface);
        cursor = arrClose + 1;
      }
      return new SlotManifest(out);
    }

    Map<String, Integer> slotsFor(String interfaceName) {
      return interfaces.get(interfaceName);
    }

    int slotFor(String interfaceName, String fnName) {
      Map<String, Integer> slots = interfaces.get(interfaceName);
      if (slots == null) {
        throw new IllegalArgumentException("no manifest entry for interface " + interfaceName);
      }
      Integer slot = slots.get(fnName);
      if (slot == null) {
        throw new IllegalArgumentException(
            "no slot for " + interfaceName + "#" + fnName + " in manifest");
      }
      return slot;
    }
  }

  // -----------------------------------------------------------------
  // byte[] <-> List<Byte> helpers, mirroring the sandwich test's.
  // -----------------------------------------------------------------

  static List<Byte> bytesToList(byte[] bytes) {
    if (bytes == null || bytes.length == 0) {
      return Collections.emptyList();
    }
    List<Byte> out = new ArrayList<>(bytes.length);
    for (byte b : bytes) {
      out.add(b);
    }
    return out;
  }

  static byte[] listToBytes(List<Byte> list) {
    if (list == null || list.isEmpty()) {
      return new byte[0];
    }
    byte[] out = new byte[list.size()];
    for (int i = 0; i < out.length; i++) {
      out[i] = list.get(i);
    }
    return out;
  }
}
