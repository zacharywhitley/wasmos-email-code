package run.tegmentum.wasip2.endive;

import ai.tegmentum.wasmos.embedder.generated.EmbedderCallbacks;
import ai.tegmentum.wasmos.embedder.generated.EmbedderRuntime;
import ai.tegmentum.wasmos.embedder.generated.Error;
import ai.tegmentum.wasmos.embedder.generated.ErrorCode;
import ai.tegmentum.wasmos.embedder.generated.HostProvider;
import ai.tegmentum.wasmos.embedder.generated.ImportSatisfaction;
import ai.tegmentum.wasmos.embedder.generated.RuntimeInstance;
import ai.tegmentum.wasmtime4j.Store;
import ai.tegmentum.wasmtime4j.component.Component;
import ai.tegmentum.wasmtime4j.component.ComponentInstance;
import ai.tegmentum.wasmtime4j.component.ComponentItemInfo;
import ai.tegmentum.wasmtime4j.component.ComponentLinker;
import ai.tegmentum.wasmtime4j.component.ComponentType;
import ai.tegmentum.wasmtime4j.component.ComponentTypeDescriptor;
import ai.tegmentum.wasmtime4j.component.ComponentTypeInfo;
import ai.tegmentum.wasmtime4j.component.ComponentVal;
import ai.tegmentum.wasmtime4j.component.ComponentValFactory;
import ai.tegmentum.wasmtime4j.exception.WasmException;
import ai.tegmentum.wasmtime4j.wit.WitBool;
import ai.tegmentum.wasmtime4j.wit.WitChar;
import ai.tegmentum.wasmtime4j.wit.WitFloat32;
import ai.tegmentum.wasmtime4j.wit.WitFloat64;
import ai.tegmentum.wasmtime4j.wit.WitS16;
import ai.tegmentum.wasmtime4j.wit.WitS32;
import ai.tegmentum.wasmtime4j.wit.WitS64;
import ai.tegmentum.wasmtime4j.wit.WitS8;
import ai.tegmentum.wasmtime4j.wit.WitString;
import ai.tegmentum.wasmtime4j.wit.WitU16;
import ai.tegmentum.wasmtime4j.wit.WitU32;
import ai.tegmentum.wasmtime4j.wit.WitU64;
import ai.tegmentum.wasmtime4j.wit.WitU8;
import ai.tegmentum.wasmtime4j.wit.WitValue;
import ai.tegmentum.webassembly4j.bindgen.wit.WitResult;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicLong;

/**
 * ADR-011 native-CM pass-through implementation of {@link EmbedderRuntime} on JVM.
 *
 * <p>Under ADR-011 the JVM has two embedder lanes with distinct roles:
 *
 * <ul>
 *   <li>{@link WasmcmEmbedderRuntime} = <b>portable-CM</b> lane. Consumes {@code
 *       wasmcm_runtime_guest.wasm} as core-Wasm through {@link
 *       run.tegmentum.wasmcm.endive.WasmcmRuntimeGuestLoader} on Endive. This is the production
 *       path for embedders whose engine has no native Component Model support (Endive is core-only
 *       per ADR-005, so this lane owns the JVM production shape today).
 *   <li>{@link WasmtimeCmEmbedderRuntime} = <b>native-CM pass-through</b> lane (this class).
 *       Consumes {@code wasmtime4j-provider}'s native Component Model directly — no runtime-guest
 *       involvement. Wasmtime's own CM implementation carries the component being run; the
 *       pass-through translates {@code wasmos:host/embedder@0.1.0} WIT-surface calls to {@code
 *       wasmtime4j.component.*} API calls.
 * </ul>
 *
 * <p>Rewrite receipt (Task JVM-70): this file replaces the ~630 LOC {@code
 * wasmtime4j.wit.WitCallableResource}-driven runtime-guest consumer that consumed the componentized
 * {@code wasmcm_runtime_guest.component.wasm} on top of wasmtime4j-provider's native CM (Task 51
 * through Task 64A). Together with the deletion of the ~1200 LOC {@link
 * run.tegmentum.wasip2.endive.WasmcmEmbedderRuntime}-shape {@code JvmTransportPrimitives} that
 * supported it, the JVM WIT-native lane shrinks from ~1900 LOC to ~500 LOC. Per ADR-011 §Rationale
 * that composition was architecturally circular; the pass-through removes the class of problem
 * (Task 51's wasmtime {@code Store} re-entry ceiling in particular) by treating wasmtime's native
 * CM as the CM implementation and translating WIT-surface calls to native wasmtime4j API calls
 * directly.
 *
 * <h2>WIT surface coverage</h2>
 *
 * <p>Fully passes through:
 *
 * <ul>
 *   <li>{@link #runtimeInstanceInstantiate} — {@link ComponentValFactory}-independent {@code
 *       ComponentEngine.compileComponent} + {@code ComponentLinker.instantiate}.
 *   <li>{@link #runtimeInstanceCallExport} — {@code ComponentInstance.getFunc} + {@code
 *       ComponentFunc.call} with typed decode/encode against the exported function's parameter type
 *       descriptors.
 *   <li>Every {@link ImportSatisfaction} whose interface appears in the component's imports is
 *       wired via {@code ComponentLinker.defineFunction("iface#fn-name", ...)} closures that
 *       package {@code ComponentVal[]} args into the shared wire frame, dispatch through {@link
 *       EmbedderCallbacks#hostCall}, and decode the returned frame back into {@code ComponentVal[]}
 *       results.
 *   <li>{@link #hostProviderCreate} — allocates an internal u32 handle keyed by (interface-name,
 *       num-funcs); no wasmtime4j resource involved.
 * </ul>
 *
 * <p>Not yet implemented (TODO markers):
 *
 * <ul>
 *   <li>{@code TODO(ADR-011.J1)} — top-level (non-instance) function imports; the sandwich fixture
 *       does not exercise this shape, so unhandled at bind time.
 *   <li>{@code TODO(ADR-011.J2)} — {@link #runtimeInstanceIntrospect} JSON dump of the component's
 *       WIT surface; wasmtime4j exposes the structure through {@link ComponentTypeInfo}, needs a
 *       formatter.
 *   <li>{@code TODO(ADR-011.J3)} — {@link #runtimeInstanceVerifyWorld} structural comparison
 *       against an expected WIT source; needs a WIT parser plus subtype rules mirroring {@code
 *       wasmcm validate --against}.
 *   <li>{@code TODO(ADR-011.J4)} — codec support for complex CM value types (List, Record, Tuple,
 *       Variant, Enum, Option, Result, Flags, Resource, Future, Stream, ErrorContext). The sandwich
 *       exercises {@code u64} only; complex-shape callbacks surface an "unsupported result tag"
 *       error from the frame decoder until this lands.
 * </ul>
 *
 * <h2>Wire frame reuse</h2>
 *
 * <p>The {@code call-export} args/results and {@code host-call} args/results bytes use the same
 * tagged frame layout as {@code crates/wasmcm-runtime-guest/src/codec.rs} — kept stable so existing
 * downstream tests ({@link WasmcmFullSandwichTest}) and dispatch tables ({@link
 * WasmcmFullSandwichTest.HostPrimitivesRouter}) can be reused byte-for-byte between the portable-CM
 * and native-CM pass-through lanes.
 */
public final class WasmtimeCmEmbedderRuntime implements EmbedderRuntime, AutoCloseable {

  /**
   * Post-rewrite receipt flag. Flipped to {@code true} once the pass-through end-to-end sandwich
   * ({@code WasmcmFullSandwichWitPathTest#sandwichSketchWitPath}) passes with {@code elapsed > 0 &&
   * clock_monotonic_calls >= 1}. Kept as a compile-time constant so downstream readiness probes see
   * a single source of truth.
   */
  public static final boolean WIT_NATIVE_WIRE_READY = true;

  // ---------------------------------------------------------------------------
  // Wire-frame constants — mirror crates/wasmcm-runtime-guest/src/codec.rs +
  // hosts/rust-cm/src/embedder.rs.
  // ---------------------------------------------------------------------------

  static final int TAG_BOOL = 0;
  static final int TAG_S8 = 1;
  static final int TAG_U8 = 2;
  static final int TAG_S16 = 3;
  static final int TAG_U16 = 4;
  static final int TAG_S32 = 5;
  static final int TAG_U32 = 6;
  static final int TAG_S64 = 7;
  static final int TAG_U64 = 8;
  static final int TAG_F32 = 9;
  static final int TAG_F64 = 10;
  static final int TAG_CHAR = 11;
  static final int TAG_STRING = 12;

  // ---------------------------------------------------------------------------
  // WIT paths — retained for source-compat with WasmcmFullSandwichWitPathTest,
  // which still references them for legacy embedder-callbacks binding shapes
  // that pre-ADR-011 wired against the runtime-guest. Under the pass-through
  // these paths are unused (the pass-through IS the callbacks bridge).
  // ---------------------------------------------------------------------------

  static final String WIT_EMBEDDER_CALLBACKS_HOST_CALL =
      "wasmos:host/embedder-callbacks@0.1.0#host-call";

  static final String WIT_EMBEDDER_CALLBACKS_NOW_MONOTONIC_NS =
      "wasmos:host/embedder-callbacks@0.1.0#now-monotonic-ns";

  static final String WIT_EMBEDDER_CALLBACKS_READ_RANDOM =
      "wasmos:host/embedder-callbacks@0.1.0#read-random";

  // ---------------------------------------------------------------------------
  // State.
  // ---------------------------------------------------------------------------

  private final ai.tegmentum.wasmtime4j.Engine engine;
  private final ai.tegmentum.wasmtime4j.component.ComponentEngine componentEngine;
  private final EmbedderCallbacks callbacks;

  private final AtomicLong nextProviderHandle = new AtomicLong(1L);
  private final Map<Long, HostProviderState> providers = new ConcurrentHashMap<>();

  private final AtomicLong nextInstanceHandle = new AtomicLong(1L);
  private final Map<Long, InstanceState> instances = new ConcurrentHashMap<>();

  /**
   * @param engine the wasmtime4j engine to compile / instantiate against. Obtain via {@code
   *     wasmtime4j-provider}'s {@code
   *     WasmtimeProvider.create(null).extension(ai.tegmentum.wasmtime4j.Engine.class)}, or drive
   *     wasmtime4j directly if not using the provider layer.
   * @param componentEngine the wasmtime4j component engine paired with {@code engine}.
   * @param callbacks the host-side dispatcher every guest-triggered host call, monotonic clock
   *     read, and random-byte request routes back through.
   */
  public WasmtimeCmEmbedderRuntime(
      ai.tegmentum.wasmtime4j.Engine engine,
      ai.tegmentum.wasmtime4j.component.ComponentEngine componentEngine,
      EmbedderCallbacks callbacks) {
    this.engine = Objects.requireNonNull(engine, "engine");
    this.componentEngine = Objects.requireNonNull(componentEngine, "componentEngine");
    this.callbacks = Objects.requireNonNull(callbacks, "callbacks");
  }

  // ---------------------------------------------------------------------------
  // host-provider dispatch.
  // ---------------------------------------------------------------------------

  @Override
  public HostProvider hostProviderCreate(String interfaceName, int numFuncs) {
    long handle = nextProviderHandle.getAndIncrement();
    providers.put(handle, new HostProviderState(interfaceName, numFuncs));
    return new HostProvider(handle);
  }

  @Override
  public void hostProviderClose(long handle) {
    providers.remove(handle);
  }

  /**
   * Holdout-3.5 memory-mode setter for the ADR-011 native-CM pass-through lane. Unlike the
   * portable-CM lane in {@link WasmcmEmbedderRuntime}, no runtime-guest wasm participates
   * here — wasmtime4j's native Component Model owns memory / realloc directly, so the
   * memory-mode context is a hint the pass-through binder can consult (see {@link
   * HostProviderState#memory}). Attaching under an unknown provider handle surfaces as
   * {@link IllegalStateException}, mirroring the raw-extern lane's semantics. Backwards-
   * compat: providers that never call this keep {@link HostProviderState#memory} at
   * {@code null} and the binder falls through to its pre-Holdout-3.5 shape.
   */
  @Override
  public void hostProviderAttachMemory(
      long handle, ai.tegmentum.wasmos.embedder.generated.HostProviderMemory mem) {
    if (mem == null) {
      throw new IllegalArgumentException("mem must not be null");
    }
    HostProviderState state = providers.get(handle);
    if (state == null) {
      throw new IllegalStateException(
          "attach-memory: unknown provider handle " + handle + " (mem=" + mem + ")");
    }
    // Replace-semantics on repeated calls, matching the runtime-guest side. The last
    // attach wins; earlier contexts are dropped without notification.
    state.memory = mem;
  }

  /**
   * Convenience: attach a memory-mode context to an existing {@link HostProvider} using the
   * wasi-rs-facing {@link run.tegmentum.wasip2.endive.HostProviderMemory} POJO. Equivalent
   * to calling {@link HostProvider#attachMemory} with the SPI shape derived from
   * {@link run.tegmentum.wasip2.endive.HostProviderMemory#toSpi()}.
   */
  public void attachMemory(
      HostProvider provider, run.tegmentum.wasip2.endive.HostProviderMemory mem) {
    if (provider == null) {
      throw new IllegalArgumentException("provider must not be null");
    }
    if (mem == null) {
      throw new IllegalArgumentException("mem must not be null");
    }
    provider.attachMemory(mem.toSpi());
  }

  /**
   * Package-private accessor for the memory context attached via {@link #attachMemory} /
   * {@link #hostProviderAttachMemory}. Returns {@code null} when nothing has been attached
   * (default post-{@link #hostProviderCreate} state) OR when the provider handle is
   * unknown. Used by tests to assert the attach round-trip landed the context.
   */
  ai.tegmentum.wasmos.embedder.generated.HostProviderMemory attachedMemoryFor(long handle) {
    HostProviderState state = providers.get(handle);
    return state == null ? null : state.memory;
  }

  // ---------------------------------------------------------------------------
  // runtime-instance dispatch.
  // ---------------------------------------------------------------------------

  @Override
  public WitResult<RuntimeInstance, Error> runtimeInstanceInstantiate(
      List<Byte> componentBytes, List<ImportSatisfaction> imports) {
    if (componentBytes == null) {
      return WitResult.err(
          new Error(ErrorCode.INVALID_COMPONENT, "componentBytes must not be null"));
    }
    List<ImportSatisfaction> effectiveImports = imports == null ? Collections.emptyList() : imports;

    Component component;
    try {
      component = componentEngine.compileComponent(listToBytes(componentBytes));
    } catch (WasmException e) {
      return WitResult.err(
          new Error(ErrorCode.INVALID_COMPONENT, "compileComponent: " + e.getMessage()));
    }

    ComponentTypeInfo typeInfo;
    try {
      typeInfo = component.componentType();
    } catch (WasmException e) {
      return WitResult.err(new Error(ErrorCode.OTHER, "componentType: " + e.getMessage()));
    }
    Map<String, ComponentItemInfo> declaredImports = typeInfo.importItems();

    Store store;
    ComponentLinker<Object> linker;
    try {
      store = engine.createStore();
      linker = ComponentLinker.create(engine);
    } catch (WasmException e) {
      return WitResult.err(new Error(ErrorCode.OTHER, "linker setup: " + e.getMessage()));
    }
    // Deliberately do NOT call linker.enableWasiPreview2() by default: doing
    // so would auto-satisfy wasi:clocks/monotonic-clock and friends from
    // wasmtime's built-in WASI stack, bypassing any explicit
    // ImportSatisfaction the caller passed in (e.g. the sandwich's clock
    // chain: clock_reader → wasi:clocks/monotonic-clock provided by
    // wasi_p2_clocks → wasip2:host/primitives → EmbedderCallbacks.hostCall
    // → JvmHostPrimitives). Under ADR-011 pass-through, the caller's
    // ImportSatisfaction list is the source of truth for import wiring.
    // If a caller wants baseline WASI, they can register HostProviders
    // that route the wasi:* interfaces through the callback bridge.

    // For each ImportSatisfaction, walk the corresponding ComponentInstanceInfo
    // in the component's declared imports and bind every function entry to a
    // WitHostFunction thunk that routes back to EmbedderCallbacks.hostCall by
    // declaration-order func_idx. This matches the raw-extern lane's contract
    // (see WasmcmFullSandwichTest.HostPrimitivesRouter).
    for (ImportSatisfaction sat : effectiveImports) {
      HostProvider prov = sat.provider();
      if (prov == null) {
        return WitResult.err(
            new Error(
                ErrorCode.UNSATISFIED_IMPORT,
                "ImportSatisfaction.provider() null for interface " + sat.interfaceName()));
      }
      long providerHandle = prov.handle();
      ComponentItemInfo item = declaredImports.get(sat.interfaceName());
      if (item == null) {
        // Some components list an interface under a slightly different name
        // (with/without @version). Try a version-stripped lookup as a fallback.
        item = findImportItem(declaredImports, sat.interfaceName());
        if (item == null) {
          return WitResult.err(
              new Error(
                  ErrorCode.UNSATISFIED_IMPORT,
                  "provider registered for "
                      + sat.interfaceName()
                      + " but the component does not import that interface (imports="
                      + declaredImports.keySet()
                      + ")"));
        }
      }
      if (item instanceof ComponentItemInfo.ComponentInstanceInfo) {
        Map<String, ComponentItemInfo> exports =
            ((ComponentItemInfo.ComponentInstanceInfo) item).exports();
        try {
          bindInterfaceFunctions(linker, sat.interfaceName(), exports, providerHandle);
        } catch (WasmException e) {
          return WitResult.err(
              new Error(
                  ErrorCode.OTHER,
                  "bind interface " + sat.interfaceName() + ": " + e.getMessage()));
        }
      } else if (item instanceof ComponentItemInfo.ComponentFuncInfo) {
        // TODO(ADR-011.J1) top-level function imports. Not exercised by the
        // sandwich fixture; wasmtime4j supports these via
        // linker.defineFunction under the root instance path, but the exact
        // shape needs a fixture to lock in.
        return WitResult.err(
            new Error(
                ErrorCode.OTHER,
                "TODO(ADR-011.J1) top-level function import "
                    + sat.interfaceName()
                    + " not yet wired by JVM pass-through"));
      }
      // Resources / modules / etc. — leave to the wasmtime linker's default
      // behaviour (may trap at instantiate if unsatisfied; the sandwich's
      // wasi:io/poll marker interface has no functions so nothing to bind).
    }

    ComponentInstance instance;
    try {
      instance = linker.instantiate(store, component);
    } catch (WasmException e) {
      return WitResult.err(new Error(ErrorCode.OTHER, "linker.instantiate: " + e.getMessage()));
    }

    long handle = nextInstanceHandle.getAndIncrement();
    instances.put(handle, new InstanceState(component, store, linker, instance));
    return WitResult.ok(new RuntimeInstance(handle));
  }

  @Override
  public WitResult<List<Byte>, Error> runtimeInstanceCallExport(
      long handle, String name, List<Byte> args) {
    InstanceState state = instances.get(handle);
    if (state == null) {
      return WitResult.err(
          new Error(ErrorCode.OTHER, "unknown runtime-instance handle: " + handle));
    }

    // Decode wire frame into wasmtime4j WitValue instances (WitU64, WitString,
    // etc.), then dispatch through ComponentInstance.invoke — its JNI layer
    // requires typed WitValue args. Sidesteps wasmtime4j's
    // ComponentFunc.getParameterTypes() returning empty for lifted exports
    // (unrelated wasmtime4j limitation).
    WitValue[] argsArr;
    try {
      argsArr = decodeFrameToWit(listToBytes(args));
    } catch (RuntimeException e) {
      return WitResult.err(
          new Error(ErrorCode.OTHER, "decode call_export args frame: " + e.getMessage()));
    }

    Object result;
    try {
      result = state.instance.invoke(name, (Object[]) argsArr);
    } catch (WasmException e) {
      String msg = e.getMessage() == null ? "" : e.getMessage();
      if (msg.contains("not found") || msg.contains("no such function")) {
        return WitResult.err(new Error(ErrorCode.MISSING_EXPORT, msg));
      }
      return WitResult.err(new Error(ErrorCode.TRAP, "invoke " + name + ": " + msg));
    } catch (RuntimeException e) {
      String msg = e.getMessage() == null ? "" : e.getMessage();
      if (msg.contains("not found") || msg.contains("no such function")) {
        return WitResult.err(new Error(ErrorCode.MISSING_EXPORT, msg));
      }
      return WitResult.err(new Error(ErrorCode.TRAP, "invoke " + name + ": " + msg));
    }
    return WitResult.ok(bytesToList(encodeFrameFromJava(new Object[] {result})));
  }

  @Override
  public String runtimeInstanceIntrospect(long handle) {
    InstanceState state = instances.get(handle);
    if (state == null) {
      throw new IllegalStateException("unknown runtime-instance handle: " + handle);
    }
    // TODO(ADR-011.J2): serialize the component's WIT structure as JSON.
    // wasmtime4j exposes it via `component.componentType()` — needs a formatter.
    return "";
  }

  @Override
  public WitResult<Void, Error> runtimeInstanceVerifyWorld(long handle, String expectedWit) {
    InstanceState state = instances.get(handle);
    if (state == null) {
      return WitResult.err(
          new Error(ErrorCode.OTHER, "unknown runtime-instance handle: " + handle));
    }
    return WitResult.err(
        new Error(
            ErrorCode.WIT_MISMATCH,
            "TODO(ADR-011.J3) verify_world: structural WIT comparison against expected source "
                + "is not yet wired on the JVM pass-through. Needs a WIT parser plus subtype "
                + "rules mirroring `wasmcm validate --against`."));
  }

  @Override
  public void runtimeInstanceClose(long handle) {
    InstanceState state = instances.remove(handle);
    if (state == null) {
      return;
    }
    try {
      state.store.close();
    } catch (RuntimeException ignored) {
      // best-effort
    }
    try {
      state.linker.close();
    } catch (Exception ignored) {
      // best-effort — ComponentLinker.close() is declared to throw IOException
      // via Closeable, though the wasmtime4j impl does not currently throw.
    }
    try {
      state.component.close();
    } catch (RuntimeException ignored) {
      // best-effort
    }
  }

  @Override
  public void close() {
    for (Long h : new ArrayList<>(instances.keySet())) {
      runtimeInstanceClose(h);
    }
    providers.clear();
    // Engine & componentEngine ownership sits with the caller (typically the
    // WasmosEmbedderConnector) — do not close here; that would race with the
    // caller's own AutoCloseable teardown.
  }

  // ---------------------------------------------------------------------------
  // Wiring helpers.
  // ---------------------------------------------------------------------------

  /**
   * Fallback lookup for import interfaces whose name in the component's declared imports differs
   * from what the caller passed to {@link ImportSatisfaction} (e.g. differences in the {@code
   * @version} suffix or the {@code namespace:} prefix normalization wasmtime does). Best-effort
   * only — a mismatch here surfaces as {@link ErrorCode#UNSATISFIED_IMPORT} downstream.
   */
  private static ComponentItemInfo findImportItem(
      Map<String, ComponentItemInfo> declaredImports, String requested) {
    // Exact-match already tried by the caller; try the interface-name-without-version.
    String reqNoVer = stripVersion(requested);
    for (Map.Entry<String, ComponentItemInfo> e : declaredImports.entrySet()) {
      if (stripVersion(e.getKey()).equals(reqNoVer)) {
        return e.getValue();
      }
    }
    return null;
  }

  private static String stripVersion(String s) {
    int at = s.indexOf('@');
    return at < 0 ? s : s.substring(0, at);
  }

  private void bindInterfaceFunctions(
      ComponentLinker<Object> linker,
      String interfaceName,
      Map<String, ComponentItemInfo> exports,
      long providerHandle)
      throws WasmException {
    int funcIdx = 0;
    for (Map.Entry<String, ComponentItemInfo> e : exports.entrySet()) {
      if (!(e.getValue() instanceof ComponentItemInfo.ComponentFuncInfo)) {
        continue;
      }
      final int idx = funcIdx++;
      final String fnName = e.getKey();
      final String path = interfaceName + "#" + fnName;
      linker.defineFunction(
          path,
          (List<ComponentVal> args) -> {
            byte[] argFrame = encodeFrame(args);
            WitResult<List<Byte>, String> r =
                callbacks.hostCall((int) providerHandle, idx, bytesToList(argFrame));
            if (r.isErr()) {
              throw new WasmException(
                  "EmbedderCallbacks.hostCall failed for providerHandle="
                      + providerHandle
                      + " funcIdx="
                      + idx
                      + " fnName="
                      + fnName
                      + ": "
                      + r.unwrapErr());
            }
            byte[] resultFrame = listToBytes(r.unwrap());
            ComponentVal[] decoded = decodeFrameUntyped(resultFrame);
            return java.util.Arrays.asList(decoded);
          });
    }
  }

  // ---------------------------------------------------------------------------
  // Wire-frame codec — mirror wasmcm-runtime-guest/src/codec.rs and
  // hosts/rust-cm/src/embedder.rs.
  //   frame  := [u32 total_bytes][u32 count][value*]
  //   value  := [u32 tag][payload]
  // ---------------------------------------------------------------------------

  static byte[] encodeFrame(ComponentVal[] vals) {
    return encodeFrame(vals == null ? Collections.emptyList() : java.util.Arrays.asList(vals));
  }

  static byte[] encodeFrame(List<ComponentVal> vals) {
    java.io.ByteArrayOutputStream buf = new java.io.ByteArrayOutputStream(8 + vals.size() * 12);
    writeU32LE(buf, 0); // total placeholder
    writeU32LE(buf, vals.size());
    for (ComponentVal v : vals) {
      encodeVal(buf, v);
    }
    byte[] out = buf.toByteArray();
    // Patch total.
    int total = out.length;
    out[0] = (byte) (total & 0xFF);
    out[1] = (byte) ((total >>> 8) & 0xFF);
    out[2] = (byte) ((total >>> 16) & 0xFF);
    out[3] = (byte) ((total >>> 24) & 0xFF);
    return out;
  }

  @SuppressWarnings("PMD.CyclomaticComplexity")
  private static void encodeVal(java.io.ByteArrayOutputStream buf, ComponentVal v) {
    switch (v.getType()) {
      case BOOL:
        writeU32LE(buf, TAG_BOOL);
        buf.write(v.asBool() ? 1 : 0);
        break;
      case S8:
        writeU32LE(buf, TAG_S8);
        buf.write(v.asS8() & 0xFF);
        break;
      case U8:
        writeU32LE(buf, TAG_U8);
        buf.write(v.asU8() & 0xFF);
        break;
      case S16:
        writeU32LE(buf, TAG_S16);
        writeU16LE(buf, v.asS16() & 0xFFFF);
        break;
      case U16:
        writeU32LE(buf, TAG_U16);
        writeU16LE(buf, v.asU16());
        break;
      case S32:
        writeU32LE(buf, TAG_S32);
        writeU32LE(buf, v.asS32());
        break;
      case U32:
        writeU32LE(buf, TAG_U32);
        writeU32LE(buf, (int) v.asU32());
        break;
      case S64:
        writeU32LE(buf, TAG_S64);
        writeU64LE(buf, v.asS64());
        break;
      case U64:
        writeU32LE(buf, TAG_U64);
        writeU64LE(buf, v.asU64());
        break;
      case F32:
        writeU32LE(buf, TAG_F32);
        writeU32LE(buf, Float.floatToRawIntBits(v.asF32()));
        break;
      case F64:
        writeU32LE(buf, TAG_F64);
        writeU64LE(buf, Double.doubleToRawLongBits(v.asF64()));
        break;
      case CHAR:
        writeU32LE(buf, TAG_CHAR);
        writeU32LE(buf, v.asChar());
        break;
      case STRING:
        {
          writeU32LE(buf, TAG_STRING);
          byte[] utf8 = v.asString().getBytes(java.nio.charset.StandardCharsets.UTF_8);
          writeU32LE(buf, utf8.length);
          buf.write(utf8, 0, utf8.length);
          break;
        }
      default:
        // TODO(ADR-011.J4) complex types. Sentinel tag so a decoder that
        // receives this fails loudly instead of silently producing garbage.
        writeU32LE(buf, 0xFFFF_FFFF);
        break;
    }
  }

  static ComponentVal[] decodeFrameTyped(byte[] bytes, List<ComponentTypeDescriptor> paramTypes) {
    if (bytes == null || bytes.length == 0) {
      if (paramTypes.isEmpty()) {
        return new ComponentVal[0];
      }
      throw new IllegalStateException("empty frame but " + paramTypes.size() + " params expected");
    }
    if (bytes.length < 8) {
      throw new IllegalStateException(
          "frame < 8 bytes header (got " + bytes.length + "); params=" + paramTypes.size());
    }
    int count = readU32LE(bytes, 4);
    if (count != paramTypes.size()) {
      throw new IllegalStateException(
          "frame count " + count + " != expected params " + paramTypes.size());
    }
    ComponentVal[] out = new ComponentVal[count];
    int[] cur = {8};
    for (int i = 0; i < count; i++) {
      out[i] = decodeValTyped(bytes, cur, paramTypes.get(i));
    }
    return out;
  }

  /**
   * Decode a wire frame into an array of wasmtime4j {@link WitValue} instances suitable for {@code
   * ComponentInstance.invoke}. Untyped: we key off the wire tag alone (the caller's signature
   * disambiguates u32 vs s32 on the way in — wasmtime4j's JNI marshaller respects the declared
   * function signature).
   */
  static WitValue[] decodeFrameToWit(byte[] bytes) {
    if (bytes == null || bytes.length == 0) {
      return new WitValue[0];
    }
    if (bytes.length < 8) {
      throw new IllegalStateException("frame < 8-byte header (got " + bytes.length + ")");
    }
    int count = readU32LE(bytes, 4);
    WitValue[] out = new WitValue[count];
    int[] cur = {8};
    for (int i = 0; i < count; i++) {
      out[i] = decodeValToWit(bytes, cur);
    }
    return out;
  }

  private static WitValue decodeValToWit(byte[] bytes, int[] cur) {
    int tag = readU32LE(bytes, cur[0]);
    cur[0] += 4;
    switch (tag) {
      case TAG_BOOL:
        return WitBool.of(bytes[cur[0]++] != 0);
      case TAG_S8:
        return WitS8.of(bytes[cur[0]++]);
      case TAG_U8:
        return WitU8.of(bytes[cur[0]++]);
      case TAG_S16:
        {
          short v = (short) readU16LE(bytes, cur[0]);
          cur[0] += 2;
          return WitS16.of(v);
        }
      case TAG_U16:
        {
          int v = readU16LE(bytes, cur[0]);
          cur[0] += 2;
          return WitU16.of((short) v);
        }
      case TAG_S32:
        {
          int v = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          return WitS32.of(v);
        }
      case TAG_U32:
        {
          int v = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          return WitU32.of(v);
        }
      case TAG_S64:
        {
          long v = readU64LE(bytes, cur[0]);
          cur[0] += 8;
          return WitS64.of(v);
        }
      case TAG_U64:
        {
          long v = readU64LE(bytes, cur[0]);
          cur[0] += 8;
          return WitU64.of(v);
        }
      case TAG_F32:
        {
          int bits = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          return WitFloat32.of(Float.intBitsToFloat(bits));
        }
      case TAG_F64:
        {
          long bits = readU64LE(bytes, cur[0]);
          cur[0] += 8;
          return WitFloat64.of(Double.longBitsToDouble(bits));
        }
      case TAG_CHAR:
        {
          int cp = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          try {
            return WitChar.of(cp);
          } catch (ai.tegmentum.wasmtime4j.exception.ValidationException e) {
            throw new IllegalStateException("WitChar.of failed: " + e.getMessage(), e);
          }
        }
      case TAG_STRING:
        {
          int n = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          String s = new String(bytes, cur[0], n, java.nio.charset.StandardCharsets.UTF_8);
          cur[0] += n;
          try {
            return WitString.of(s);
          } catch (ai.tegmentum.wasmtime4j.exception.ValidationException e) {
            throw new IllegalStateException("WitString.of failed: " + e.getMessage(), e);
          }
        }
      default:
        throw new IllegalStateException(
            "TODO(ADR-011.J4) unsupported wire tag " + tag + " in call-export args");
    }
  }

  /**
   * Decode a wire frame into an {@code Object[]} of natural Java values (Long, Integer, String,
   * Boolean, byte[]) that {@code wasmtime4j.ComponentInstance.invoke(name, args)} accepts. Used on
   * the export-call path where we don't need per-arg type descriptors — wasmtime4j's JNI marshaller
   * reads the function's declared signature and converts Java values on the way in.
   */
  static Object[] decodeFrameToJava(byte[] bytes) {
    if (bytes == null || bytes.length == 0) {
      return new Object[0];
    }
    if (bytes.length < 8) {
      throw new IllegalStateException("frame < 8-byte header (got " + bytes.length + ")");
    }
    int count = readU32LE(bytes, 4);
    Object[] out = new Object[count];
    int[] cur = {8};
    for (int i = 0; i < count; i++) {
      out[i] = decodeValToJava(bytes, cur);
    }
    return out;
  }

  private static Object decodeValToJava(byte[] bytes, int[] cur) {
    int tag = readU32LE(bytes, cur[0]);
    cur[0] += 4;
    switch (tag) {
      case TAG_BOOL:
        return bytes[cur[0]++] != 0;
      case TAG_S8:
        return (int) bytes[cur[0]++];
      case TAG_U8:
        return bytes[cur[0]++] & 0xFF;
      case TAG_S16:
        {
          int v = (short) readU16LE(bytes, cur[0]);
          cur[0] += 2;
          return v;
        }
      case TAG_U16:
        {
          int v = readU16LE(bytes, cur[0]);
          cur[0] += 2;
          return v;
        }
      case TAG_S32:
      case TAG_U32:
        {
          int v = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          // wasmtime4j accepts Integer for both s32 and u32 — the signature
          // drives the sign interpretation on the way in.
          return v;
        }
      case TAG_S64:
      case TAG_U64:
        {
          long v = readU64LE(bytes, cur[0]);
          cur[0] += 8;
          return v;
        }
      case TAG_F32:
        {
          int bits = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          return Float.intBitsToFloat(bits);
        }
      case TAG_F64:
        {
          long bits = readU64LE(bytes, cur[0]);
          cur[0] += 8;
          return Double.longBitsToDouble(bits);
        }
      case TAG_CHAR:
        {
          int cp = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          return (char) cp;
        }
      case TAG_STRING:
        {
          int n = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          String s = new String(bytes, cur[0], n, java.nio.charset.StandardCharsets.UTF_8);
          cur[0] += n;
          return s;
        }
      default:
        throw new IllegalStateException(
            "TODO(ADR-011.J4) unsupported wire tag " + tag + " in call-export args");
    }
  }

  /**
   * Encode an {@code Object[]} of natural Java values (Long, Integer, String, Boolean, byte[]) into
   * a wire frame. Used on the export-return path — we get a single Object back from {@code
   * ComponentInstance.invoke}, wrap it in a length-1 frame, and let downstream tests decode by
   * convention (matches the raw-extern lane's contract).
   *
   * <p>Type mapping keys on the Java class: {@code Long → u64}, {@code Integer → u32}, {@code
   * String → string}, etc. Ambiguous cases (u32 vs s32 vs u64 vs s64) default to the unsigned
   * variant — matches the {@code encodeSingleU64Frame} shape the sandwich test round-trips.
   */
  static byte[] encodeFrameFromJava(Object[] vals) {
    java.io.ByteArrayOutputStream buf = new java.io.ByteArrayOutputStream(8 + vals.length * 12);
    writeU32LE(buf, 0); // total placeholder
    writeU32LE(buf, vals.length);
    for (Object v : vals) {
      encodeJavaVal(buf, v);
    }
    byte[] out = buf.toByteArray();
    int total = out.length;
    out[0] = (byte) (total & 0xFF);
    out[1] = (byte) ((total >>> 8) & 0xFF);
    out[2] = (byte) ((total >>> 16) & 0xFF);
    out[3] = (byte) ((total >>> 24) & 0xFF);
    return out;
  }

  @SuppressWarnings("PMD.CyclomaticComplexity")
  private static void encodeJavaVal(java.io.ByteArrayOutputStream buf, Object v) {
    if (v == null) {
      // Represent null as a sentinel — sandwich exercise never emits this,
      // but a defensive path avoids silent NPEs elsewhere.
      writeU32LE(buf, 0xFFFF_FFFF);
      return;
    }
    if (v instanceof Boolean) {
      writeU32LE(buf, TAG_BOOL);
      buf.write(((Boolean) v) ? 1 : 0);
      return;
    }
    if (v instanceof Byte) {
      writeU32LE(buf, TAG_S8);
      buf.write(((Byte) v) & 0xFF);
      return;
    }
    if (v instanceof Short) {
      writeU32LE(buf, TAG_S16);
      writeU16LE(buf, ((Short) v).intValue() & 0xFFFF);
      return;
    }
    if (v instanceof Integer) {
      writeU32LE(buf, TAG_U32);
      writeU32LE(buf, (Integer) v);
      return;
    }
    if (v instanceof Long) {
      writeU32LE(buf, TAG_U64);
      writeU64LE(buf, (Long) v);
      return;
    }
    if (v instanceof Float) {
      writeU32LE(buf, TAG_F32);
      writeU32LE(buf, Float.floatToRawIntBits((Float) v));
      return;
    }
    if (v instanceof Double) {
      writeU32LE(buf, TAG_F64);
      writeU64LE(buf, Double.doubleToRawLongBits((Double) v));
      return;
    }
    if (v instanceof Character) {
      writeU32LE(buf, TAG_CHAR);
      writeU32LE(buf, (Character) v);
      return;
    }
    if (v instanceof String) {
      writeU32LE(buf, TAG_STRING);
      byte[] utf8 = ((String) v).getBytes(java.nio.charset.StandardCharsets.UTF_8);
      writeU32LE(buf, utf8.length);
      buf.write(utf8, 0, utf8.length);
      return;
    }
    // TODO(ADR-011.J4) list<u8> as byte[], List, Map, etc.
    writeU32LE(buf, 0xFFFF_FFFF);
  }

  static ComponentVal[] decodeFrameUntyped(byte[] bytes) {
    if (bytes == null || bytes.length == 0) {
      return new ComponentVal[0];
    }
    if (bytes.length < 8) {
      throw new IllegalStateException("callback result frame < 8-byte header");
    }
    int count = readU32LE(bytes, 4);
    ComponentVal[] out = new ComponentVal[count];
    int[] cur = {8};
    for (int i = 0; i < count; i++) {
      out[i] = decodeValUntyped(bytes, cur);
    }
    return out;
  }

  private static ComponentVal decodeValTyped(byte[] bytes, int[] cur, ComponentTypeDescriptor pt) {
    int tag = readU32LE(bytes, cur[0]);
    cur[0] += 4;
    ComponentType expected = pt.getType();
    ComponentValFactory f = ComponentValFactory.INSTANCE;
    switch (expected) {
      case BOOL:
        expectTag(tag, TAG_BOOL, expected);
        boolean b = bytes[cur[0]++] != 0;
        return f.createBool(b);
      case S8:
        expectTag(tag, TAG_S8, expected);
        return f.createS8(bytes[cur[0]++]);
      case U8:
        expectTag(tag, TAG_U8, expected);
        return f.createU8((short) (bytes[cur[0]++] & 0xFF));
      case S16:
        expectTag(tag, TAG_S16, expected);
        short s16 = (short) readU16LE(bytes, cur[0]);
        cur[0] += 2;
        return f.createS16(s16);
      case U16:
        expectTag(tag, TAG_U16, expected);
        int u16 = readU16LE(bytes, cur[0]);
        cur[0] += 2;
        return f.createU16(u16);
      case S32:
        expectTag(tag, TAG_S32, expected);
        int s32 = readU32LE(bytes, cur[0]);
        cur[0] += 4;
        return f.createS32(s32);
      case U32:
        expectTag(tag, TAG_U32, expected);
        long u32 = ((long) readU32LE(bytes, cur[0])) & 0xFFFF_FFFFL;
        cur[0] += 4;
        return f.createU32(u32);
      case S64:
        expectTag(tag, TAG_S64, expected);
        long s64 = readU64LE(bytes, cur[0]);
        cur[0] += 8;
        return f.createS64(s64);
      case U64:
        expectTag(tag, TAG_U64, expected);
        long u64 = readU64LE(bytes, cur[0]);
        cur[0] += 8;
        return f.createU64(u64);
      case F32:
        expectTag(tag, TAG_F32, expected);
        int f32bits = readU32LE(bytes, cur[0]);
        cur[0] += 4;
        return f.createF32(Float.intBitsToFloat(f32bits));
      case F64:
        expectTag(tag, TAG_F64, expected);
        long f64bits = readU64LE(bytes, cur[0]);
        cur[0] += 8;
        return f.createF64(Double.longBitsToDouble(f64bits));
      case CHAR:
        expectTag(tag, TAG_CHAR, expected);
        int cp = readU32LE(bytes, cur[0]);
        cur[0] += 4;
        return f.createChar((char) cp);
      case STRING:
        {
          expectTag(tag, TAG_STRING, expected);
          int n = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          String str = new String(bytes, cur[0], n, java.nio.charset.StandardCharsets.UTF_8);
          cur[0] += n;
          return f.createString(str);
        }
      default:
        throw new IllegalStateException(
            "TODO(ADR-011.J4) cannot decode wire tag "
                + tag
                + " as CM type "
                + expected
                + " — complex types not yet wired on JVM pass-through codec");
    }
  }

  private static ComponentVal decodeValUntyped(byte[] bytes, int[] cur) {
    int tag = readU32LE(bytes, cur[0]);
    cur[0] += 4;
    ComponentValFactory f = ComponentValFactory.INSTANCE;
    switch (tag) {
      case TAG_BOOL:
        return f.createBool(bytes[cur[0]++] != 0);
      case TAG_S8:
        return f.createS8(bytes[cur[0]++]);
      case TAG_U8:
        return f.createU8((short) (bytes[cur[0]++] & 0xFF));
      case TAG_S16:
        {
          short v = (short) readU16LE(bytes, cur[0]);
          cur[0] += 2;
          return f.createS16(v);
        }
      case TAG_U16:
        {
          int v = readU16LE(bytes, cur[0]);
          cur[0] += 2;
          return f.createU16(v);
        }
      case TAG_S32:
        {
          int v = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          return f.createS32(v);
        }
      case TAG_U32:
        {
          long v = ((long) readU32LE(bytes, cur[0])) & 0xFFFF_FFFFL;
          cur[0] += 4;
          return f.createU32(v);
        }
      case TAG_S64:
        {
          long v = readU64LE(bytes, cur[0]);
          cur[0] += 8;
          return f.createS64(v);
        }
      case TAG_U64:
        {
          long v = readU64LE(bytes, cur[0]);
          cur[0] += 8;
          return f.createU64(v);
        }
      case TAG_F32:
        {
          int bits = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          return f.createF32(Float.intBitsToFloat(bits));
        }
      case TAG_F64:
        {
          long bits = readU64LE(bytes, cur[0]);
          cur[0] += 8;
          return f.createF64(Double.longBitsToDouble(bits));
        }
      case TAG_CHAR:
        {
          int cp = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          return f.createChar((char) cp);
        }
      case TAG_STRING:
        {
          int n = readU32LE(bytes, cur[0]);
          cur[0] += 4;
          String str = new String(bytes, cur[0], n, java.nio.charset.StandardCharsets.UTF_8);
          cur[0] += n;
          return f.createString(str);
        }
      default:
        throw new IllegalStateException(
            "TODO(ADR-011.J4) unsupported wire tag "
                + tag
                + " in host-callback result — complex CM types not yet wired on JVM pass-through");
    }
  }

  private static void expectTag(int actual, int expected, ComponentType expectedType) {
    if (actual != expected) {
      throw new IllegalStateException(
          "TODO(ADR-011.J4) wire tag "
              + actual
              + " does not match expected CM type "
              + expectedType
              + " (tag "
              + expected
              + ")");
    }
  }

  // ---------------------------------------------------------------------------
  // Byte helpers.
  // ---------------------------------------------------------------------------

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

  private static void writeU16LE(java.io.ByteArrayOutputStream buf, int v) {
    buf.write(v & 0xFF);
    buf.write((v >>> 8) & 0xFF);
  }

  private static void writeU32LE(java.io.ByteArrayOutputStream buf, int v) {
    buf.write(v & 0xFF);
    buf.write((v >>> 8) & 0xFF);
    buf.write((v >>> 16) & 0xFF);
    buf.write((v >>> 24) & 0xFF);
  }

  private static void writeU64LE(java.io.ByteArrayOutputStream buf, long v) {
    for (int i = 0; i < 8; i++) {
      buf.write((int) ((v >>> (i * 8)) & 0xFF));
    }
  }

  private static int readU16LE(byte[] buf, int off) {
    return (buf[off] & 0xFF) | ((buf[off + 1] & 0xFF) << 8);
  }

  private static int readU32LE(byte[] buf, int off) {
    return (buf[off] & 0xFF)
        | ((buf[off + 1] & 0xFF) << 8)
        | ((buf[off + 2] & 0xFF) << 16)
        | ((buf[off + 3] & 0xFF) << 24);
  }

  private static long readU64LE(byte[] buf, int off) {
    long v = 0L;
    for (int i = 0; i < 8; i++) {
      v |= (((long) (buf[off + i] & 0xFF)) << (i * 8));
    }
    return v;
  }

  // ---------------------------------------------------------------------------
  // State records.
  // ---------------------------------------------------------------------------

  private static final class HostProviderState {
    final String interfaceName;
    final int numFuncs;
    /**
     * Holdout-3.5 memory-mode context. {@code null} until {@link #hostProviderAttachMemory}
     * lands one; replaced verbatim on subsequent attach calls. Consumed by the
     * pass-through binder when it needs to lift memory-mode result types (string / list /
     * aggregates with those leaves) off provider memory — see M12c in
     * {@code docs/holdout-1-async-cm-scoping.md}.
     */
    volatile ai.tegmentum.wasmos.embedder.generated.HostProviderMemory memory;

    HostProviderState(String interfaceName, int numFuncs) {
      this.interfaceName = interfaceName;
      this.numFuncs = numFuncs;
    }
  }

  private static final class InstanceState {
    final Component component;
    final Store store;
    final ComponentLinker<Object> linker;
    final ComponentInstance instance;

    InstanceState(
        Component component,
        Store store,
        ComponentLinker<Object> linker,
        ComponentInstance instance) {
      this.component = component;
      this.store = store;
      this.linker = linker;
      this.instance = instance;
    }
  }
}
